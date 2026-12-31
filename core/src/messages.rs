//! Sends one message by Telegram, WhatsApp or email.
use crate::options::{Alerts, Email, Telegram, Whatsapp};
use crate::settings::Settings;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::{json, Value};
use std::sync::LazyLock;
use std::time::Duration;

pub const CHANNELS: [&str; 3] = ["telegram", "whatsapp", "email"];
const TIMEOUT: Duration = Duration::from_secs(20);
/// WhatsApp allows 1024 characters for the whole message, the template's own words included.
const WHATSAPP_MAX: usize = 800;

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| reqwest::Client::builder().timeout(TIMEOUT).build().unwrap_or_default());

pub fn enabled(a: &Alerts, channel: &str) -> bool {
    match channel {
        "telegram" => a.telegram.enabled,
        "whatsapp" => a.whatsapp.enabled,
        "email" => a.email.enabled,
        _ => false,
    }
}

pub async fn send(settings: &Settings, a: &Alerts, channel: &str, text: &str) -> Result<(), String> {
    match channel {
        "telegram" => telegram(settings, &a.telegram, text).await,
        "whatsapp" => whatsapp(settings, &a.whatsapp, text).await,
        "email" => email(&a.email, text).await,
        _ => Err("Unknown kind of message".into()),
    }
}

/// Another address can be set in .env, for networks where the usual one is blocked.
fn base<'a>(settings: &'a Settings, key: &str, usual: &'a str) -> &'a str {
    match settings.get(key) {
        "" => usual,
        own => own.trim_end_matches('/'),
    }
}

/// The address is left out of errors: Telegram's has the bot token in it.
fn explain(e: reqwest::Error) -> String {
    if e.is_timeout() { "No answer in time".into() } else { format!("Could not connect: {}", e.without_url()) }
}

fn telegram_base(settings: &Settings) -> &str {
    base(settings, "TELEGRAM_API_URL", "https://api.telegram.org")
}

async fn telegram(settings: &Settings, t: &Telegram, text: &str) -> Result<(), String> {
    let text: String = text.chars().take(4000).collect();
    let url = format!("{}/bot{}/sendMessage", telegram_base(settings), t.token);
    let res = HTTP.post(url).json(&json!({ "chat_id": t.chat, "text": text })).send().await.map_err(explain)?;
    telegram_answer(res).await.map(|_| ())
}

async fn telegram_answer(res: reqwest::Response) -> Result<Value, String> {
    let status = res.status();
    let body: Value = res.json().await.unwrap_or_default();
    if body["ok"] == true {
        return Ok(body);
    }
    Err(match (status.as_u16(), body["description"].as_str()) {
        (401 | 404, _) => "Telegram does not know this bot token".into(),
        (_, Some(why)) => format!("Telegram says: {why}"),
        (code, None) => format!("Telegram answered {code}"),
    })
}

/// Chats that wrote to the bot lately, so nobody has to look up a chat ID.
pub async fn telegram_chats(settings: &Settings, token: &str) -> Result<Vec<Value>, String> {
    let res = HTTP.get(format!("{}/bot{token}/getUpdates", telegram_base(settings))).send().await.map_err(explain)?;
    let body = telegram_answer(res).await?;
    let mut chats: Vec<Value> = vec![];
    for u in body["result"].as_array().into_iter().flatten().rev() {
        let chat = ["message", "channel_post", "my_chat_member"].iter().map(|k| &u[*k]["chat"]).find(|c| c["id"].is_i64());
        let Some(chat) = chat else { continue };
        let name = ["title", "first_name", "username"].iter().find_map(|k| chat[*k].as_str()).unwrap_or("Chat");
        let row = json!({ "id": chat["id"].to_string(), "name": name });
        if !chats.contains(&row) {
            chats.push(row);
        }
    }
    Ok(chats)
}

/// A business may only start a chat with an approved template; ours has one gap for the text, which must be one line.
fn whatsapp_body(w: &Whatsapp, to: &str, text: &str) -> Value {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(WHATSAPP_MAX).collect();
    json!({
        "messaging_product": "whatsapp", "recipient_type": "individual", "to": to, "type": "template",
        "template": {
            "name": w.template, "language": { "code": w.language },
            "components": [{ "type": "body", "parameters": [{ "type": "text", "text": line }] }],
        },
    })
}

fn listed(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ';']).map(str::trim).filter(|s| !s.is_empty())
}

async fn whatsapp(settings: &Settings, w: &Whatsapp, text: &str) -> Result<(), String> {
    let url = format!("{}/{}/messages", base(settings, "WHATSAPP_API_URL", "https://graph.facebook.com/v27.0"), w.phone_id);
    let (mut sent, mut bad) = (0, vec![]);
    for number in listed(&w.to) {
        let to: String = number.chars().filter(char::is_ascii_digit).collect();
        let res = HTTP.post(&url).bearer_auth(&w.token).json(&whatsapp_body(w, &to, text)).send().await;
        match res {
            Ok(r) if r.status().is_success() => sent += 1,
            Ok(r) => {
                let status = r.status().as_u16();
                let body: Value = r.json().await.unwrap_or_default();
                let e = &body["error"];
                let why = e["error_data"]["details"].as_str().or(e["message"].as_str()).map_or(format!("answered {status}"), str::to_string);
                bad.push(format!("{number}: {why}"));
            }
            Err(e) => bad.push(format!("{number}: {}", explain(e))),
        }
    }
    finish(sent, bad)
}

/// With one of several reached, the message is out: trying again would repeat it to those who have it.
fn finish(sent: usize, bad: Vec<String>) -> Result<(), String> {
    if !bad.is_empty() && sent > 0 {
        crate::log!("alert not sent to everyone: {}", bad.join("; "));
    }
    if sent > 0 { Ok(()) } else { Err(if bad.is_empty() { "Nobody to send to".into() } else { bad.join("; ") }) }
}

async fn email(e: &Email, text: &str) -> Result<(), String> {
    let address = |a: &str| a.parse::<Mailbox>().map_err(|_| format!("{a} is not an email address"));
    let mut mail = Message::builder().from(Mailbox::new(Some("RM Server".into()), address(&e.user)?.email));
    for to in listed(&e.to) {
        mail = mail.to(address(to)?);
    }
    let first: String = text.lines().next().unwrap_or("").chars().take(120).collect();
    let mail = mail.subject(format!("RM Server: {first}")).body(text.to_string()).map_err(|x| x.to_string())?;
    // 465 is encrypted from the start; every other port must switch to it before the password is sent.
    let server = if e.port == 465 { AsyncSmtpTransport::<Tokio1Executor>::relay(&e.host) } else { AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&e.host) };
    let server = server.map_err(|x| x.to_string())?.port(e.port).timeout(Some(TIMEOUT)).credentials(Credentials::new(e.user.clone(), e.password.clone())).build();
    match server.send(mail).await {
        Ok(_) => Ok(()),
        Err(x) if x.status().is_some_and(|c| c.to_string().starts_with("53")) => Err(format!("The mail server refused the sign-in. Gmail needs an app password, not your usual one. ({x})")),
        Err(x) => Err(format!("The mail could not be sent: {x}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatsapp_text_is_one_line() {
        let w = Whatsapp { template: "alert".into(), language: "en".into(), ..Default::default() };
        let body = whatsapp_body(&w, "91", "Store A is offline.\n\nStore  B\tis offline.");
        assert_eq!(body["template"]["components"][0]["parameters"][0]["text"], "Store A is offline. Store B is offline.");
        assert_eq!(listed(" 1, 2;;3 ").collect::<Vec<_>>(), ["1", "2", "3"]);
    }
}
