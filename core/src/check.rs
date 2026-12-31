//! `rm-server check`: connects once to every store and reports. It only reads the server's name and time.
use crate::{connections::Catalog, db::Db, errors::ApiError, settings::Settings};
use std::sync::Arc;
use tokio::sync::Semaphore;

const AT_ONCE: usize = 10;

/// Prints one line per store, never a password. Returns how many failed.
pub async fn run(settings: Settings) -> Result<usize, String> {
    let catalog = Arc::new(Catalog::new(&settings));
    let db = Db::new(settings.limits(), catalog.clone(), settings.data_dir.clone());
    let list = catalog.all().await.map_err(|e| explain(&e.to_api("", "check")))?;
    println!("Checking {} stores\n", list.len());
    let slots = Arc::new(Semaphore::new(AT_ONCE));
    let mut tasks = tokio::task::JoinSet::new();
    for c in list.iter().cloned() {
        let (db, slots) = (db.clone(), slots.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let answer = db.test(&c).await;
            (c, answer)
        });
    }
    let (mut ok, mut failed) = (0, Vec::new());
    while let Some(done) = tasks.join_next().await {
        let Ok((c, answer)) = done else { continue };
        match answer {
            Ok(v) => {
                ok += 1;
                let row = v.get(0).unwrap_or(&v);
                let version = row["version"].as_str().unwrap_or("?");
                println!("OK      {}  (SQL Server {version}, {} ms)", c.long_name(), v["connectMs"]);
            }
            Err(e) => {
                println!("FAILED  {}", c.long_name());
                failed.push(format!("{}\n    {}", c.long_name(), explain(&e.to_api(&c.label(), "check"))));
            }
        }
    }
    println!("\n{ok} OK, {} failed", failed.len());
    failed.iter().for_each(|f| println!("\n{f}"));
    db.close_all();
    Ok(failed.len())
}

fn explain(e: &ApiError) -> String {
    match &e.detail {
        Some(detail) => format!("{}: {detail}", e.message),
        None => e.message.clone(),
    }
}
