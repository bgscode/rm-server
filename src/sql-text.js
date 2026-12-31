/** SQL with comments, strings and quoted identifiers blanked out, for safe keyword checks. */
function bareSql(text) {
  return String(text || '').replace(
    /--[^\n]*|\/\*[\s\S]*?\*\/|'(?:[^']|'')*'|\[[^\]]*\]|"[^"]*"/g,
    ' '
  );
}

const WRITES =
  /\b(insert|update|delete|merge|into|exec|execute|truncate|drop|alter|create|grant|revoke|deny|backup|restore|shutdown|kill|dbcc|reconfigure|waitfor|openrowset|openquery|begin\s+tran|writetext|updatetext)\b/i;

/** True only when the SQL clearly just reads. Unsure means false. */
function isReadOnly(text) {
  const bare = bareSql(text);
  return /^[\s;(]*(select|with|declare|set)\b/i.test(bare) && !WRITES.test(bare);
}

/** @names used in the SQL that it does not DECLARE itself. */
function usedParams(text) {
  const bare = bareSql(text);
  const declared = new Set();
  for (const m of bare.matchAll(/\bdeclare\b([\s\S]*?)(?=;|\bselect\b|\bset\b|\bwith\b|\binsert\b|\bif\b|$)/gi)) {
    for (const v of m[1].matchAll(/@([A-Za-z_]\w*)/g)) declared.add(v[1].toLowerCase());
  }
  const used = new Map();
  for (const m of bare.matchAll(/(?<![@\w])@([A-Za-z_]\w*)/g)) {
    const key = m[1].toLowerCase();
    if (!declared.has(key) && !used.has(key)) used.set(key, m[1]);
  }
  return [...used.values()];
}

module.exports = { isReadOnly, usedParams };
