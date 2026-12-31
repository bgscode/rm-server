use crate::errors::ApiError;
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

pub const TYPES: [&str; 10] =
    ["store", "fiscalYear", "string", "nvarchar", "int", "bigint", "decimal", "date", "datetime", "bool"];

const FISCAL_YEAR_KEYS: [&str; 5] = ["fiscalYear", "fiscal_year", "fy", "fiscalYearId", "fiscal_year_id"];
const STORE_KEYS: [&str; 4] = ["store", "storeId", "store_id", "connection"];

/// Defaults that are worked out at request time, in this PC's local time.
pub const TOKENS: [&str; 6] =
    ["__TODAY__", "__YESTERDAY__", "__MONTH_START__", "__YEAR__", "__FY_START__", "__FY_CODE__"];

fn token(name: &str, today: NaiveDate) -> Option<String> {
    // The Indian financial year runs from April to March.
    let fy = if today.month() >= 4 { today.year() } else { today.year() - 1 };
    Some(match name {
        "__TODAY__" => today.to_string(),
        "__YESTERDAY__" => today.pred_opt()?.to_string(),
        "__MONTH_START__" => today.with_day(1)?.to_string(),
        "__YEAR__" => today.year().to_string(),
        "__FY_START__" => format!("{fy}-04-01"),
        "__FY_CODE__" => format!("{:02}", fy % 100),
        _ => return None,
    })
}

/// One parameter of an API, as saved in apis.json.
#[derive(Clone, Debug, Default)]
pub struct Param {
    pub name: String,
    /// Lower case
    pub kind: String,
    pub required: bool,
    pub default: Option<String>,
    pub aliases: Vec<String>,
    pub like_wrap: bool,
    pub size: Option<u32>,
}

impl Param {
    pub fn from_json(v: &Value) -> Param {
        let text = |k: &str| v.get(k).and_then(js_string);
        Param {
            name: text("name").unwrap_or_default(),
            kind: text("type").unwrap_or_else(|| "string".into()).to_lowercase(),
            required: v.get("required").is_some_and(truthy),
            default: text("default").filter(|d| !d.is_empty()),
            aliases: v.get("aliases").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(js_string).collect()),
            like_wrap: text("transform").as_deref() == Some("likeWrap"),
            size: v.get("size").and_then(Value::as_u64).map(|n| n as u32).filter(|n| *n > 0),
        }
    }
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// The text a value sent as JSON stands for: 5 and "5" mean the same.
pub fn js_string(v: &Value) -> Option<String> {
    Some(match v {
        Value::Null => return None,
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) if n.is_f64() => ryu_js::Buffer::new().format(n.as_f64()?).to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => a.iter().map(|x| js_string(x).unwrap_or_default()).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    })
}

/// Everything a caller can send values in.
#[derive(Default)]
pub struct Input {
    pub query: HashMap<String, String>,
    pub body: Map<String, Value>,
    /// Lower-case names
    pub headers: HashMap<String, String>,
}

impl Input {
    pub fn parse_query(query: &str) -> HashMap<String, String> {
        let mut out: HashMap<String, String> = HashMap::new();
        for (k, v) in form_urlencoded::parse(query.as_bytes()) {
            out.entry(k.into_owned()).and_modify(|old| *old = format!("{old},{v}")).or_insert_with(|| v.into_owned());
        }
        out
    }

    fn pick<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Option<String> {
        for key in keys.into_iter().filter(|k| !k.is_empty()) {
            let header = format!("x-{}", key.to_lowercase().replace('_', "-"));
            let sent = [self.query.get(key).cloned(), self.body.get(key).and_then(js_string), self.headers.get(&header).cloned()];
            if let Some(v) = sent.into_iter().flatten().map(|v| v.trim().to_string()).find(|v| !v.is_empty()) {
                return Some(v);
            }
        }
        None
    }
}

static YMD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{1,2})-(\d{1,2})(.*)$").unwrap());
static COMPACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})(\d\d)(\d\d)()$").unwrap());
static DMY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{1,2})[-/.](\d{1,2})[-/.](\d{4})(.*)$").unwrap());
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[T\s]+(\d{1,2}):(\d\d)(?::(\d\d)(?:\.(\d{1,3})\d*)?)?\s*(?:Z|[+-]\d\d:?\d\d)?$").unwrap()
});

/// Accepts 2026-12-31, 20261231, 31-12-2026 and 31/12/2026, optionally followed by a time.
/// The date typed is exactly the date compared: no time zone is ever applied.
pub fn parse_date(value: &str, with_time: bool) -> Option<NaiveDateTime> {
    let text = value.trim();
    let (y, m, d, rest) = if let Some(c) = YMD.captures(text).or_else(|| COMPACT.captures(text)) {
        (c[1].to_string(), c[2].to_string(), c[3].to_string(), c[4].to_string())
    } else {
        let c = DMY.captures(text)?;
        (c[3].to_string(), c[2].to_string(), c[1].to_string(), c[4].to_string())
    };
    let time = TIME.captures(&rest);
    if !rest.trim().is_empty() && time.is_none() {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)?;
    let clock = match time.filter(|_| with_time) {
        Some(t) => {
            let n = |i: usize| t.get(i).map_or(0, |v| v.as_str().parse::<u32>().unwrap_or(0));
            NaiveTime::from_hms_milli_opt(n(1), n(2), n(3), n(4))?
        }
        None => NaiveTime::MIN,
    };
    Some(date.and_time(clock))
}

/// A value ready for SQL Server: its declared type, and its text (None is NULL).
#[derive(Clone, Debug, PartialEq)]
pub struct Bind {
    pub name: String,
    pub sql_type: String,
    pub value: Option<String>,
}

fn sql_type(param: &Param) -> String {
    match param.kind.as_str() {
        "date" => "date".into(),
        "datetime" => "datetime".into(),
        "int" | "integer" => "int".into(),
        "bigint" => "bigint".into(),
        "decimal" | "number" => "decimal(18,2)".into(),
        "bool" => "bit".into(),
        "nvarchar" => param.size.filter(|n| *n <= 4000).map_or("nvarchar(max)".into(), |n| format!("nvarchar({n})")),
        _ => match param.size.unwrap_or(200) {
            n if n <= 8000 => format!("varchar({n})"),
            _ => "varchar(max)".into(),
        },
    }
}

fn number(raw: &str) -> Option<f64> {
    let ok = raw.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'));
    raw.parse::<f64>().ok().filter(|n| ok && n.is_finite())
}

/// Text from the caller → text SQL Server will read as the right type.
fn convert(param: &Param, raw: &str) -> Result<String, ApiError> {
    let bad = |expected: &str| {
        let shown: String = raw.chars().take(80).collect();
        ApiError::new(400, "PARAM_INVALID", format!("{} must be {expected}, got \"{shown}\"", param.name))
            .hint(format!("Send {} as {expected}.", param.name))
    };
    match param.kind.as_str() {
        "date" => {
            let d = parse_date(raw, false).ok_or_else(|| bad("a date like 2026-12-31"))?;
            Ok(d.format("%Y%m%d").to_string())
        }
        "datetime" => {
            let d = parse_date(raw, true).ok_or_else(|| bad("a date and time like 2026-12-31 18:30"))?;
            Ok(format!("{}.{:03}", d.format("%Y-%m-%dT%H:%M:%S"), d.nanosecond() / 1_000_000))
        }
        "int" | "integer" => number(raw)
            .filter(|n| n.fract() == 0.0 && n.abs() <= 2147483647.0)
            .map(|n| (n as i64).to_string())
            .ok_or_else(|| bad("a whole number")),
        "bigint" => {
            let digits = raw.strip_prefix('-').unwrap_or(raw);
            let ok = (1..=18).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
            ok.then(|| raw.to_string()).ok_or_else(|| bad("a whole number"))
        }
        "decimal" | "number" => {
            let n = number(raw).ok_or_else(|| bad("a number"))?;
            let cents = (n.abs() * 100.0).round() as u128;
            Ok(format!("{}{}.{:02}", if n < 0.0 { "-" } else { "" }, cents / 100, cents % 100))
        }
        "bool" => match raw.to_lowercase().as_str() {
            "1" | "true" | "yes" | "y" => Ok("1".into()),
            "0" | "false" | "no" | "n" => Ok("0".into()),
            _ => Err(bad("true or false")),
        },
        _ => Ok(raw.to_string()),
    }
}

/// What a request asked for. Filled as far as possible even when `resolve` fails, for the request log.
#[derive(Clone, Default, Debug)]
pub struct Resolved {
    pub store: String,
    pub fiscal_year: Option<String>,
    pub values: Map<String, Value>,
    pub binds: Vec<Bind>,
}

/// Read every parameter of an API from a request.
pub fn resolve(params: &[Param], input: &Input, out: &mut Resolved) -> Result<(), ApiError> {
    read(params, input, false, out)
}

/// For an API that has its own list of stores: naming a store or a year is optional and only narrows that list.
pub fn resolve_many(params: &[Param], input: &Input, out: &mut Resolved) -> Result<(), ApiError> {
    read(params, input, true, out)
}

fn read(params: &[Param], input: &Input, many: bool, out: &mut Resolved) -> Result<(), ApiError> {
    let mut inputs: Vec<(&Param, Option<String>)> = vec![];
    let mut missing: Vec<&str> = vec![];
    let (mut has_fy, mut has_store) = (false, false);

    for p in params {
        has_store |= p.kind == "store";
        has_fy |= p.kind == "fiscalyear";
        let is_value = !matches!(p.kind.as_str(), "store" | "fiscalyear");
        let sent = input.pick(std::iter::once(p.name.as_str()).chain(p.aliases.iter().map(String::as_str)));
        let value = sent.or_else(|| {
            let d = p.default.as_ref().filter(|_| is_value || !many)?;
            token(d, Local::now().date_naive()).or_else(|| Some(d.clone()))
        });
        let Some(mut value) = value else {
            if p.required && (is_value || !many) {
                missing.push(&p.name);
            }
            // Optional parameters that were not sent stay NULL when the SQL mentions them,
            // instead of failing with "must declare the scalar variable".
            if is_value {
                inputs.push((p, None));
            }
            continue;
        };
        if p.like_wrap && !value.contains('%') {
            value = format!("%{value}%");
        }
        out.values.insert(p.name.clone(), Value::String(value.clone()));
        match p.kind.as_str() {
            "store" if out.store.is_empty() => out.store = value,
            "fiscalyear" if out.fiscal_year.is_none() => out.fiscal_year = Some(value),
            _ if is_value => inputs.push((p, Some(value))),
            _ => {}
        }
    }

    if !has_store {
        let named = out.values.get("store").and_then(|v| v.as_str().map(str::to_string));
        out.store = named.or_else(|| input.pick(STORE_KEYS)).unwrap_or_default();
    }
    if !has_fy {
        out.fiscal_year = input.pick(FISCAL_YEAR_KEYS);
    }
    if out.store.is_empty() && missing.is_empty() && !many {
        missing.push("store");
    }
    if !missing.is_empty() {
        let verb = if missing.len() > 1 { "are" } else { "is" };
        let example: Vec<String> = missing.iter().map(|n| format!("{n}=…")).collect();
        return Err(ApiError::new(400, "PARAM_MISSING", format!("{} {verb} required", missing.join(", ")))
            .hint(format!("Add {} to the request.", example.join("&"))));
    }
    for (p, value) in inputs {
        let value = value.map(|v| convert(p, &v)).transpose()?;
        out.binds.push(Bind { name: p.name.clone(), sql_type: sql_type(p), value });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(params: Value, query: &[(&str, &str)]) -> Result<Vec<Bind>, ApiError> {
        let mut all = vec![Param::from_json(&json!({"name":"store","type":"store","required":true}))];
        all.extend(params.as_array().unwrap().iter().map(Param::from_json));
        let mut input = Input::default();
        input.query = query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut out = Resolved::default();
        resolve(&all, &input, &mut out).map(|_| out.binds)
    }
    fn value(params: Value, query: &[(&str, &str)]) -> Option<String> {
        let mut q = vec![("store", "A")];
        q.extend(query);
        run(params, &q).unwrap().remove(0).value
    }

    #[test]
    fn dates_keep_the_day_that_was_typed() {
        let iso = |v: &str, t| parse_date(v, t).map(|d| d.format("%Y-%m-%dT%H:%M").to_string());
        for v in ["2026-12-31", "31/12/2026", "20261231", "2026-12-31 18:30"] {
            assert_eq!(iso(v, false).as_deref(), Some("2026-12-31T00:00"), "{v}");
        }
        assert_eq!(iso("2026-12-31 18:30", true).as_deref(), Some("2026-12-31T18:30"));
        assert_eq!(iso("2026-12-31T18:30:05.123Z", true).as_deref(), Some("2026-12-31T18:30"));
        for bad in ["2026-02-30", "hello", "2026-13-01", "2026-12-31abc"] {
            assert_eq!(iso(bad, true), None, "{bad}");
        }
    }

    #[test]
    fn aliases_defaults_like_null_and_clear_errors() {
        assert_eq!(value(json!([{"name":"bill","type":"nvarchar","aliases":["billNo"],"transform":"likeWrap"}]), &[("billNo", "55")]).as_deref(), Some("%55%"));
        assert_eq!(value(json!([{"name":"min","type":"decimal","default":"0"}]), &[]).as_deref(), Some("0.00"));
        assert_eq!(value(json!([{"name":"n","type":"decimal"}]), &[("n", "-1.005")]).as_deref(), Some("-1.00"));
        assert_eq!(value(json!([{"name":"opt","type":"string"}]), &[]), None);
        assert_eq!(value(json!([{"name":"d","type":"date"}]), &[("d", "31-12-2026")]).as_deref(), Some("20261231"));
        assert_eq!(run(json!([{"name":"n","type":"int"}]), &[("store", "A"), ("n", "abc")]).unwrap_err().code, "PARAM_INVALID");
        let err = run(json!([]), &[]).unwrap_err();
        assert_eq!((err.code, err.message.as_str()), ("PARAM_MISSING", "store is required"));
    }

    #[test]
    fn several_stores_need_no_store_but_still_need_values() {
        let all: Vec<Param> = json!([{"name":"store","type":"store","required":true,"default":"A"},{"name":"code","type":"string","required":true}])
            .as_array().unwrap().iter().map(Param::from_json).collect();
        let mut input = Input::default();
        let mut out = Resolved::default();
        assert_eq!(resolve_many(&all, &input, &mut out).unwrap_err().message, "code is required");
        input.query.insert("code".into(), "5".into());
        resolve_many(&all, &input, &mut out).unwrap();
        assert_eq!(out.store, "");
        input.body.insert("store".into(), json!(["A", "B"]));
        resolve_many(&all, &input, &mut out).unwrap();
        assert_eq!(out.store, "A,B");
    }

    #[test]
    fn financial_year_tokens() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(token("__FY_START__", day(2026, 3, 31)).unwrap(), "2025-04-01");
        assert_eq!(token("__FY_CODE__", day(2026, 4, 1)).unwrap(), "26");
        assert_eq!(token("__YESTERDAY__", day(2026, 1, 1)).unwrap(), "2025-12-31");
    }
}
