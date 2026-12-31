//! SQL Server rows → JSON text, in exactly the shape earlier versions sent.
use crate::spool::{Piece, Spill, IN_MEMORY};
use chrono::{DateTime, SecondsFormat};
use std::fmt::Write;
use std::path::Path;
use tiberius::{Column, ColumnData, Row};

const DAY_MS: i64 = 86_400_000;
/// Days from 1 January of year 1 to 1970, and from 1900 to 1970
const DAYS_0001: i64 = 719_162;
const DAYS_1900: i64 = 25_567;
/// SQL Server splits FOR JSON / FOR XML output over many rows under these column names.
const CHUNKED: [&str; 2] = ["JSON_F52E2B61-18A1-11d1-B105-00805F49916B", "XML_F52E2B61-18A1-11d1-B105-00805F49916B"];

#[derive(Default)]
pub struct Rows {
    /// Comma-separated JSON objects, without the brackets. The start may be in `spill` already.
    pub json: String,
    spill: Option<Spill>,
    pub count: usize,
    /// Size of all rows as JSON, kept or not
    pub bytes: usize,
    /// Only this many rows are kept, the rest just counted; 0 keeps all
    keep: usize,
    /// Each output key with the columns that share it
    keys: Vec<(String, Vec<usize>)>,
    chunked: bool,
}

fn quote(out: &mut String, text: &str) {
    out.push_str(&serde_json::to_string(text).unwrap_or_default());
}

impl Rows {
    pub fn keeping(keep: usize) -> Rows {
        Rows { keep, ..Default::default() }
    }

    pub fn columns(&mut self, columns: &[Column]) {
        for (i, c) in columns.iter().enumerate() {
            let mut key = String::new();
            quote(&mut key, c.name());
            match self.keys.iter_mut().find(|(k, _)| *k == key) {
                Some((_, at)) => at.push(i),
                None => self.keys.push((key, vec![i])),
            }
        }
        if columns.len() == 1 && CHUNKED.contains(&columns[0].name()) {
            self.chunked = true;
            self.json = format!("{{{}:\"", self.keys[0].0);
        }
    }

    pub fn push(&mut self, row: &Row) {
        let cells: Vec<&ColumnData> = row.cells().map(|(_, d)| d).collect();
        if self.chunked {
            if let Some(ColumnData::String(Some(s))) = cells.first() {
                let mut text = String::new();
                quote(&mut text, s);
                self.json.push_str(&text[1..text.len() - 1]);
            }
            return;
        }
        let start = self.json.len();
        if self.count > 0 {
            self.json.push(',');
        }
        self.json.push('{');
        for (n, (key, at)) in self.keys.iter().enumerate() {
            if n > 0 {
                self.json.push(',');
            }
            self.json.push_str(key);
            self.json.push(':');
            // Two columns with one name arrive as a list, so neither is lost.
            if at.len() > 1 {
                self.json.push('[');
            }
            for (k, i) in at.iter().enumerate() {
                if k > 0 {
                    self.json.push(',');
                }
                write_value(&mut self.json, cells[*i]);
            }
            if at.len() > 1 {
                self.json.push(']');
            }
        }
        self.json.push('}');
        self.count += 1;
        self.bytes += self.json.len() - start;
        if self.keep > 0 && self.count > self.keep {
            self.json.truncate(start);
        }
    }

    /// Move what has been read to disk once it is large, so memory use does not grow with the answer.
    pub async fn make_room(&mut self, dir: &Path) -> std::io::Result<()> {
        if self.keep > 0 || self.json.len() < IN_MEMORY {
            return Ok(());
        }
        let spill = match self.spill.take() {
            Some(s) => s,
            None => Spill::new(dir)?,
        };
        let text = std::mem::replace(&mut self.json, String::with_capacity(IN_MEMORY + IN_MEMORY / 8));
        self.bytes += if self.chunked { text.len() } else { 0 };
        self.spill = Some(spill.write(text).await?);
        Ok(())
    }

    /// All rows, in order
    pub fn into_pieces(self) -> Vec<Piece> {
        self.spill.map(Spill::piece).into_iter().chain([Piece::text(self.json)]).collect()
    }

    pub fn finish(&mut self) {
        if self.chunked {
            self.json.push_str("\"}");
            self.count = 1;
            self.bytes += self.json.len();
        }
    }
}

fn write_date(out: &mut String, ms: i64) {
    match DateTime::from_timestamp_millis(ms) {
        Some(d) => {
            let _ = write!(out, "\"{}\"", d.to_rfc3339_opts(SecondsFormat::Millis, true));
        }
        None => out.push_str("null"),
    }
}

fn write_number(out: &mut String, n: f64) {
    if n.is_finite() {
        out.push_str(ryu_js::Buffer::new().format(n));
    } else {
        out.push_str("null");
    }
}

fn time_ms(t: tiberius::time::Time) -> i64 {
    (t.increments() as u128 * 1000 / 10u128.pow(t.scale() as u32)) as i64
}

fn datetime2_ms(d: tiberius::time::DateTime2) -> i64 {
    (d.date().days() as i64 - DAYS_0001) * DAY_MS + time_ms(d.time())
}

fn write_value(out: &mut String, value: &ColumnData) {
    use ColumnData::*;
    let done = match value {
        U8(v) => v.map(|v| write!(out, "{v}").unwrap()),
        I16(v) => v.map(|v| write!(out, "{v}").unwrap()),
        I32(v) => v.map(|v| write!(out, "{v}").unwrap()),
        // Too big for a JavaScript number, so it has always been sent as text
        I64(v) => v.map(|v| write!(out, "\"{v}\"").unwrap()),
        F32(v) => v.map(|v| write_number(out, v as f64)),
        F64(v) => v.map(|v| write_number(out, v)),
        Numeric(v) => v.map(|v| write_number(out, v.value() as f64 / 10f64.powi(v.scale() as i32))),
        Bit(v) => v.map(|v| out.push_str(if v { "true" } else { "false" })),
        String(v) => v.as_ref().map(|v| quote(out, v)),
        Xml(v) => v.as_ref().map(|v| quote(out, &v.to_string())),
        Guid(v) => v.map(|v| write!(out, "\"{}\"", v.hyphenated().to_string().to_uppercase()).unwrap()),
        Binary(v) => v.as_ref().map(|v| {
            out.push_str("{\"type\":\"Buffer\",\"data\":[");
            for (i, b) in v.iter().enumerate() {
                let _ = write!(out, "{}{b}", if i > 0 { "," } else { "" });
            }
            out.push_str("]}");
        }),
        DateTime(v) => v.map(|v| {
            let ms = (v.seconds_fragments() as f64 * 10.0 / 3.0).round() as i64;
            write_date(out, (v.days() as i64 - DAYS_1900) * DAY_MS + ms)
        }),
        SmallDateTime(v) => v.map(|v| write_date(out, (v.days() as i64 - DAYS_1900) * DAY_MS + v.seconds_fragments() as i64 * 60_000)),
        Date(v) => v.map(|v| write_date(out, (v.days() as i64 - DAYS_0001) * DAY_MS)),
        Time(v) => v.map(|v| write_date(out, time_ms(v))),
        DateTime2(v) => v.map(|v| write_date(out, datetime2_ms(v))),
        DateTimeOffset(v) => v.map(|v| write_date(out, datetime2_ms(v.datetime2()))),
    };
    if done.is_none() {
        out.push_str("null");
    }
}
