//! Runs the server in a terminal, for development and tests. The desktop app is in /app.
use rm_core::{http, log, settings::Settings};
use std::path::PathBuf;

const SEED: &str = include_str!("../../../data/apis.seed.json");

#[tokio::main]
async fn main() {
    // "check" first: only try the connection to every store, then end.
    let check = std::env::args().nth(1).is_some_and(|a| a == "check");
    let mut args = std::env::args().skip(if check { 2 } else { 1 });
    let data = PathBuf::from(args.next().unwrap_or_else(|| "data".into()));
    let env = PathBuf::from(args.next().unwrap_or_else(|| ".env".into()));
    let port = std::env::var("PORT");
    let load = || {
        let settings = Settings::load(Some(&env), &data);
        if let Ok(port) = &port { settings.with("PORT", port) } else { settings }
    };
    if check {
        match rm_core::check::run(load()).await {
            Ok(failed) => std::process::exit((failed > 0) as i32),
            Err(e) => {
                println!("Could not get the store list: {e}");
                std::process::exit(2);
            }
        }
    }
    log::set_dir(data.join("logs"));
    loop {
        match http::start(load(), SEED).await {
            Ok(running) => {
                let restart = running.server.restart.clone();
                let again = tokio::select! {
                    _ = restart.notified() => true,
                    _ = tokio::signal::ctrl_c() => false,
                };
                running.stop().await;
                if !again {
                    return;
                }
            }
            Err(e) => {
                log!("Could not start: {e}");
                std::process::exit(1);
            }
        }
    }
}
