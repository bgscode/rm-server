const sql = require('mssql');
const {
  findConnection,
  connectionToDbConfig,
  getHostCandidates,
  refreshConnections,
  connectionFingerprint,
} = require('./connections');
const { scale } = require('./scale');
const bus = require('./bus');
const { Semaphore } = require('./semaphore');
const { isAuthFailure, isLinkFailure } = require('./errors');

const pools = new Map();
/** Remember which host won last for a connection id. */
const preferredHost = new Map();
/** In-flight parallel connect races per connection id. */
const connecting = new Map();

function poolOptions() {
  return {
    max: scale.dbPoolMax,
    min: scale.dbPoolMin,
    idleTimeoutMillis: scale.dbPoolIdleMs,
  };
}

function createPool(key, config, { register = true } = {}) {
  const merged = {
    ...config,
    pool: { ...poolOptions(), ...(config.pool || {}) },
    connectionTimeout: config.connectionTimeout || scale.dbConnectTimeoutMs,
  };

  const pool = new sql.ConnectionPool(merged);
  const promise = pool
    .connect()
    .then(() => {
      console.log(
        `Connected to MS SQL: ${merged.server}:${merged.port}/${merged.database} (pool max=${merged.pool.max})`
      );
      pool.on('error', (err) => {
        console.error(`SQL pool error [${key}]:`, err.message);
        forgetPool(key);
        pool.close().catch(() => {});
      });
      return pool;
    })
    .catch((err) => {
      forgetPool(key);
      throw err;
    });

  if (register) {
    pools.set(key, promise);
  }
  return { key, pool, promise, merged };
}

function forgetPool(key) {
  pools.delete(key);
  for (const [connectionId, host] of preferredHost.entries()) {
    if (poolKey(connectionId, host) === key) {
      preferredHost.delete(connectionId);
    }
  }
}

function poolKey(connectionId, host) {
  return `${connectionId}::${host}`;
}

async function closeQuietly(poolPromise) {
  if (!poolPromise) return;
  try {
    const pool = await poolPromise;
    await pool.close();
  } catch {
    // ignore
  }
}

/**
 * mssql refuses close() while connecting. Wait for connect/fail, then close.
 */
async function closePoolEntry(entry, reason) {
  if (!entry) return;
  if (entry.closePromise) return entry.closePromise;

  entry.closePromise = (async () => {
    forgetPool(entry.key);
    try {
      await entry.promise;
    } catch {
      // connect failed
    }
    try {
      await entry.pool.close();
      console.log(
        `Closed SQL ${entry.merged.server}:${entry.merged.port} (${reason})`
      );
    } catch {
      // already closed / never opened
    }
  })();

  return entry.closePromise;
}

/**
 * Race VPN + static in parallel; first success wins.
 * Losing pools are closed after connect so they cannot leak.
 */
function raceFirstPool(connection, candidates, storeKey) {
  return new Promise((resolve, reject) => {
    let settled = false;
    let pending = candidates.length;
    const errors = [];
    const attempts = [];

    if (!candidates.length) {
      reject(new Error(`Connection "${connection.name}" has no vpnIp/staticIp`));
      return;
    }

    for (const candidate of candidates) {
      const key = poolKey(connection.id, candidate.host);
      const config = connectionToDbConfig(connection, { host: candidate.host });

      console.log(
        `Racing SQL ${candidate.kind.toUpperCase()} ${config.server}:${config.port} for "${connection.name || storeKey}"...`
      );

      forgetPool(key);
      const entry = createPool(key, config, { register: false });
      entry.candidate = candidate;
      attempts.push(entry);

      entry.promise
        .then(async (pool) => {
          if (settled) {
            await closePoolEntry(entry, 'race-loser');
            return;
          }
          settled = true;
          pools.set(key, entry.promise);
          preferredHost.set(connection.id, candidate.host);

          for (const other of attempts) {
            if (other.key === key) continue;
            closePoolEntry(other, 'race-loser');
          }

          console.log(
            `Winner: ${candidate.kind.toUpperCase()} ${config.server} for "${connection.name || storeKey}"`
          );
          resolve({
            pool,
            connection,
            host: candidate.host,
            hostKind: candidate.kind,
          });
        })
        .catch((err) => {
          forgetPool(key);
          errors.push({
            kind: candidate.kind,
            host: candidate.host,
            message: err.message,
            code: err.code,
          });
          console.warn(
            `SQL ${candidate.kind.toUpperCase()} ${candidate.host} failed: ${err.message}`
          );
          pending -= 1;
          if (!settled && pending === 0) {
            const detail = errors
              .map((e) => `${e.kind}(${e.host}): ${e.message}`)
              .join(' | ');
            const fail = new Error(
              `Failed to connect SQL for store "${storeKey}" via VPN and static IP. ${detail}`
            );
            fail.code = 'SQL_CONNECT_FAILED';
            fail.errors = errors;
            reject(fail);
          }
        });
    }
  });
}

/**
 * Store health, shared between workers. While a store is down we answer
 * instantly with the last error instead of making every caller wait for a
 * connect timeout. The pause doubles on each failure up to storeRetryMaxMs.
 */
const health = new Map();

function setHealth(connection, patch, { share = true } = {}) {
  const row = { ...health.get(connection.id), ...patch };
  health.set(connection.id, row);
  if (share) bus.publish('health', { id: connection.id, row });
}
bus.subscribe('health', ({ id, row }) => health.set(id, row));

function markUp(connection, info) {
  const prev = health.get(connection.id);
  if (prev?.state === 'up' && prev.host === info.host) return;
  if (prev?.state === 'down') console.log(`Store back online: "${connection.name}"`);
  setHealth(connection, {
    state: 'up',
    host: info.host,
    hostKind: info.hostKind,
    since: Date.now(),
    fails: 0,
    pausedUntil: 0,
    error: null,
  });
}

function markDown(connection, err) {
  const prev = health.get(connection.id);
  const fails = (prev?.fails || 0) + 1;
  const pause = Math.min(scale.storeRetryMinMs * 2 ** (fails - 1), scale.storeRetryMaxMs);
  setHealth(connection, {
    state: 'down',
    since: prev?.state === 'down' ? prev.since : Date.now(),
    fails,
    pausedUntil: Date.now() + pause,
    fingerprint: connectionFingerprint(connection),
    error: { message: err.message, errors: err.errors || [], auth: isAuthFailure(err) },
  });
}

/** Throws straight away while a store is paused after a failed connect. */
function assertNotPaused(connection, storeKey) {
  const row = health.get(connection.id);
  if (!row || row.state !== 'down' || row.pausedUntil <= Date.now()) return;
  if (row.fingerprint !== connectionFingerprint(connection)) return;
  const err = new Error(`Store "${storeKey}" is down: ${row.error.message}`);
  err.code = 'SQL_CONNECT_FAILED';
  err.errors = row.error.errors;
  err.retryAfterSec = Math.max(1, Math.ceil((row.pausedUntil - Date.now()) / 1000));
  err.paused = true;
  throw err;
}

/** Retire a broken pool, unless another request has already replaced it. */
async function dropPool(connectionId, info) {
  const key = poolKey(connectionId, info.host);
  const current = pools.get(key);
  if (current && (await current.catch(() => null)) === info.pool && pools.get(key) === current) {
    forgetPool(key);
  }
  info.pool.close().catch(() => {});
}

async function connectStore(connection, storeKey) {
  const candidates = getHostCandidates(connection);
  if (!candidates.length) {
    throw new Error(`Connection "${connection.name}" has no vpnIp/staticIp`);
  }

  const preferred = preferredHost.get(connection.id);
  if (preferred) {
    const key = poolKey(connection.id, preferred);
    if (pools.has(key)) {
      try {
        const pool = await pools.get(key);
        if (!pool.connected) throw new Error('pool closed');
        return {
          pool,
          connection,
          host: preferred,
          hostKind: candidates.find((c) => c.host === preferred)?.kind,
        };
      } catch {
        pools.delete(key);
        preferredHost.delete(connection.id);
      }
    }
  }

  if (connecting.has(connection.id)) {
    return connecting.get(connection.id);
  }

  const race = raceFirstPool(connection, candidates, storeKey).finally(() => {
    connecting.delete(connection.id);
  });
  connecting.set(connection.id, race);
  return race;
}

/** Find the store's connection; a store missing from the cached list triggers one refresh. */
async function resolveConnection(storeKey, fiscalYear) {
  let connection = await findConnection(storeKey, { fiscalYear });
  if (!connection) {
    const refresh = await refreshConnections({ reason: 'missing store' });
    if (!refresh.skipped) connection = await findConnection(storeKey, { fiscalYear });
  }
  if (connection) return connection;

  const fyLabel =
    fiscalYear != null && String(fiscalYear).trim() !== '' ? String(fiscalYear).trim() : 'Live';
  const err = new Error(
    `No connection found for store "${storeKey}" (fiscal year "${fyLabel}")`
  );
  err.code = 'STORE_NOT_FOUND';
  throw err;
}

/**
 * Connection → MSSQL pool.
 * VPN + static raced in parallel; winner reused for later requests.
 * Catalog is cached; Yonolight is re-fetched only on timeout/auth failure.
 */
async function getPoolFor(connection, storeKey, { fiscalYear, force = false, retried = false } = {}) {
  if (!force) assertNotPaused(connection, storeKey);

  try {
    const info = await connectStore(connection, storeKey);
    markUp(connection, info);
    return info;
  } catch (err) {
    const auth = isAuthFailure(err);
    if (!retried) {
      const before = connectionFingerprint(connection);
      await refreshConnections({ reason: auth ? 'auth' : 'timeout' }).catch(() => {});
      const next = await findConnection(storeKey, { fiscalYear });
      const credsChanged = Boolean(next) && before !== connectionFingerprint(next);

      // Same credentials would only fail again (and can lock the SQL login).
      if (credsChanged) {
        console.log(`Retrying SQL for "${storeKey}": Yonolight has new connection details`);
        return getPoolFor(next, storeKey, { fiscalYear, force: true, retried: true });
      }
    }
    // Many callers can share one failed connect; count it once.
    if (!err.counted) {
      err.counted = true;
      markDown(connection, err);
    }
    throw err;
  }
}

const globalGate = new Semaphore(scale.maxConcurrentQueries);
const storeGates = new Map();

function gateFor(connectionId) {
  let gate = storeGates.get(connectionId);
  if (!gate) storeGates.set(connectionId, (gate = new Semaphore(scale.maxQueriesPerStore)));
  return gate;
}

/** Run one query with its own time limit; stops SQL Server's work when nobody is waiting. */
async function queryOnce(pool, text, bind, { timeoutMs, signal }) {
  signal?.throwIfAborted();
  const request = pool.request();
  bind(request);
  let timer;
  let onAbort;
  const stopped = new Promise((_, reject) => {
    timer = setTimeout(() => {
      const err = new Error(`Stopped after ${Math.round(timeoutMs / 100) / 10} seconds`);
      err.code = 'QUERY_TIMEOUT';
      reject(err);
      request.cancel();
    }, timeoutMs);
    onAbort = () => {
      reject(signal.reason);
      request.cancel();
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
  const query = request.query(text);
  query.catch(() => {});
  try {
    return await Promise.race([query, stopped]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', onAbort);
  }
}

/** A timeout may be a slow query or a dead VPN link. If a trivial query also hangs, reconnect. */
async function checkLink(connectionId, info) {
  try {
    await queryOnce(info.pool, 'SELECT 1 AS ok', () => {}, { timeoutMs: 5000 });
  } catch {
    console.warn(`Link to ${info.host} looks dead; it will reconnect on the next request`);
    await dropPool(connectionId, info);
  }
}

/**
 * Run SQL on a store. Connecting happens before taking a shared slot, so an
 * unreachable store cannot block queries to healthy stores.
 */
async function runOnStore({
  storeKey,
  fiscalYear,
  connection,
  sqlText,
  bind,
  timeoutMs,
  readOnly,
  signal,
  trace = {},
}) {
  const wait = { timeoutMs: scale.queueTimeoutMs, signal };
  const queuedAt = Date.now();

  return gateFor(connection.id).run(async () => {
    trace.queueMs = Date.now() - queuedAt;
    for (let attempt = 1; ; attempt += 1) {
      const connectAt = Date.now();
      // eslint-disable-next-line no-await-in-loop
      const info = await getPoolFor(connection, storeKey, { fiscalYear });
      trace.connectMs = (trace.connectMs || 0) + Date.now() - connectAt;
      trace.host = info.host;
      trace.hostKind = info.hostKind;

      try {
        const slotAt = Date.now();
        // eslint-disable-next-line no-await-in-loop
        return await globalGate.run(async () => {
          trace.queueMs += Date.now() - slotAt;
          const startedAt = Date.now();
          try {
            return await queryOnce(info.pool, sqlText, bind, { timeoutMs, signal });
          } finally {
            trace.sqlMs = Date.now() - startedAt;
          }
        }, wait);
      } catch (err) {
        if (err.code === 'QUERY_TIMEOUT') checkLink(connection.id, info);
        if (!isLinkFailure(err)) throw err;
        // VPN or internet blinked: rebuild the pool. Only reads are safe to repeat.
        await dropPool(connection.id, info);
        if (!readOnly || attempt >= 2) throw err;
        trace.retried = true;
        console.warn(`Connection to "${storeKey}" dropped (${err.message}); retrying once`);
      }
    }
  }, wait);
}

/** Connect now, ignoring any pause, and time a trivial query. Used by "Test". */
async function testStore(connection) {
  const startedAt = Date.now();
  const info = await getPoolFor(connection, connection.id, { force: true });
  const connectMs = Date.now() - startedAt;
  const result = await queryOnce(
    info.pool,
    'SELECT DB_NAME() AS db, @@SERVERNAME AS server, CONVERT(varchar(19), GETDATE(), 120) AS clock',
    () => {},
    { timeoutMs: 10000 }
  );
  return {
    ...result.recordset[0],
    host: info.host,
    hostKind: info.hostKind,
    connectMs,
    totalMs: Date.now() - startedAt,
  };
}

function poolStats() {
  return {
    openPools: pools.size,
    preferredHosts: preferredHost.size,
    connecting: connecting.size,
    poolMax: scale.dbPoolMax,
  };
}

function storeHealth(connectionId) {
  const row = health.get(connectionId);
  const gate = storeGates.get(connectionId)?.stats();
  return {
    state: row?.state || 'unknown',
    host: row?.host || null,
    hostKind: row?.hostKind || null,
    since: row?.since || null,
    fails: row?.fails || 0,
    retryAt: row?.pausedUntil || null,
    error: row?.error?.message || null,
    auth: row?.error?.auth || false,
    active: gate?.active || 0,
    waiting: gate?.waiting || 0,
  };
}

function downStores() {
  return [...health].filter(([, r]) => r.state === 'down').map(([id, r]) => ({ id, ...r }));
}

function queryStats() {
  let waiting = globalGate.stats().waiting;
  for (const gate of storeGates.values()) waiting += gate.stats().waiting;
  return { ...globalGate.stats(), waiting };
}

async function closeAllPools() {
  const entries = [...pools.values()];
  pools.clear();
  preferredHost.clear();
  connecting.clear();
  await Promise.all(entries.map(closeQuietly));
}

module.exports = {
  sql,
  resolveConnection,
  runOnStore,
  testStore,
  storeHealth,
  downStores,
  queryStats,
  closeAllPools,
  poolStats,
};
