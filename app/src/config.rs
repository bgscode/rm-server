//! The .env file in the data folder. Keys are never inside the installer, so updates keep them.
use rm_core::connections::DEFAULT_URL;
use rm_core::settings::parse_env;
use serde::Deserialize;
use std::path::{Path, PathBuf};

const REQUIRED: [&str; 2] = ["RM_API_KEY", "YONOLIGHT_API_KEY"];

fn complete(file: &Path) -> bool {
    let env = std::fs::read_to_string(file).map(|t| parse_env(&t)).unwrap_or_default();
    REQUIRED.iter().all(|k| env.get(*k).is_some_and(|v| !v.trim().is_empty()))
}

/// This file holds keys: only this user may read it.
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(file, text)?;
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Use the settings in the data folder; bring them over from an older install once.
pub fn find(data: &Path, older: &[PathBuf]) -> Option<PathBuf> {
    let target = data.join(".env");
    if complete(&target) {
        return Some(target);
    }
    let old = older.iter().find(|f| complete(f))?;
    write_private(&target, &std::fs::read_to_string(old).ok()?).ok()?;
    Some(target)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    api_key: String,
    yonolight_key: String,
    yonolight_url: String,
    port: String,
}

fn clean<'a>(value: &'a str, label: &str) -> Result<&'a str, String> {
    let text = value.trim();
    if text.is_empty() {
        return Err(format!("{label} is empty"));
    }
    if text.contains(['\r', '\n', '"', '\'', '`', '\\', '#']) {
        return Err(format!("{label} has a character that is not allowed"));
    }
    Ok(text)
}

/// Save the first-run form.
pub fn save(data: &Path, form: &Form) -> Result<(), String> {
    let port: u16 = form.port.trim().parse().ok().filter(|p| *p > 0).ok_or("Port must be from 1 to 65535")?;
    let url = if form.yonolight_url.trim().is_empty() { DEFAULT_URL } else { &form.yonolight_url };
    let text = format!(
        "PORT={port}\nRM_API_KEY=\"{}\"\nYONOLIGHT_API_URL=\"{}\"\nYONOLIGHT_API_KEY=\"{}\"\n",
        clean(&form.api_key, "API key")?,
        clean(url, "Yonolight address")?,
        clean(&form.yonolight_key, "Yonolight key")?,
    );
    write_private(&data.join(".env"), &text).map_err(|e| format!("Could not save: {e}"))
}

/// Take settings from a .env file copied from another computer.
pub fn import(data: &Path, file: &Path) -> Result<(), String> {
    if !complete(file) {
        return Err(format!("This file must have {}", REQUIRED.join(" and ")));
    }
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    write_private(&data.join(".env"), &text).map_err(|e| format!("Could not save: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_saved_found_and_brought_over() {
        let dir = std::env::temp_dir().join(format!("rm-config-{}", uuid::Uuid::new_v4()));
        let (data, old) = (dir.join("data"), dir.join("old"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(find(&data, &[old.join(".env")]), None);
        std::fs::write(old.join(".env"), "RM_API_KEY=a\nYONOLIGHT_API_KEY=b\n").unwrap();
        assert_eq!(find(&data, &[old.join(".env")]), Some(data.join(".env")));

        let form = |key: &str, port: &str| Form { api_key: key.into(), yonolight_key: "y".into(), yonolight_url: String::new(), port: port.into() };
        assert!(save(&data, &form("", "5000")).unwrap_err().contains("API key is empty"));
        assert!(save(&data, &form("a\"b", "5000")).is_err());
        assert!(save(&data, &form("k", "70000")).is_err());
        save(&data, &form(" k ", "5001")).unwrap();
        let env = parse_env(&std::fs::read_to_string(data.join(".env")).unwrap());
        assert_eq!((env["RM_API_KEY"].as_str(), env["PORT"].as_str(), env["YONOLIGHT_API_URL"].as_str()), ("k", "5001", DEFAULT_URL));
        std::fs::write(old.join("bad"), "PORT=1").unwrap();
        assert!(import(&data, &old.join("bad")).is_err());
    }
}
