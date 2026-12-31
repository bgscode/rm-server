use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"--[^\n]*|(?s:/\*.*?\*/)|'(?:[^']|'')*'|\[[^\]]*\]|"[^"]*""#).unwrap());
static READS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\s;(]*(select|with|declare|set)\b").unwrap());
static WRITES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(insert|update|delete|merge|into|exec|execute|truncate|drop|alter|create|grant|revoke|deny|backup|restore|shutdown|kill|dbcc|reconfigure|waitfor|openrowset|openquery|begin\s+tran|writetext|updatetext)\b").unwrap()
});
static DECLARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bdeclare\b").unwrap());
static DECLARE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i);|\b(?:select|set|with|insert|if)\b").unwrap());
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@+[A-Za-z_]\w*").unwrap());

/// SQL with comments, strings and quoted identifiers blanked out, for safe keyword checks.
fn bare(sql: &str) -> String {
    QUOTED.replace_all(sql, " ").into_owned()
}

/// True only when the SQL clearly just reads. Unsure means false.
pub fn is_read_only(sql: &str) -> bool {
    let bare = bare(sql);
    READS.is_match(&bare) && !WRITES.is_match(&bare)
}

/// `@name`s in a piece of SQL, without `@@SYSTEM` ones.
fn variables(text: &str) -> impl Iterator<Item = &str> {
    VARIABLE.find_iter(text).filter_map(move |m| {
        let glued = text[..m.start()].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
        m.as_str().strip_prefix('@').filter(|n| !n.starts_with('@') && !glued)
    })
}

/// @names used in the SQL that it does not DECLARE itself.
pub fn used_params(sql: &str) -> Vec<String> {
    let bare = bare(sql);
    let mut seen = HashSet::new();
    let mut from = 0;
    while let Some(d) = DECLARE.find_at(&bare, from) {
        let end = DECLARE_END.find_at(&bare, d.end()).map_or(bare.len(), |m| m.start());
        seen.extend(variables(&bare[d.end()..end]).map(str::to_lowercase));
        from = end;
    }
    variables(&bare).filter(|n| seen.insert(n.to_lowercase())).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_ignores_strings_and_refuses_writes() {
        assert!(is_read_only("SELECT [update], 'delete' FROM t -- drop"));
        assert!(is_read_only("WITH a AS (SELECT 1 x) SELECT * FROM a"));
        for sql in ["DELETE FROM t", "SELECT * INTO x FROM t", "EXEC dbo.p", "select 1; update t set a=1"] {
            assert!(!is_read_only(sql), "{sql}");
        }
        assert_eq!(used_params("DECLARE @a int = 1; SELECT @a, @b, '@c', @@ROWCOUNT, @B"), ["b"]);
    }
}
