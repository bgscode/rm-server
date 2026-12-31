const fs = require('fs');
const path = require('path');
const net = require('net');
const { scale } = require('./scale');

const YONOLIGHT_API_URL =
  process.env.YONOLIGHT_API_URL || 'https://link.yonolight.com/api/connections';
const YONOLIGHT_API_KEY = process.env.YONOLIGHT_API_KEY || '';
const REFRESH_COOLDOWN_MS = Number(
  process.env.CONNECTIONS_REFRESH_COOLDOWN_MS || 5 * 60 * 1000
);

let cache = {
  fetchedAt: 0,
  diskMtime: 0,
  data: [],
};
let fetchInFlight = null;
let lastRemoteFetchAt = 0;
let lastNoChangeRefreshAt = 0;
let lastDiskCheckAt = 0;

/** Upper bound at the driver. The real per-API limit is enforced in db.js. */
const MAX_QUERY_MS = 10 * 60 * 1000;
const FETCH_TIMEOUT_MS = 15000;
const DISK_CHECK_MS = 2000;
const DEFAULT_FISCAL_YEAR = 'live';

function normalize(value) {
  return (value || '').toString().trim().toLowerCase();
}

function fiscalYearKey(value) {
  if (value == null) return '';
  return String(value).trim().toLowerCase();
}

function connectionFiscalYear(connection) {
  return fiscalYearKey(connection?.fiscalYear?.name);
}

function matchesFiscalYear(connection, fyKey) {
  const wanted = fiscalYearKey(fyKey);
  if (!wanted) return true;
  return (
    connectionFiscalYear(connection) === wanted ||
    fiscalYearKey(connection?.fiscalYearId) === wanted ||
    fiscalYearKey(connection?.fiscalYear?.id) === wanted
  );
}

function matchesStore(connection, key) {
  return (
    normalize(connection.storeId) === key ||
    normalize(connection.store?.id) === key ||
    normalize(connection.store?.code) === key ||
    normalize(connection.store?.name) === key
  );
}

function cacheFilePath() {
  if (process.env.CONNECTIONS_CACHE_PATH) return process.env.CONNECTIONS_CACHE_PATH;
  if (process.env.APIS_DATA_PATH) {
    return path.join(path.dirname(process.env.APIS_DATA_PATH), 'connections.cache.json');
  }
  return path.join(__dirname, '..', 'data', 'connections.cache.json');
}

function connectionFingerprint(connection) {
  if (!connection) return '';
  return [
    connection.id,
    connection.username,
    connection.password,
    connection.vpnIp,
    connection.staticIp,
    connection.dbName,
    connection.trustCert ? '1' : '0',
  ].join('\u001f');
}

function fingerprintMap(list) {
  const map = new Map();
  for (const item of list || []) {
    if (item && item.id) map.set(item.id, connectionFingerprint(item));
  }
  return map;
}

function fingerprintsChanged(before, after) {
  if (before.size !== after.size) return true;
  for (const [id, fp] of after) {
    if (before.get(id) !== fp) return true;
  }
  return false;
}

function readDiskCache() {
  try {
    const file = cacheFilePath();
    const st = fs.statSync(file);
    const parsed = JSON.parse(fs.readFileSync(file, 'utf8'));
    const list = Array.isArray(parsed) ? parsed : parsed.data;
    if (!Array.isArray(list) || !list.length) return null;
    return {
      fetchedAt: Number(parsed.fetchedAt) || st.mtimeMs,
      diskMtime: st.mtimeMs,
      data: list,
    };
  } catch {
    return null;
  }
}

function writeDiskCache(list, fetchedAt) {
  try {
    const file = cacheFilePath();
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(
      file,
      JSON.stringify({ fetchedAt, data: list }),
      { encoding: 'utf8', mode: 0o600 }
    );
    try {
      cache.diskMtime = fs.statSync(file).mtimeMs;
    } catch {
      cache.diskMtime = Date.now();
    }
  } catch (err) {
    console.warn(`Could not write connections cache: ${err.message}`);
  }
}

function maybeReloadDisk() {
  const now = Date.now();
  if (now - lastDiskCheckAt < DISK_CHECK_MS) return;
  lastDiskCheckAt = now;
  try {
    const file = cacheFilePath();
    const st = fs.statSync(file);
    if (st.mtimeMs <= cache.diskMtime) return;
    const disk = readDiskCache();
    if (!disk) return;
    cache = disk;
    console.log(`Loaded ${disk.data.length} connections from disk cache`);
  } catch {
    // no disk cache yet
  }
}

function applyList(list, source) {
  cache = {
    fetchedAt: Date.now(),
    diskMtime: cache.diskMtime || 0,
    data: list,
  };
  if (source === 'yonolight') {
    lastRemoteFetchAt = cache.fetchedAt;
    writeDiskCache(list, cache.fetchedAt);
  }
  return list;
}

async function fetchConnections() {
  if (!YONOLIGHT_API_KEY) {
    throw new Error('YONOLIGHT_API_KEY is not set in .env');
  }

  const response = await fetch(YONOLIGHT_API_URL, {
    headers: {
      Accept: 'application/json',
      'X-API-Key': YONOLIGHT_API_KEY,
    },
    signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
  });

  if (!response.ok) {
    const body = await response.text().catch(() => '');
    throw new Error(
      `Failed to fetch connections (${response.status}): ${body.slice(0, 200)}`
    );
  }

  const json = await response.json();
  const list = Array.isArray(json) ? json : json.data || [];
  if (!list.length && cache.data.length) {
    throw new Error('Yonolight returned an empty list');
  }
  applyList(list, 'yonolight');
  console.log(`Loaded ${list.length} connections from yonolight`);
  return list;
}

async function fetchConnectionsSafe() {
  try {
    return await fetchConnections();
  } catch (err) {
    if (cache.data.length) {
      console.warn(
        `yonolight fetch failed, keeping ${cache.data.length} cached connections: ${err.message}`
      );
      return cache.data;
    }
    const disk = readDiskCache();
    if (disk) {
      cache = disk;
      console.warn(
        `yonolight fetch failed, using disk cache (${disk.data.length}): ${err.message}`
      );
      return disk.data;
    }
    err.code = 'CATALOG_UNAVAILABLE';
    throw err;
  }
}

function queuedFetch() {
  if (fetchInFlight) return fetchInFlight;
  fetchInFlight = fetchConnectionsSafe().finally(() => {
    fetchInFlight = null;
  });
  return fetchInFlight;
}

/**
 * Use memory, then disk. Hit Yonolight only when cache is empty or force=true.
 */
async function getConnections({ force = false } = {}) {
  maybeReloadDisk();
  if (!force && cache.data.length) return cache.data;

  if (!force) {
    const disk = readDiskCache();
    if (disk) {
      cache = disk;
      console.log(`Loaded ${disk.data.length} connections from disk cache`);
      return disk.data;
    }
  }

  return queuedFetch();
}

/**
 * Remote refresh: password/host changes or SQL timeouts.
 * Auth failures bypass the timeout cooldown. In-flight fetches are shared.
 */
async function refreshConnections({ reason = 'manual' } = {}) {
  maybeReloadDisk();
  const now = Date.now();
  const isAuth = reason === 'auth';

  if (reason === 'manual') {
    const before = fingerprintMap(cache.data);
    const list = await fetchConnections();
    return { list, skipped: false, changed: fingerprintsChanged(before, fingerprintMap(list)) };
  }

  if (isAuth && lastRemoteFetchAt && now - lastRemoteFetchAt < 10 * 1000 && cache.data.length) {
    return { list: cache.data, skipped: true, changed: false };
  }

  if (
    !isAuth &&
    lastRemoteFetchAt &&
    now - lastRemoteFetchAt < 30 * 1000 &&
    cache.data.length
  ) {
    return { list: cache.data, skipped: true, changed: false };
  }

  if (
    !isAuth &&
    lastNoChangeRefreshAt &&
    now - lastNoChangeRefreshAt < REFRESH_COOLDOWN_MS &&
    cache.data.length
  ) {
    console.log(
      `Skip yonolight refresh (${reason}); cooldown ${Math.ceil(
        (REFRESH_COOLDOWN_MS - (now - lastNoChangeRefreshAt)) / 1000
      )}s`
    );
    return { list: cache.data, skipped: true, changed: false };
  }

  const before = fingerprintMap(cache.data);
  const list = await queuedFetch();
  const changed = fingerprintsChanged(before, fingerprintMap(list));
  if (!changed) lastNoChangeRefreshAt = Date.now();
  else lastNoChangeRefreshAt = 0;

  console.log(
    `Yonolight catalog refresh (${reason}): ${list.length} connections${
      changed ? ', credentials/hosts changed' : ', unchanged'
    }`
  );
  return { list, skipped: false, changed };
}

/**
 * Resolve a store/connection by storeId, store code/name, connection id, or connection name.
 * Default fiscal year is "Live" (case-insensitive). Pass fiscalYear to pick another year.
 */
async function findConnection(storeKey, { force = false, fiscalYear } = {}) {
  const key = normalize(storeKey);
  if (!key) return null;

  const fyKey = fiscalYearKey(fiscalYear) || DEFAULT_FISCAL_YEAR;
  const connections = await getConnections({ force });

  const byId = connections.find((c) => normalize(c.id) === key);
  if (byId) return byId;

  const storeMatches = connections.filter((c) => matchesStore(c, key));
  if (storeMatches.length) {
    return storeMatches.find((c) => matchesFiscalYear(c, fyKey)) || null;
  }

  const named = connections.filter(
    (c) => normalize(c.name) === key || normalize(c.dbName) === key
  );
  if (!named.length) return null;
  if (named.length === 1) return named[0];
  return named.find((c) => matchesFiscalYear(c, fyKey)) || null;
}

function parseHostPort(hostWithPort, defaultPort = Number(process.env.DB_PORT || 1433)) {
  let server = (hostWithPort || '').toString().trim();
  let port = defaultPort;
  if (!server) return null;

  if (server.includes(':') && !server.includes('://')) {
    const [host, portPart] = server.split(':');
    server = host;
    const parsed = Number(portPart);
    if (!Number.isNaN(parsed)) port = parsed;
  }

  return { server, port };
}

/**
 * Node TLS rejects SNI servername when host is an IP.
 * Use a dummy name and trust the on-prem SQL cert.
 */
function mssqlTlsOptions(server, trustCert) {
  const options = {
    encrypt: true,
    trustServerCertificate: Boolean(trustCert),
    enableArithAbort: true,
  };
  if (net.isIP(String(server))) {
    options.serverName = 'mssql';
    options.trustServerCertificate = true;
  }
  return options;
}

/**
 * Unique host candidates: prefer VPN first, then static (skip blanks / duplicates).
 */
function getHostCandidates(connection) {
  const vpn = (connection.vpnIp || '').toString().trim();
  const staticIp = (connection.staticIp || '').toString().trim();
  const ordered = [];
  const seen = new Set();

  for (const host of [vpn, staticIp]) {
    if (!host) continue;
    const key = host.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    ordered.push({
      host,
      kind: host === vpn ? 'vpn' : 'static',
    });
  }

  return ordered;
}

function connectionToDbConfig(connection, { hostKind = 'auto', host } = {}) {
  let hostWithPort = (host || '').toString().trim();

  if (!hostWithPort) {
    if (hostKind === 'static') {
      hostWithPort = (connection.staticIp || '').toString().trim();
    } else if (hostKind === 'vpn') {
      hostWithPort = (connection.vpnIp || '').toString().trim();
    } else {
      hostWithPort = (connection.vpnIp || connection.staticIp || '').toString().trim();
    }
  }

  if (!hostWithPort) {
    throw new Error(`Connection "${connection.name}" has no vpnIp/staticIp`);
  }

  const parsed = parseHostPort(hostWithPort);
  if (!parsed) {
    throw new Error(`Connection "${connection.name}" has invalid host`);
  }

  return {
    server: parsed.server,
    port: parsed.port,
    database: connection.dbName,
    user: connection.username,
    password: connection.password,
    options: mssqlTlsOptions(parsed.server, connection.trustCert),
    pool: {
      max: scale.dbPoolMax,
      min: scale.dbPoolMin,
      idleTimeoutMillis: scale.dbPoolIdleMs,
    },
    connectionTimeout: scale.dbConnectTimeoutMs,
    requestTimeout: MAX_QUERY_MS,
  };
}

function toPublicConnection(connection) {
  return {
    id: connection.id,
    name: connection.name,
    dbName: connection.dbName,
    storeId: connection.storeId,
    store: connection.store
      ? {
          id: connection.store.id,
          name: connection.store.name,
          code: connection.store.code,
        }
      : null,
    group: connection.group
      ? { id: connection.group.id, name: connection.group.name }
      : null,
    fiscalYearId: connection.fiscalYearId || null,
    fiscalYear: connection.fiscalYear
      ? { id: connection.fiscalYear.id, name: connection.fiscalYear.name }
      : null,
    status: connection.status,
    vpnIp: connection.vpnIp,
    staticIp: connection.staticIp,
  };
}

function catalogInfo() {
  return { count: cache.data.length, fetchedAt: cache.fetchedAt || null };
}

module.exports = {
  catalogInfo,
  getConnections,
  findConnection,
  connectionToDbConfig,
  getHostCandidates,
  mssqlTlsOptions,
  toPublicConnection,
  MAX_QUERY_MS,
  fetchConnections,
  refreshConnections,
  connectionFingerprint,
};
