/**
 * Every failure becomes an ApiError: a stable `code` for programs, a plain
 * `message` for people, the raw `detail` from SQL Server, and a `hint` that
 * says what to do next.
 */
class ApiError extends Error {
  constructor(status, code, message, extra = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.detail = extra.detail || null;
    this.hint = extra.hint || null;
    this.sql = extra.sql || null;
    this.retryAfterSec = extra.retryAfterSec || null;
    if (extra.cause) this.cause = extra.cause;
  }
}

const STATUS_TEXT = {
  400: 'Bad Request',
  401: 'Unauthorized',
  404: 'Not Found',
  409: 'Conflict',
  413: 'Payload Too Large',
  499: 'Client Closed Request',
  500: 'Internal Server Error',
  503: 'Service Unavailable',
  504: 'Gateway Timeout',
};

const SQL_HINTS = {
  102: 'SQL syntax error. Check the query near the text named above.',
  105: 'A quote is not closed in the SQL.',
  137: 'The SQL uses a @parameter that is not in the Parameters list. Add it, or fix the spelling.',
  156: 'SQL syntax error. Check the query near the keyword named above.',
  170: 'SQL syntax error. Check the query near the text named above.',
  201: 'The stored procedure needs a parameter that was not sent.',
  207: 'This column does not exist in this store’s database. Check the spelling, or whether this store runs an older version.',
  208: 'This table or view does not exist in this store’s database. Check the name, or whether the store points to the right database.',
  209: 'Two tables have a column with this name. Write it as table.column.',
  229: 'The SQL login for this store has no permission on this object.',
  241: 'A text value could not be read as a date. Use YYYY-MM-DD.',
  242: 'A date value is out of range. Use YYYY-MM-DD.',
  245: 'A text value was compared with a number column. Check parameter types.',
  1205: 'Two queries blocked each other and SQL Server stopped this one. Send the request again.',
  1222: 'The table is locked by another process. Send the request again in a moment.',
  2812: 'This stored procedure does not exist in this store’s database.',
  4060: 'The database name in Yonolight is wrong, or this login cannot open it.',
  8114: 'A parameter value could not be converted. Check parameter types.',
  8115: 'A number is too large for its column type.',
  8120: 'Every column in SELECT must be in GROUP BY or inside SUM/COUNT/MAX.',
  8134: 'The SQL divides by zero. Wrap the divisor in NULLIF(x, 0).',
};

function textOf(err) {
  const parts = [err?.message, err?.code];
  for (const item of Array.isArray(err?.errors) ? err.errors : []) {
    parts.push(item?.message, item?.code);
  }
  return parts.filter(Boolean).join(' ');
}

function isAuthFailure(err) {
  return /elogin|login failed|password|authentication|login is invalid|not associated with a trusted/i.test(
    textOf(err)
  );
}

/** The link to SQL Server broke (as opposed to SQL Server rejecting the query). */
function isLinkFailure(err) {
  if (err?.name === 'ConnectionError') return true;
  return ['ESOCKET', 'ECONNCLOSED', 'ENOTOPEN', 'ECONNRESET', 'EINVALIDSTATE'].includes(
    err?.code
  );
}

function describeAttempts(err) {
  return (err.errors || [])
    .map((e) => `${e.kind === 'vpn' ? 'VPN' : 'Static IP'} ${e.host}: ${e.message}`)
    .join(' | ');
}

/** Convert anything thrown while running an API into an ApiError. */
function toApiError(err, { store, api } = {}) {
  if (err instanceof ApiError) return err;

  if (err?.code === 'STORE_NOT_FOUND') {
    return new ApiError(400, 'STORE_NOT_FOUND', err.message, {
      hint: 'Check the store code and fiscal year on the Stores page. If the store is new, press “Refresh from Yonolight”.',
    });
  }
  if (err?.code === 'CATALOG_UNAVAILABLE') {
    return new ApiError(503, 'CATALOG_UNAVAILABLE', 'Could not load the store list from Yonolight', {
      detail: err.message,
      hint: 'Check the internet connection of this PC and YONOLIGHT_API_KEY in .env.',
      cause: err,
    });
  }
  if (err?.code === 'QUEUE_TIMEOUT') {
    return new ApiError(503, 'SERVER_BUSY', 'Too many queries are running; this one waited too long for its turn', {
      detail: err.message,
      hint: 'Look for a slow API on the Overview page. Turning on caching for it usually fixes this.',
      retryAfterSec: 5,
      cause: err,
    });
  }
  if (err?.code === 'SQL_CONNECT_FAILED') {
    const auth = isAuthFailure(err);
    const detail = describeAttempts(err) || err.message;
    const extra = { detail, cause: err, retryAfterSec: err.retryAfterSec };
    if (auth) {
      return new ApiError(503, 'STORE_LOGIN_FAILED', `SQL login was refused for store "${store}"`, {
        ...extra,
        hint: 'The username, password or database name in Yonolight is wrong. Fix it there, then press “Refresh from Yonolight”.',
      });
    }
    return new ApiError(503, 'STORE_UNREACHABLE', `Could not reach the database of store "${store}"`, {
      ...extra,
      hint: 'Check that the store server is on, its internet is working, and the VPN is connected.',
    });
  }
  if (err?.code === 'QUERY_TIMEOUT' || (err?.code === 'ETIMEOUT' && err.name !== 'ConnectionError')) {
    return new ApiError(504, 'QUERY_TIMEOUT', `The query took too long and was stopped`, {
      detail: err.message,
      hint: 'Ask for a shorter date range, add an index, or raise the time limit of this API.',
      cause: err,
    });
  }
  if (err?.name === 'TimeoutError') {
    return new ApiError(503, 'SERVER_BUSY', `No free database connection for store "${store}"`, {
      detail: err.message,
      hint: 'The store is answering slowly. Look at its response time on the Stores page.',
      retryAfterSec: 5,
      cause: err,
    });
  }
  if (isLinkFailure(err)) {
    return new ApiError(503, 'STORE_CONNECTION_LOST', `Connection to store "${store}" dropped during the query`, {
      detail: err.message,
      hint: 'Send the request again. If it keeps happening, check the store’s internet or VPN.',
      cause: err,
    });
  }
  if (typeof err?.number === 'number') {
    const earlier = (err.precedingErrors || []).map((e) => e.message);
    return new ApiError(
      err.number === 1205 || err.number === 1222 ? 503 : 500,
      err.number === 1205 ? 'SQL_DEADLOCK' : 'SQL_ERROR',
      `SQL error in "${api}": ${err.message}`,
      {
        detail: [...earlier, err.message].join(' | '),
        hint: SQL_HINTS[err.number] || null,
        sql: {
          number: err.number,
          line: err.lineNumber ?? null,
          state: err.state ?? null,
          procedure: err.procName || null,
        },
        cause: err,
      }
    );
  }
  return new ApiError(500, 'INTERNAL_ERROR', `Failed to run API: ${api}`, {
    detail: err?.message || String(err),
    cause: err,
  });
}

/** JSON body for any error. `error` and `message` keep their v1 meaning. */
function errorBody(err, { requestId, api, store, durationMs } = {}) {
  const body = {
    success: false,
    error: STATUS_TEXT[err.status] || 'Error',
    code: err.code,
    message: err.message,
  };
  if (err.detail && err.detail !== err.message) body.detail = err.detail;
  if (err.hint) body.hint = err.hint;
  if (err.sql) body.sql = err.sql;
  if (err.retryAfterSec) body.retryAfterSec = err.retryAfterSec;
  if (api) body.api = api;
  if (store) body.store = store;
  if (durationMs != null) body.durationMs = durationMs;
  if (requestId) body.requestId = requestId;
  return body;
}

module.exports = { ApiError, toApiError, errorBody, isAuthFailure, isLinkFailure };
