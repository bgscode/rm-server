//! Sends one message by Telegram, WhatsApp or email.
use crate::options::{Alerts, Email, Telegram, Whatsapp};
use crate::settings::Settings;
use lettre::message::{Mailbox, MultiPart};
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

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Bad,
    Still,
    Good,
}

/// One thing to tell.
#[derive(Clone, Debug)]
pub struct Note {
    pub kind: Kind,
    pub title: String,
    pub list: Vec<String>,
    pub text: String,
}

impl Note {
    pub fn new(kind: Kind, title: impl Into<String>, text: impl Into<String>) -> Note {
        Note { kind, title: title.into(), list: vec![], text: text.into() }
    }

    fn plain(&self) -> String {
        let list = if self.list.is_empty() { String::new() } else { format!(": {}", self.list.join(", ")) };
        format!("{}{list}. {}", self.title, self.text).trim_end().to_string()
    }
}

/// Notes that go out together, and when they were true (ms).
#[derive(Clone)]
pub struct Letter {
    pub notes: Vec<Note>,
    pub at: u64,
}

pub fn clock(ms: u64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ms as i64).single().map(|t| t.format("%-d %b, %-I:%M %p").to_string()).unwrap_or_default()
}

fn safe(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

impl Letter {
    pub fn plain(&self) -> String {
        self.notes.iter().map(Note::plain).collect::<Vec<_>>().join("\n")
    }

    fn subject(&self) -> String {
        let first: String = self.notes.first().map_or("", |n| n.title.as_str()).chars().take(120).collect();
        if self.notes.len() > 1 { format!("{first}, and {} more", self.notes.len() - 1) } else { first }
    }

    fn telegram(&self) -> String {
        let one = |n: &Note| {
            let icon = match n.kind { Kind::Bad => "🔴", Kind::Still => "🟠", Kind::Good => "🟢" };
            let mut out = format!("{icon} <b>{}</b>", safe(&n.title));
            out.extend(n.list.iter().map(|s| format!("\n• {}", safe(s))));
            if !n.text.is_empty() {
                out += &format!("\n{}", safe(&n.text));
            }
            out
        };
        format!("{}\n\n<i>RM Server, {}</i>", self.notes.iter().map(one).collect::<Vec<_>>().join("\n\n"), clock(self.at))
    }

    /// Mail programs know only old HTML: tables, and styles on each element.
    pub fn html(&self) -> String {
        let one = |n: &Note| {
            let (colour, word) = match n.kind { Kind::Bad => ("#cc3f4f", "Problem"), Kind::Still => ("#b87410", "Reminder"), Kind::Good => ("#12805c", "All good") };
            let list: String = n.list.iter().map(|s| format!("<li style=\"margin:2px 0\">{}</li>", safe(s))).collect();
            let list = if list.is_empty() { list } else { format!("<ul style=\"margin:8px 0 0;padding-left:20px\">{list}</ul>") };
            format!("<tr><td style=\"padding:18px 24px;border-top:1px solid #dde4e0\">\
                <div style=\"font-size:13px;font-weight:600;color:{colour}\">{word}</div>\
                <div style=\"margin-top:2px;font-size:18px;font-weight:600;color:#15221c\">{}</div>{list}\
                <div style=\"margin-top:6px;color:#5a6a62\">{}</div></td></tr>", safe(&n.title), safe(&n.text))
        };
        format!("<!doctype html><html><body style=\"margin:0;background:#f1f4f2\">\
            <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#f1f4f2\"><tr><td align=\"center\" style=\"padding:28px 12px\">\
            <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"max-width:560px;background:#ffffff;font:15px/1.5 'Segoe UI',Helvetica,Arial,sans-serif;color:#15221c\">\
            <tr><td style=\"padding:16px 24px;background:#0d3b2e;color:#ffffff;font-size:17px;font-weight:600\">RM Server</td></tr>{}\
            <tr><td style=\"padding:14px 24px;border-top:1px solid #dde4e0;background:#f6f8f7;font-size:13px;color:#5a6a62\">{}. Choose what is sent on the Alerts page of RM Server.</td></tr>\
            </table></td></tr></table></body></html>", self.notes.iter().map(one).collect::<String>(), clock(self.at))
    }
}

pub fn enabled(a: &Alerts, channel: &str) -> bool {
    match channel {
        "telegram" => a.telegram.enabled,
        "whatsapp" => a.whatsapp.enabled,
        "email" => a.email.enabled,
        _ => false,
    }
}

pub async fn send(settings: &Settings, a: &Alerts, channel: &str, letter: &Letter) -> Result<(), String> {
    match channel {
        "telegram" => telegram(settings, &a.telegram, letter).await,
        "whatsapp" => whatsapp(settings, &a.whatsapp, &format!("{} ({})", letter.plain(), clock(letter.at))).await,
        "email" => email(&a.email, letter).await,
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

async fn telegram(settings: &Settings, t: &Telegram, letter: &Letter) -> Result<(), String> {
    let mut message = json!({ "chat_id": t.chat, "text": letter.telegram(), "parse_mode": "HTML" });
    // Telegram takes 4096 letters. Cut HTML could be broken, cut plain text cannot.
    if letter.telegram().chars().count() > 4000 {
        message = json!({ "chat_id": t.chat, "text": letter.plain().chars().take(4000).collect::<String>() });
    }
    let url = format!("{}/bot{}/sendMessage", telegram_base(settings), t.token);
    let res = HTTP.post(url).json(&message).send().await.map_err(explain)?;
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

async fn email(e: &Email, letter: &Letter) -> Result<(), String> {
    let address = |a: &str| a.parse::<Mailbox>().map_err(|_| format!("{a} is not an email address"));
    let mut mail = Message::builder().from(Mailbox::new(Some("RM Server".into()), address(&e.user)?.email));
    for to in listed(&e.to) {
        mail = mail.to(address(to)?);
    }
    let mail = mail.subject(format!("RM Server: {}", letter.subject())).multipart(MultiPart::alternative_plain_html(letter.plain(), letter.html())).map_err(|x| x.to_string())?;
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
    fn a_letter_fits_each_channel() {
        let many = Note { list: vec!["A&B".into(), "C".into()], ..Note::new(Kind::Bad, "2 stores are offline", "Check the VPN.") };
        let l = Letter { notes: vec![many, Note::new(Kind::Good, "Store <D> is online again", "")], at: 0 };
        assert_eq!(l.plain(), "2 stores are offline: A&B, C. Check the VPN.\nStore <D> is online again.");
        assert!(l.telegram().starts_with("🔴 <b>2 stores are offline</b>\n• A&amp;B\n• C\nCheck the VPN.\n\n🟢 <b>Store &lt;D&gt; is online again</b>\n\n<i>RM Server, "));
        assert!(l.html().contains("A&amp;B</li>") && !l.html().contains("<D>"));
        assert_eq!(l.subject(), "2 stores are offline, and 1 more");
    }

    #[test]
    fn whatsapp_text_is_one_line() {
        let w = Whatsapp { template: "alert".into(), language: "en".into(), ..Default::default() };
        let body = whatsapp_body(&w, "91", "Store A is offline.\n\nStore  B\tis offline.");
        assert_eq!(body["template"]["components"][0]["parameters"][0]["text"], "Store A is offline. Store B is offline.");
        assert_eq!(listed(" 1, 2;;3 ").collect::<Vec<_>>(), ["1", "2", "3"]);
    }
}
