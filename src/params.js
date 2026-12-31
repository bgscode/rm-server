const sql = require('mssql');
const { ApiError } = require('./errors');

const TYPES = ['store', 'fiscalYear', 'string', 'nvarchar', 'int', 'bigint', 'decimal', 'date', 'datetime', 'bool'];

const FISCAL_YEAR_KEYS = ['fiscalYear', 'fiscal_year', 'fy', 'fiscalYearId', 'fiscal_year_id'];
const STORE_KEYS = ['store', 'storeId', 'store_id', 'connection'];

const pad = (n) => String(n).padStart(2, '0');
const ymd = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
/** First calendar year of the Indian financial year (April to March). */
const fyStartYear = (d) => (d.getMonth() >= 3 ? d.getFullYear() : d.getFullYear() - 1);

/** Defaults that are worked out at request time, in this PC's local time. */
const TOKENS = {
  __TODAY__: (d) => ymd(d),
  __YESTERDAY__: (d) => ymd(new Date(d.getFullYear(), d.getMonth(), d.getDate() - 1)),
  __MONTH_START__: (d) => ymd(new Date(d.getFullYear(), d.getMonth(), 1)),
  __YEAR__: (d) => String(d.getFullYear()),
  __FY_START__: (d) => `${fyStartYear(d)}-04-01`,
  __FY_CODE__: (d) => pad(fyStartYear(d) % 100),
};

function pickFromRequest(req, keys) {
  const body = req.body && typeof req.body === 'object' ? req.body : {};
  for (const key of keys) {
    if (!key) continue;
    const header = `x-${String(key).toLowerCase().replace(/_/g, '-')}`;
    for (const value of [req.query?.[key], body[key], req.headers?.[header]]) {
      if (value != null && String(value).trim() !== '') return String(value).trim();
    }
  }
  return null;
}

function pickValue(req, param) {
  const sent = pickFromRequest(req, [
    param.name,
    ...(Array.isArray(param.aliases) ? param.aliases : []),
  ]);
  if (sent != null) return sent;
  if (param.default == null || param.default === '') return null;
  const token = TOKENS[param.default];
  return token ? token(new Date()) : String(param.default);
}

/**
 * Accepts 2026-12-31, 20261231, 31-12-2026 and 31/12/2026, optionally followed
 * by a time. Returned as UTC parts because the driver writes UTC parts to SQL,
 * so the date typed is exactly the date compared.
 */
function parseDate(value, withTime) {
  const text = String(value).trim();
  let y;
  let m;
  let d;
  let match = text.match(/^(\d{4})-(\d{1,2})-(\d{1,2})(.*)$/) || text.match(/^(\d{4})(\d\d)(\d\d)()$/);
  if (match) [, y, m, d] = match;
  else {
    match = text.match(/^(\d{1,2})[-/.](\d{1,2})[-/.](\d{4})(.*)$/);
    if (!match) return null;
    [, d, m, y] = match;
  }
  const rest = match[4];
  const time = rest.match(/^[T\s]+(\d{1,2}):(\d\d)(?::(\d\d)(?:\.(\d{1,3})\d*)?)?\s*(?:Z|[+-]\d\d:?\d\d)?$/);
  if (rest.trim() && !time) return null;
  const [hh, mm, ss, ms] = time && withTime ? time.slice(1).map((n) => Number(n || 0)) : [0, 0, 0, 0];
  const out = new Date(Date.UTC(+y, m - 1, +d, hh, mm, ss, ms));
  const valid =
    out.getUTCFullYear() === +y && out.getUTCMonth() === m - 1 && out.getUTCDate() === +d && hh < 24 && mm < 60;
  return valid ? out : null;
}

/** Text from the caller → [SQL type, value]. Throws PARAM_INVALID when it cannot fit. */
function convert(param, raw) {
  const type = (param.type || 'string').toLowerCase();
  const bad = (expected) => {
    throw new ApiError(400, 'PARAM_INVALID', `${param.name} must be ${expected}, got "${String(raw).slice(0, 80)}"`, {
      hint: `Send ${param.name} as ${expected}.`,
    });
  };

  switch (type) {
    case 'date':
    case 'datetime': {
      const value = parseDate(raw, type === 'datetime');
      if (!value) bad(type === 'date' ? 'a date like 2026-12-31' : 'a date and time like 2026-12-31 18:30');
      return [type === 'date' ? sql.Date : sql.DateTime, value];
    }
    case 'int':
    case 'integer': {
      const n = Number(raw);
      if (!Number.isInteger(n) || Math.abs(n) > 2147483647) bad('a whole number');
      return [sql.Int, n];
    }
    case 'bigint':
      if (!/^-?\d{1,18}$/.test(raw)) bad('a whole number');
      return [sql.BigInt, String(raw)];
    case 'decimal':
    case 'number': {
      const n = Number(raw);
      if (!Number.isFinite(n)) bad('a number');
      return [sql.Decimal(18, 2), n];
    }
    case 'bool':
      if (/^(1|true|yes|y)$/i.test(raw)) return [sql.Bit, true];
      if (/^(0|false|no|n)$/i.test(raw)) return [sql.Bit, false];
      return bad('true or false');
    case 'nvarchar':
      return [sql.NVarChar(param.size || sql.MAX), String(raw)];
    default:
      return [sql.VarChar(param.size || 200), String(raw)];
  }
}

/** Read every parameter of an API from a request. */
function resolveParams(apiDef, req) {
  const params = Array.isArray(apiDef.params) ? apiDef.params : [];
  const values = {};
  const inputs = [];
  const missing = [];
  let store = null;
  let fiscalYear = null;
  let hasFyParam = false;
  let hasStoreParam = false;

  for (const param of params) {
    const type = (param.type || '').toLowerCase();
    if (type === 'store') hasStoreParam = true;
    if (type === 'fiscalyear') hasFyParam = true;
    let value = pickValue(req, param);
    if (value == null || value === '') {
      if (param.required) missing.push(param.name);
      continue;
    }
    if (param.transform === 'likeWrap' && !value.includes('%')) value = `%${value}%`;
    values[param.name] = value;
    if (type === 'store') store = store || value;
    else if (type === 'fiscalyear') fiscalYear = fiscalYear || value;
    else inputs.push({ param, value });
  }

  if (!hasStoreParam) store = values.store || pickFromRequest(req, STORE_KEYS);
  if (!hasFyParam) fiscalYear = pickFromRequest(req, FISCAL_YEAR_KEYS);
  if (!store && !missing.length) missing.push('store');

  const partial = { store, fiscalYear, values };
  if (missing.length) {
    const err = new ApiError(
      400,
      'PARAM_MISSING',
      `${missing.join(', ')} ${missing.length > 1 ? 'are' : 'is'} required`,
      { hint: `Add ${missing.map((n) => `${n}=…`).join('&')} to the request.` }
    );
    err.partial = partial;
    throw err;
  }

  try {
    const bound = inputs.map(({ param, value }) => [param.name, ...convert(param, value)]);
    // Optional parameters that were not sent stay NULL when the SQL mentions them,
    // instead of failing with "must declare the scalar variable".
    for (const param of params) {
      const type = (param.type || '').toLowerCase();
      if (type === 'store' || type === 'fiscalyear' || values[param.name] != null) continue;
      bound.push([param.name, nullType(type), null]);
    }
    return { ...partial, bind: (request) => bound.forEach((b) => request.input(...b)) };
  } catch (err) {
    err.partial = partial;
    throw err;
  }
}

function nullType(type) {
  return (
    { date: sql.Date, datetime: sql.DateTime, int: sql.Int, integer: sql.Int, bigint: sql.BigInt, bool: sql.Bit,
      decimal: sql.Decimal(18, 2), number: sql.Decimal(18, 2), nvarchar: sql.NVarChar(sql.MAX) }[type] || sql.VarChar(200)
  );
}

module.exports = { TYPES, TOKENS, resolveParams, parseDate };
