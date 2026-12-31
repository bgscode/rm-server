//! Every failure becomes an `ApiError`: a stable `code` for programs, a plain `message` for
//! people, the raw `detail` from SQL Server, and a `hint` that says what to do next.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// Where the time of one request went.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Trace {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retried: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub sql: Option<Value>,
    pub retry_after_sec: Option<u64>,
    pub trace: Trace,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError { status, code, message: message.into(), ..Default::default() }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> ApiError {
        self.hint = Some(hint.into());
        self
    }
    pub fn detail(mut self, detail: impl Into<String>) -> ApiError {
        self.detail = Some(detail.into());
        self
    }
    fn retry_after(mut self, sec: Option<u64>) -> ApiError {
        self.retry_after_sec = sec;
        self
    }
    pub fn invalid(message: impl Into<String>) -> ApiError {
        ApiError::new(400, "VALIDATION", message)
    }
    pub fn conflict(message: impl Into<String>) -> ApiError {
        ApiError::new(409, "CONFLICT", message)
    }
    pub fn not_found(message: impl Into<String>) -> ApiError {
        ApiError::new(404, "NOT_FOUND", message)
    }

    /// JSON body for any error. `error` and `message` keep the meaning they had in version 1.
    pub fn body(&self) -> Map<String, Value> {
        let mut b = Map::new();
        b.insert("success".into(), json!(false));
        b.insert("error".into(), json!(status_text(self.status)));
        b.insert("code".into(), json!(self.code));
        b.insert("message".into(), json!(self.message));
        if let Some(d) = self.detail.as_ref().filter(|d| **d != self.message) {
            b.insert("detail".into(), json!(d));
        }
        if let Some(h) = &self.hint {
            b.insert("hint".into(), json!(h));
        }
        if let Some(s) = &self.sql {
            b.insert("sql".into(), s.clone());
        }
        if let Some(s) = self.retry_after_sec {
            b.insert("retryAfterSec".into(), json!(s));
        }
        b
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        499 => "Client Closed Request",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        507 => "Insufficient Storage",
        _ => "Error",
    }
}

/// One address tried while connecting.
#[derive(Clone, Debug)]
pub struct Attempt {
    pub kind: &'static str,
    pub host: String,
    pub message: String,
}

/// What can go wrong between a request and SQL Server.
#[derive(Clone, Debug)]
pub enum DbError {
    StoreNotFound(String),
    CatalogUnavailable(String),
    QueueTimeout(u64),
    Connect { message: String, attempts: Vec<Attempt>, retry_after_sec: Option<u64> },
    QueryTimeout(u64),
    /// The link broke, as opposed to SQL Server rejecting the query
    Link(String),
    Sql { number: u32, line: u32, state: u8, class: u8, procedure: String, message: String },
    /// A large answer could not be written to this PC's disk
    Disk(String),
    Other(String),
}

static AUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)elogin|login failed|password|authentication|login is invalid|not associated with a trusted").unwrap()
});

impl DbError {
    pub fn message(&self) -> String {
        match self {
            DbError::QueueTimeout(ms) => format!("No free query slot after {ms}ms"),
            DbError::QueryTimeout(ms) => format!("Stopped after {} seconds", (*ms as f64 / 100.0).round() / 10.0),
            DbError::StoreNotFound(m) | DbError::CatalogUnavailable(m) | DbError::Link(m) | DbError::Disk(m) | DbError::Other(m) => m.clone(),
            DbError::Connect { message, .. } | DbError::Sql { message, .. } => message.clone(),
        }
    }

    pub fn is_auth(&self) -> bool {
        match self {
            DbError::Connect { message, attempts, .. } => {
                AUTH.is_match(message) || attempts.iter().any(|a| AUTH.is_match(&a.message))
            }
            _ => AUTH.is_match(&self.message()),
        }
    }

    pub fn to_api(&self, store: &str, api: &str) -> ApiError {
        match self {
            DbError::StoreNotFound(m) => ApiError::new(400, "STORE_NOT_FOUND", m)
                .hint("Check the store code and fiscal year on the Stores page. If the store is new, press “Refresh from Yonolight”."),
            DbError::CatalogUnavailable(m) => {
                ApiError::new(503, "CATALOG_UNAVAILABLE", "Could not load the store list from Yonolight")
                    .detail(m)
                    .hint("Check the internet connection of this PC and YONOLIGHT_API_KEY in .env.")
            }
            DbError::QueueTimeout(_) => {
                ApiError::new(503, "SERVER_BUSY", "Too many queries are running; this one waited too long for its turn")
                    .detail(self.message())
                    .hint("Look for a slow API on the Overview page. Turning on caching for it usually fixes this.")
                    .retry_after(Some(5))
            }
            DbError::Connect { message, attempts, retry_after_sec } => {
                let tried: Vec<String> = attempts
                    .iter()
                    .map(|a| format!("{} {}: {}", if a.kind == "vpn" { "VPN" } else { "Static IP" }, a.host, a.message))
                    .collect();
                let detail = if tried.is_empty() { message.clone() } else { tried.join(" | ") };
                let err = if self.is_auth() {
                    ApiError::new(503, "STORE_LOGIN_FAILED", format!("SQL login was refused for store \"{store}\""))
                        .hint("The username, password or database name in Yonolight is wrong. Fix it there, then press “Refresh from Yonolight”.")
                } else {
                    ApiError::new(503, "STORE_UNREACHABLE", format!("Could not reach the database of store \"{store}\""))
                        .hint("Check that the store server is on, its internet is working, and the VPN is connected.")
                };
                err.detail(detail).retry_after(*retry_after_sec)
            }
            DbError::QueryTimeout(_) => ApiError::new(504, "QUERY_TIMEOUT", "The query took too long and was stopped")
                .detail(self.message())
                .hint("Ask for a shorter date range, add an index, or raise the time limit of this API."),
            DbError::Link(m) => ApiError::new(
                503,
                "STORE_CONNECTION_LOST",
                format!("Connection to store \"{store}\" dropped during the query"),
            )
            .detail(m)
            .hint("Send the request again. If it keeps happening, check the store’s internet or VPN."),
            DbError::Sql { number, line, state, procedure, message, .. } => {
                let mut err = ApiError::new(
                    if matches!(number, 1205 | 1222) { 503 } else { 500 },
                    if *number == 1205 { "SQL_DEADLOCK" } else { "SQL_ERROR" },
                    format!("SQL error in \"{api}\": {message}"),
                )
                .detail(message);
                err.hint = sql_hint(*number).map(str::to_string);
                let procedure = if procedure.is_empty() { Value::Null } else { json!(procedure) };
                err.sql = Some(json!({ "number": number, "line": line, "state": state, "procedure": procedure }));
                err
            }
            DbError::Disk(m) => ApiError::new(507, "ANSWER_TOO_LARGE", "The answer is too large for the free space on the RM Server PC")
                .detail(m)
                .hint("Free some disk space on that PC, or ask for fewer days, columns or stores."),
            DbError::Other(m) => ApiError::new(500, "INTERNAL_ERROR", format!("Failed to run API: {api}")).detail(m),
        }
    }
}

fn sql_hint(number: u32) -> Option<&'static str> {
    Some(match number {
        102 | 170 => "SQL syntax error. Check the query near the text named above.",
        105 => "A quote is not closed in the SQL.",
        137 => "The SQL uses a @parameter that is not in the Parameters list. Add it, or fix the spelling.",
        156 => "SQL syntax error. Check the query near the keyword named above.",
        201 => "The stored procedure needs a parameter that was not sent.",
        207 => "This column does not exist in this store’s database. Check the spelling, or whether this store runs an older version.",
        208 => "This table or view does not exist in this store’s database. Check the name, or whether the store points to the right database.",
        209 => "Two tables have a column with this name. Write it as table.column.",
        229 => "The SQL login for this store has no permission on this object.",
        241 => "A text value could not be read as a date. Use YYYY-MM-DD.",
        242 => "A date value is out of range. Use YYYY-MM-DD.",
        245 => "A text value was compared with a number column. Check parameter types.",
        1205 => "Two queries blocked each other and SQL Server stopped this one. Send the request again.",
        1222 => "The table is locked by another process. Send the request again in a moment.",
        2812 => "This stored procedure does not exist in this store’s database.",
        4060 => "The database name in Yonolight is wrong, or this login cannot open it.",
        8114 => "A parameter value could not be converted. Check parameter types.",
        8115 => "A number is too large for its column type.",
        8120 => "Every column in SELECT must be in GROUP BY or inside SUM/COUNT/MAX.",
        8134 => "The SQL divides by zero. Wrap the divisor in NULLIF(x, 0).",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_errors_keep_number_line_and_message() {
        let err = DbError::Sql { number: 207, line: 4, state: 1, class: 16, procedure: String::new(), message: "Invalid column name 'X'.".into() };
        let body = err.to_api("A", "item").body();
        assert_eq!(body["code"], "SQL_ERROR");
        assert_eq!(body["sql"]["line"], 4);
        assert!(body["message"].as_str().unwrap().contains("Invalid column name"));
        assert!(body.contains_key("hint"));
    }
}
