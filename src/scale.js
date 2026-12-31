const os = require('os');

function num(name, fallback, { allowZero = false } = {}) {
  const raw = process.env[name];
  if (raw == null || String(raw).trim() === '') return fallback;
  const v = Number(raw);
  if (Number.isFinite(v) && (allowZero ? v >= 0 : v > 0)) return v;
  return fallback;
}

/**
 * Central scale / capacity settings.
 * Override via .env without code changes.
 */
const scale = {
  /**
   * Node cluster workers.
   * Default 1 — Node async I/O already handles many concurrent SQL requests.
   * Set CLUSTER_WORKERS=2..8 for multi-core (optional). APIs, metrics, store
   * health and login lockouts stay in sync between workers (see bus.js).
   */
  workers: Math.max(1, Math.min(num('CLUSTER_WORKERS', 1), 8)),

  /** Per-store MSSQL pool size */
  dbPoolMax: num('DB_POOL_MAX', 20),
  dbPoolMin: num('DB_POOL_MIN', 0, { allowZero: true }),
  dbPoolIdleMs: num('DB_POOL_IDLE_MS', 30000),
  dbConnectTimeoutMs: num('DB_CONNECTION_TIMEOUT_MS', 30000),
  dbRequestTimeoutMs: num('DB_REQUEST_TIMEOUT_MS', 60000),

  /** Cap concurrent SQL queries per process; extras wait in a queue */
  maxConcurrentQueries: num('MAX_CONCURRENT_QUERIES', 80),
  /** One slow store may never use more than this many slots */
  maxQueriesPerStore: num('MAX_QUERIES_PER_STORE', num('DB_POOL_MAX', 20)),
  /** Longest a request waits for a free slot before a clear SERVER_BUSY error */
  queueTimeoutMs: num('QUEUE_TIMEOUT_MS', 60000),

  /** After a failed connect, answer instantly for this long instead of hanging */
  storeRetryMinMs: num('STORE_RETRY_MIN_MS', 5000),
  storeRetryMaxMs: num('STORE_RETRY_MAX_MS', 60000),

  /** Memory for APIs that have caching switched on */
  cacheMaxBytes: num('CACHE_MAX_MB', 64) * 1024 * 1024,

  /** Request history */
  logRetentionDays: num('LOG_RETENTION_DAYS', 14),
  logMemory: num('LOG_MEMORY', 5000),

  /** HTTP server */
  keepAliveTimeoutMs: num('HTTP_KEEPALIVE_MS', 65000),
  headersTimeoutMs: num('HTTP_HEADERS_TIMEOUT_MS', 66000),
  requestTimeoutMs: num('HTTP_REQUEST_TIMEOUT_MS', 120000),
  listenBacklog: num('HTTP_BACKLOG', 511),

  cpus: (os.cpus() || []).length || 1,
};

module.exports = { scale };
