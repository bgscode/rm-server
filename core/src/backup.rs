//! One backup file a day, refreshed when something changes, kept for a week.
use crate::connections::now_ms;
use crate::http::{Server, VERSION};
use crate::metrics::{is_day, local_day};
use crate::registry::write_private;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const KEEP: usize = 7;

/// All APIs, and app keys as hashes: enough to set up another computer, without any password in it.
pub fn content(srv: &Server) -> Value {
    json!({
        "app": "rm-server", "version": VERSION,
        "exportedAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "apis": srv.registry.list(), "keys": srv.options.get().keys,
    })
}

/// Two computers can share a folder, so each uses its own name.
fn prefix() -> String {
    let host: String = sysinfo::System::host_name().unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    format!("rm-server-backup-{}-", if host.is_empty() { "pc" } else { &host })
}

fn write_one(dir: &Path, prefix: &str, day: &str, text: &str) -> std::io::Result<()> {
    write_private(&dir.join(format!("{prefix}{day}.json")), text)?;
    // Only our own daily files, and only after today's is safely there.
    let day_of = |name: &str| name.strip_prefix(prefix)?.strip_suffix(".json").filter(|d| is_day(d)).map(str::to_string);
    let mut days: Vec<String> = std::fs::read_dir(dir)?.flatten().filter_map(|f| day_of(f.file_name().to_str()?)).collect();
    days.sort();
    for old in days.iter().rev().skip(KEEP) {
        let _ = std::fs::remove_file(dir.join(format!("{prefix}{old}.json")));
    }
    Ok(())
}

/// Always gets a copy. A full path, also when the data folder was given as a short one.
pub fn own_folder(srv: &Server) -> PathBuf {
    let own = srv.settings.data_dir.join("backups");
    std::path::absolute(&own).unwrap_or(own)
}

fn folders(srv: &Server) -> Vec<PathBuf> {
    let own = own_folder(srv);
    let _ = std::fs::create_dir_all(&own);
    let second = srv.options.get().backup.folder.clone();
    std::iter::once(own).chain((!second.is_empty()).then(|| second.into())).collect()
}

/// What was last written: the same again needs no new file.
fn mark(srv: &Server) -> String {
    json!([local_day(now_ms()), folders(srv), srv.registry.list(), srv.options.get().keys]).to_string()
}

/// Write today's file everywhere. One bad folder does not stop the other.
pub fn run(srv: &Server) -> Result<(), String> {
    let data = content(srv);
    // Never let an unreadable apis.json replace a good backup.
    if data["apis"].as_array().is_none_or(|a| a.is_empty()) {
        return Ok(());
    }
    let mark = mark(srv);
    let text = serde_json::to_string_pretty(&data).unwrap_or_default();
    let day = local_day(now_ms());
    let bad: Vec<String> = folders(srv)
        .iter()
        .filter_map(|dir| write_one(dir, &prefix(), &day, &text).err().map(|e| format!("{}: {e}", dir.display())))
        .collect();
    let result = if bad.is_empty() { Ok(()) } else { Err(bad.join("; ")) };
    let mut state = srv.backup.lock().unwrap_or_else(|e| e.into_inner());
    state.tried = now_ms();
    state.error = result.clone().err();
    if result.is_ok() {
        state.done = state.tried;
        state.mark = mark;
    }
    result
}

#[derive(Default)]
pub struct State {
    pub done: u64,
    pub tried: u64,
    pub error: Option<String>,
    mark: String,
}

/// Something new to write, and not just after a failure.
pub fn due(srv: &Server) -> bool {
    if !srv.options.get().backup.enabled {
        return false;
    }
    let state = srv.backup.lock().unwrap_or_else(|e| e.into_inner());
    if state.error.is_some() && now_ms() - state.tried < 10 * 60_000 {
        return false;
    }
    state.mark != mark(srv)
}

/// A folder that exists and can be written to.
pub fn check_folder(folder: &str) -> Result<(), String> {
    let dir = Path::new(folder);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("This folder does not exist on the RM Server computer. Write its full path".into());
    }
    tempfile::tempfile_in(dir).map(|_| ()).map_err(|e| format!("RM Server cannot write in this folder: {e}"))
}

/// Google Drive, OneDrive and Dropbox folders found on this computer.
fn cloud_folders() -> Vec<String> {
    let mut found: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        found.extend(('D'..='Z').map(|d| PathBuf::from(format!("{d}:\\My Drive"))));
    }
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) {
        for drive in std::fs::read_dir(home.join("Library/CloudStorage")).into_iter().flatten().flatten() {
            let google = drive.file_name().to_string_lossy().starts_with("GoogleDrive");
            found.push(if google { drive.path().join("My Drive") } else { drive.path() });
        }
        found.extend(["Google Drive", "My Drive", "OneDrive", "Dropbox"].map(|n| home.join(n)));
    }
    found.into_iter().filter(|p| p.is_dir()).map(|p| p.display().to_string()).collect()
}

/// Folders inside this one, and good places to start from. An empty path is the home folder.
pub fn browse(path: &str) -> Result<Value, String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let dir = if path.trim().is_empty() { home.clone() } else { PathBuf::from(path.trim()) };
    if !dir.is_absolute() {
        return Err("Write the full path of the folder".into());
    }
    let list = std::fs::read_dir(&dir).map_err(|e| format!("This folder cannot be opened: {e}"))?;
    let mut folders: Vec<String> = list.flatten().filter(|f| f.path().is_dir()).filter_map(|f| f.file_name().into_string().ok()).filter(|n| !n.starts_with(['.', '$'])).collect();
    folders.sort_by_key(|n| n.to_lowercase());
    let row = |name: String, path: &Path| json!({ "name": name, "path": path });
    let mut places = vec![row("Home".into(), &home)];
    places.extend(cloud_folders().iter().map(|c| {
        // ".../GoogleDrive-name@mail.com/My Drive" says more than "My Drive"
        let shown = if c.contains("GoogleDrive") || c.ends_with("My Drive") { "Google Drive".into() } else { Path::new(c).file_name().map_or(c.clone(), |n| n.to_string_lossy().into_owned()) };
        row(shown, Path::new(c))
    }));
    if cfg!(windows) {
        places.extend(('C'..='Z').map(|d| format!("{d}:\\")).filter(|d| Path::new(d).is_dir()).map(|d| row(d.clone(), Path::new(&d))));
    } else if Path::new("/Volumes").is_dir() {
        places.push(row("Disks".into(), Path::new("/Volumes")));
    }
    Ok(json!({
        "path": dir, "parent": dir.parent(), "places": places,
        "folders": folders.into_iter().map(|n| row(n.clone(), &dir.join(&n))).collect::<Vec<_>>(),
    }))
}

pub fn info(srv: &Arc<Server>) -> Value {
    let o = srv.options.get();
    let state = srv.backup.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "enabled": o.backup.enabled, "folder": o.backup.folder, "ownFolder": own_folder(srv), "keepDays": KEEP,
        "doneAt": (state.done > 0).then_some(state.done), "error": state.error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_can_be_looked_through() {
        let dir = std::env::temp_dir().join(format!("rm-browse-{}", uuid::Uuid::new_v4()));
        for d in ["b", "A", ".hidden"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("file.txt"), "x").unwrap();
        let v = browse(dir.to_str().unwrap()).unwrap();
        let names: Vec<&str> = v["folders"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["A", "b"]);
        assert_eq!(v["parent"], json!(dir.parent()));
        assert!(browse("relative").is_err() && browse(dir.join("nope").to_str().unwrap()).is_err());
        assert_eq!(browse("").unwrap()["places"][0]["name"], "Home");
    }

    #[test]
    fn a_week_is_kept_and_other_files_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("rm-backup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b-pc2-2020-01-01.json"), "other computer").unwrap();
        std::fs::write(dir.join("b-pc-notes.json"), "mine").unwrap();
        for d in 1..=9 {
            write_one(&dir, "b-pc-", &format!("2026-01-0{d}"), "x").unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names.len(), 9);
        assert_eq!((names[0].as_str(), names[6].as_str()), ("b-pc-2026-01-03.json", "b-pc-2026-01-09.json"));
        assert!(check_folder("relative").is_err() && check_folder(dir.to_str().unwrap()).is_ok());
    }
}
