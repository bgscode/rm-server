use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Values from the .env file, with this process's environment underneath.
#[derive(Clone, Default)]
pub struct Settings {
    values: HashMap<String, String>,
    pub data_dir: PathBuf,
    /// Where changes made in the admin screens are written
    pub env_file: Option<PathBuf>,
}

/// Set or remove lines in a .env file. Everything else in it, comments too, stays as it is.
pub fn change_env(text: &str, changes: &[(&str, Option<String>)]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    for (key, value) in changes {
        let is_it = |l: &str| {
            let l = l.trim_start();
            let l = l.strip_prefix("export ").unwrap_or(l).trim_start();
            l.strip_prefix(key).is_some_and(|rest| rest.trim_start().starts_with(['=', ':']))
        };
        let at = lines.iter().position(|l| is_it(l));
        lines.retain(|l| !is_it(l));
        if let Some(v) = value {
            lines.insert(at.unwrap_or(lines.len()).min(lines.len()), format!("{key}=\"{v}\""));
        }
    }
    lines.join("\n") + "\n"
}

/// Same rules as the `dotenv` package the earlier versions used, so an existing file means the same thing.
pub fn parse_env(text: &str) -> HashMap<String, String> {
    let line = Regex::new(
        r#"(?m)^\s*(?:export\s+)?([\w.-]+)(?:\s*=\s*?|:\s+?)(\s*'(?:\\'|[^'])*'|\s*"(?:\\"|[^"])*"|\s*`(?:\\`|[^`])*`|[^#\r\n]+)?\s*(?:#.*)?$"#,
    )
    .unwrap();
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = HashMap::new();
    for m in line.captures_iter(&text) {
        let raw = m.get(2).map_or("", |v| v.as_str()).trim();
        let quote = raw.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'));
        let value = match quote {
            Some(q) if raw.len() > 1 && raw.ends_with(q) => {
                let inner = &raw[1..raw.len() - 1];
                if q == '"' { inner.replace("\\n", "\n").replace("\\r", "\r") } else { inner.to_string() }
            }
            _ => raw.to_string(),
        };
        out.insert(m[1].to_string(), value);
    }
    out
}

impl Settings {
    pub fn load(env_file: Option<&Path>, data_dir: &Path) -> Settings {
        let mut values: HashMap<String, String> =
            std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        if let Some(text) = env_file.and_then(|f| std::fs::read_to_string(f).ok()) {
            values.extend(parse_env(&text));
        }
        Settings { values, data_dir: data_dir.to_path_buf(), env_file: env_file.map(Path::to_path_buf) }
    }

    pub fn with(mut self, key: &str, value: &str) -> Settings {
        self.values.insert(key.into(), value.into());
        self
    }

    pub fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", |v| v.trim())
    }

    fn num(&self, key: &str, fallback: u64) -> u64 {
        match self.get(key).parse::<f64>() {
            Ok(v) if v.is_finite() && (v > 0.0 || (v == 0.0 && key == "DB_POOL_MIN")) => v as u64,
            _ => fallback,
        }
    }

    pub fn port(&self) -> u16 {
        self.get("PORT").parse().unwrap_or(5000)
    }

    pub fn limits(&self) -> Limits {
        let pool_max = self.num("DB_POOL_MAX", 20).max(1);
        Limits {
            db_pool_max: pool_max,
            db_pool_min: self.num("DB_POOL_MIN", 0),
            db_pool_idle_ms: self.num("DB_POOL_IDLE_MS", 30_000),
            db_connect_timeout_ms: self.num("DB_CONNECTION_TIMEOUT_MS", 30_000),
            db_request_timeout_ms: self.num("DB_REQUEST_TIMEOUT_MS", 60_000),
            max_concurrent_queries: self.num("MAX_CONCURRENT_QUERIES", 80).max(1),
            max_queries_per_store: self.num("MAX_QUERIES_PER_STORE", pool_max).clamp(1, pool_max),
            queue_timeout_ms: self.num("QUEUE_TIMEOUT_MS", 60_000),
            store_retry_min_ms: self.num("STORE_RETRY_MIN_MS", 5_000),
            store_retry_max_ms: self.num("STORE_RETRY_MAX_MS", 60_000),
            cache_max_bytes: self.num("CACHE_MAX_MB", 64) * 1024 * 1024,
            log_retention_days: self.num("LOG_RETENTION_DAYS", 14),
            log_memory: self.num("LOG_MEMORY", 5_000),
            connections_refresh_cooldown_ms: self.num("CONNECTIONS_REFRESH_COOLDOWN_MS", 300_000),
            yonolight_check_s: self.num("YONOLIGHT_CHECK_SECONDS", 60).clamp(30, 600),
            db_port: self.num("DB_PORT", 1433) as u16,
        }
    }
}

/// Capacity settings. Each can be changed in .env.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub db_pool_max: u64,
    pub db_pool_min: u64,
    pub db_pool_idle_ms: u64,
    pub db_connect_timeout_ms: u64,
    pub db_request_timeout_ms: u64,
    /// Queries running at once; extras wait in a queue
    pub max_concurrent_queries: u64,
    /// One slow store may never use more than this many slots
    pub max_queries_per_store: u64,
    /// Longest a request waits for a free slot before a clear SERVER_BUSY error
    pub queue_timeout_ms: u64,
    /// After a failed connect, answer instantly for this long instead of hanging
    pub store_retry_min_ms: u64,
    pub store_retry_max_ms: u64,
    pub cache_max_bytes: u64,
    pub log_retention_days: u64,
    pub log_memory: u64,
    pub connections_refresh_cooldown_ms: u64,
    /// How soon a new password, address or store in Yonolight is used here
    pub yonolight_check_s: u64,
    pub db_port: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yonolight_is_asked_every_half_to_ten_minutes() {
        let every = |v: &str| Settings::load(None, &std::env::temp_dir()).with("YONOLIGHT_CHECK_SECONDS", v).limits().yonolight_check_s;
        assert_eq!([every(""), every("30"), every("600"), every("1"), every("9999")], [60, 30, 600, 30, 600]);
    }

    #[test]
    fn changing_the_env_file_keeps_the_rest() {
        let old = "# note\nPORT=5000\nRM_API_KEY='a' # mine\nexport PORT=1\nPORTS=9\n";
        let new = change_env(old, &[("PORT", Some("81".into())), ("CACHE_MAX_MB", Some("5".into())), ("NOT_THERE", None)]);
        assert_eq!(new, "# note\nPORT=\"81\"\nRM_API_KEY='a' # mine\nPORTS=9\nCACHE_MAX_MB=\"5\"\n");
        assert_eq!(parse_env(&new).get("PORT").map(String::as_str), Some("81"));
        assert!(!change_env(&new, &[("CACHE_MAX_MB", None)]).contains("CACHE"));
    }

    #[test]
    fn env_file_means_what_it_always_meant() {
        let env = parse_env("# note\nA=1\nexport B = two words # tail\r\nC=\"x # y\\nz\"\nD='q$HOME'\nE=\nF=ab#cd\nG=a$b\n");
        let get = |k: &str| env.get(k).map(String::as_str);
        assert_eq!(get("A"), Some("1"));
        assert_eq!(get("B"), Some("two words"));
        assert_eq!(get("C"), Some("x # y\nz"));
        assert_eq!(get("D"), Some("q$HOME"));
        assert_eq!(get("E"), Some(""));
        assert_eq!(get("F"), Some("ab"));
        assert_eq!(get("G"), Some("a$b"));
    }
}
