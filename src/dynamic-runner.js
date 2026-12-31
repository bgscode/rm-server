const crypto = require('crypto');
const zlib = require('zlib');
const { promisify } = require('util');
const { resolveConnection, runOnStore } = require('./db');
const { ApiError, toApiError, errorBody } = require('./errors');
const { ResponseCache } = require('./cache');
const { resolveParams } = require('./params');
const { isReadOnly } = require('./sql-text');
const { scale } = require('./scale');
const { METHODS, DEFAULT_METHODS } = require('./api-registry');
const metrics = require('./metrics');
const { clientIp } = require('./middleware/admin-auth');

const gzip = promisify(zlib.gzip);
const GZIP_MIN_BYTES = 2048;

const cache = new ResponseCache(scale.cacheMaxBytes);
/** Identical reads that arrive together share one trip to SQL Server. */
const flights = new Map();
const readOnlyMemo = new WeakMap();

function readOnly(apiDef) {
  let known = readOnlyMemo.get(apiDef);
  if (known === undefined) readOnlyMemo.set(apiDef, (known = isReadOnly(apiDef.sql)));
  return known;
}

/** Resolve parameters and run the API. Shared by live requests and the Test panel. */
async function execute(apiDef, resolved, { signal, trace, connection }) {
  const result = await runOnStore({
    storeKey: resolved.store,
    fiscalYear: resolved.fiscalYear,
    connection,
    sqlText: apiDef.sql,
    bind: resolved.bind,
    timeoutMs: apiDef.timeoutMs || scale.dbRequestTimeoutMs,
    readOnly: readOnly(apiDef),
    signal,
    trace,
  });
  return result.recordset || [];
}

async function buildPayload(apiDef, resolved, options) {
  const data = await execute(apiDef, resolved, options);
  const body = Buffer.from(
    JSON.stringify(
      data.length
        ? { message: 'Data fetch successful', data }
        : { message: 'Data not found', data: [] }
    )
  );
  return { body, rows: data.length, trace: options.trace };
}

function shareFlight(key, start) {
  let flight = flights.get(key);
  if (!flight) {
    const controller = new AbortController();
    flight = { waiters: 0, controller };
    flight.promise = start(controller.signal).finally(() => {
      if (flights.get(key) === flight) flights.delete(key);
    });
    flight.promise.catch(() => {});
    flights.set(key, flight);
  }
  flight.waiters += 1;
  return flight;
}

/** Wait for the result, or stop waiting when the caller hangs up. */
function waitFor(flight, key, res) {
  return new Promise((resolve, reject) => {
    let left = false;
    const leave = () => {
      if (left) return;
      left = true;
      res.off('close', onClose);
      flight.waiters -= 1;
    };
    const onClose = () => {
      leave();
      if (flight.waiters === 0) {
        if (flights.get(key) === flight) flights.delete(key);
        flight.controller.abort(new Error('Caller disconnected'));
      }
      reject(new ApiError(499, 'CLIENT_CLOSED', 'The caller disconnected before the answer was ready'));
    };
    if (res.destroyed) {
      onClose();
      return;
    }
    res.on('close', onClose);
    flight.promise.then(
      (value) => {
        leave();
        resolve(value);
      },
      (err) => {
        leave();
        reject(err);
      }
    );
  });
}

async function sendBuffer(req, res, status, payload) {
  res.status(status);
  res.setHeader('Content-Type', 'application/json; charset=utf-8');
  res.setHeader('Vary', 'Accept-Encoding');
  let { body } = payload;
  if (body.length >= GZIP_MIN_BYTES && /\bgzip\b/.test(req.headers['accept-encoding'] || '')) {
    payload.gz = payload.gz || (await gzip(body, { level: 1 }));
    body = payload.gz;
    res.setHeader('Content-Encoding', 'gzip');
  }
  res.setHeader('Content-Length', body.length);
  res.end(req.method === 'HEAD' ? undefined : body);
}

function clip(values) {
  const out = {};
  for (const [k, v] of Object.entries(values || {})) out[k] = String(v).slice(0, 200);
  return out;
}

/** Attach a request id and start time to every request. */
function requestContext(req, res, next) {
  req.rm = { id: crypto.randomUUID().slice(0, 13).replace('-', ''), startedAt: Date.now(), ip: clientIp(req) };
  res.setHeader('X-Request-Id', req.rm.id);
  next();
}

function logRequest(req, fields) {
  metrics.record({
    id: req.rm.id,
    t: req.rm.startedAt,
    ms: Date.now() - req.rm.startedAt,
    method: req.method,
    path: req.path.slice(0, 200),
    ip: req.rm.ip,
    ...fields,
  });
}

function sendError(req, res, err, { api, store, values, trace } = {}) {
  const durationMs = Date.now() - req.rm.startedAt;
  logRequest(req, {
    api,
    store,
    params: clip(values),
    status: err.status,
    code: err.code,
    message: err.message,
    detail: err.detail || undefined,
    hint: err.hint || undefined,
    sql: err.sql || undefined,
    ...trace,
  });
  if (err.status >= 500) {
    console.error(`[${req.rm.id}] ${api || req.path} ${err.code}: ${err.detail || err.message}`);
    if (err.code === 'INTERNAL_ERROR' && err.cause) console.error(err.cause);
  }
  if (res.headersSent || res.destroyed) return;
  if (err.retryAfterSec) res.setHeader('Retry-After', String(err.retryAfterSec));
  res.status(err.status).json(errorBody(err, { requestId: req.rm.id, api, store, durationMs }));
}

async function runDynamicApi(apiDef, req, res) {
  const context = { api: apiDef.name, trace: {} };
  try {
    const resolved = resolveParams(apiDef, req);
    Object.assign(context, { store: resolved.store, values: resolved.values });

    const connection = await resolveConnection(resolved.store, resolved.fiscalYear);
    context.store = connection.store?.code || connection.store?.name || connection.name || resolved.store;
    if (resolved.fiscalYear) context.trace.fy = resolved.fiscalYear;

    const shareable = readOnly(apiDef);
    const ttlMs = shareable ? (Number(apiDef.cacheSeconds) || 0) * 1000 : 0;
    const key = shareable
      ? JSON.stringify([apiDef.id, apiDef.updatedAt, connection.id, resolved.values])
      : req.rm.id;

    let payload = ttlMs ? cache.get(key) : null;
    const hit = Boolean(payload);
    if (!payload) {
      const flight = shareFlight(key, async (signal) => {
        const trace = {};
        try {
          const built = await buildPayload(apiDef, resolved, { signal, trace, connection });
          if (ttlMs) cache.set(key, built, ttlMs, built.body.length * 1.3 + 500);
          return built;
        } catch (err) {
          const wrapped = toApiError(err, { store: context.store, api: apiDef.name });
          wrapped.trace = trace;
          throw wrapped;
        }
      });
      payload = await waitFor(flight, key, res);
      Object.assign(context.trace, payload.trace);
    }

    const status = payload.rows ? 200 : 404;
    res.setHeader('X-Response-Time', `${Date.now() - req.rm.startedAt}ms`);
    if (ttlMs) res.setHeader('X-Cache', hit ? 'HIT' : 'MISS');
    await sendBuffer(req, res, status, payload);
    logRequest(req, {
      api: apiDef.name,
      store: context.store,
      params: clip(resolved.values),
      status,
      code: payload.rows ? undefined : 'NO_DATA',
      rows: payload.rows,
      bytes: payload.body.length,
      cache: hit || undefined,
      ...context.trace,
    });
  } catch (thrown) {
    const err = toApiError(thrown, { store: context.store, api: apiDef.name });
    if (thrown.partial) {
      Object.assign(context, { store: thrown.partial.store, values: thrown.partial.values });
    }
    sendError(req, res, err, { ...context, trace: { ...context.trace, ...thrown.trace } });
  }
}

/** Run unsaved SQL from the admin screen. Never cached, never counted in statistics. */
async function testApi(apiDef, input, signal) {
  const startedAt = Date.now();
  const trace = {};
  let store = null;
  try {
    const resolved = resolveParams(apiDef, { query: input || {} });
    store = resolved.store;
    const connection = await resolveConnection(resolved.store, resolved.fiscalYear);
    const data = await execute(apiDef, resolved, { signal, trace, connection });
    return { ok: true, ms: Date.now() - startedAt, trace, values: resolved.values, rows: data.length, data };
  } catch (thrown) {
    const err = toApiError(thrown, { store, api: apiDef.name || 'test' });
    return {
      ok: false,
      ms: Date.now() - startedAt,
      trace,
      status: err.status,
      error: errorBody(err, { api: apiDef.name, store }),
    };
  }
}

function createDynamicMiddleware(registry) {
  return function dynamicMiddleware(req, res, next) {
    if (!METHODS.includes(req.method)) return next();

    const pathname = (req.path || '').replace(/^\/+|\/+$/g, '');
    const apiName = pathname.replace(/^api\/+/, '');
    if (!apiName || pathname === 'health' || pathname.startsWith('admin')) return next();

    const apiDef = registry.findByName(apiName);
    if (!apiDef) return next();
    const limited = apiDef.methods?.length > 0;
    if (!limited && !DEFAULT_METHODS.includes(req.method)) return next();
    if (apiDef.enabled === false) {
      return sendError(
        req,
        res,
        new ApiError(404, 'API_DISABLED', `API "${apiDef.name}" is switched off`, {
          hint: 'Switch it on in RM Server → APIs.',
        }),
        { api: apiDef.name }
      );
    }
    if (limited && !apiDef.methods.includes(req.method)) {
      const allowed = apiDef.methods.join(', ');
      res.setHeader('Allow', allowed);
      return sendError(
        req,
        res,
        new ApiError(405, 'METHOD_NOT_ALLOWED', `API "${apiDef.name}" does not accept ${req.method} requests`, {
          hint: `Send it as ${allowed.replace(/, /g, ' or ')}.`,
        }),
        { api: apiDef.name }
      );
    }
    return runDynamicApi(apiDef, req, res);
  };
}

module.exports = {
  createDynamicMiddleware,
  requestContext,
  sendError,
  testApi,
  cache,
};
