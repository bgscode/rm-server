const express = require('express');
const os = require('os');
const path = require('path');
const { registry, METHODS } = require('../api-registry');
const { getConnections, refreshConnections, toPublicConnection, catalogInfo } = require('../connections');
const db = require('../db');
const { testApi, cache } = require('../dynamic-runner');
const { ApiError, toApiError, errorBody } = require('../errors');
const metrics = require('../metrics');
const { TYPES, TOKENS } = require('../params');
const { isReadOnly, usedParams } = require('../sql-text');
const { scale } = require('../scale');
const { version } = require('../../package.json');
const {
  requireAdmin,
  loginHandler,
  logoutHandler,
  sessionHandler,
  lockStatusHandler,
} = require('../middleware/admin-auth');

const router = express.Router();
const uiDir = path.join(__dirname, '..', 'ui');
const TEST_ROW_LIMIT = 200;

router.use((_req, res, next) => {
  res.setHeader('Cache-Control', 'no-cache');
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('X-Frame-Options', 'DENY');
  next();
});

router.post('/login', loginHandler);
router.post('/logout', logoutHandler);
router.get('/session', sessionHandler);
router.get('/lock', lockStatusHandler);

router.use(express.static(uiDir));

router.get('/', (_req, res) => {
  res.sendFile(path.join(uiDir, 'admin.html'));
});

router.use(requireAdmin);

const STATUS_BY_CODE = { NOT_FOUND: 404, CONFLICT: 409, VALIDATION: 400 };

/** Wrap a handler so every thrown error becomes a readable JSON answer. */
const route = (fn) => async (req, res) => {
  try {
    await fn(req, res);
  } catch (err) {
    const status = STATUS_BY_CODE[err.code];
    const known = status ? new ApiError(status, err.code, err.message) : toApiError(err, { api: 'admin' });
    if (known.code === 'INTERNAL_ERROR') console.error('admin error:', err);
    res.status(known.status).json(errorBody(known, { requestId: req.rm.id }));
  }
};

const withEndpoints = (api) => ({
  ...api,
  endpoints: [`/${api.name}/`, `/api/${api.name}/`],
  readOnly: isReadOnly(api.sql),
});

/* APIs */
router.get('/apis', route((_req, res) => {
  res.json({ message: 'OK', data: registry.list().map(withEndpoints), types: TYPES, methods: METHODS, folders: registry.folders(), tokens: Object.keys(TOKENS) });
}));

router.get('/apis/:id', route((req, res) => {
  const api = registry.getById(req.params.id);
  if (!api) throw Object.assign(new Error('API not found'), { code: 'NOT_FOUND' });
  res.json({ message: 'OK', data: withEndpoints(api) });
}));

router.post('/apis', route((req, res) => {
  res.status(201).json({ message: 'API created', data: withEndpoints(registry.create(req.body || {})) });
}));

router.put('/apis/:id', route((req, res) => {
  res.json({ message: 'API updated', data: withEndpoints(registry.update(req.params.id, req.body || {})) });
}));

router.delete('/apis/:id', route((req, res) => {
  registry.remove(req.params.id);
  res.json({ message: 'API deleted' });
}));

router.post('/folders', route((req, res) => {
  res.status(201).json({ message: 'Folder created', folder: registry.createFolder(req.body?.name) });
}));

router.post('/folders/delete', route((req, res) => {
  registry.removeFolder(req.body?.name);
  res.json({ message: 'Folder deleted' });
}));

router.post('/folders/rename', route((req, res) => {
  res.json({ message: 'Folder renamed', moved: registry.renameFolder(req.body?.from, req.body?.to) });
}));

/** Instant feedback while typing SQL. */
router.post('/check', route((req, res) => {
  res.json({ readOnly: isReadOnly(req.body?.sql), used: usedParams(req.body?.sql) });
}));

/** Run SQL from the editor without saving it. */
router.post('/run', route(async (req, res) => {
  const { sql, params, values, name, timeoutMs, confirmWrite } = req.body || {};
  if (!String(sql || '').trim()) throw new ApiError(400, 'VALIDATION', 'Write some SQL first');
  if (!isReadOnly(sql) && !confirmWrite) {
    throw new ApiError(409, 'CONFIRM_WRITE', 'This SQL can change data in the store’s database');
  }
  const controller = new AbortController();
  res.on('close', () => {
    if (!res.writableFinished) controller.abort(new Error('Test cancelled'));
  });
  const result = await testApi(
    { name: name || 'test', sql: String(sql), params: params || [], timeoutMs: Number(timeoutMs) || undefined },
    values,
    controller.signal
  );
  if (result.data) {
    result.bytes = Buffer.byteLength(JSON.stringify(result.data));
    result.data = result.data.slice(0, TEST_ROW_LIMIT);
  }
  if (!res.destroyed) res.json(result);
}));

router.get('/export', route((_req, res) => {
  res.setHeader('Content-Disposition', `attachment; filename="rm-server-apis-${metrics.localDay()}.json"`);
  res.json({ app: 'rm-server', version, exportedAt: new Date().toISOString(), apis: registry.list() });
}));

router.post('/import', route((req, res) => {
  const list = Array.isArray(req.body) ? req.body : req.body?.apis;
  res.json({ message: 'Imported', ...registry.importAll(list) });
}));

router.get('/history', route((req, res) => {
  const rows = registry.history().filter((h) => !req.query.api || h.api.id === req.query.api);
  res.json({ data: rows });
}));

router.post('/history/:id/restore', route((req, res) => {
  res.json({ message: 'Restored', data: withEndpoints(registry.restore(req.params.id)) });
}));

/* Monitoring */
const labelOf = (c) => c.store?.code || c.store?.name || c.name;

async function downList() {
  const down = db.downStores();
  if (!down.length) return [];
  const byId = new Map((await getConnections().catch(() => [])).map((c) => [c.id, c]));
  return down.map((d) => {
    const c = byId.get(d.id);
    return {
      id: d.id,
      store: c ? labelOf(c) : d.id,
      name: c?.store?.name || c?.name || d.id,
      fails: d.fails,
      since: d.since,
      auth: d.error?.auth || false,
      error: d.error?.message,
    };
  });
}

router.get('/overview', route(async (req, res) => {
  const hours = [1, 6, 24].includes(Number(req.query.hours)) ? Number(req.query.hours) : 1;
  const [live, storesDown] = await Promise.all([metrics.search({ limit: 120 }), downList()]);
  res.json({
    ...metrics.overview(hours),
    live,
    storesDown,
    queries: db.queryStats(),
    pools: db.poolStats(),
  });
}));

/** Polled by the tray app to show desktop notifications. */
router.get('/alerts', route(async (_req, res) => {
  const stores = (await downList())
    .filter((s) => s.fails >= 2)
    .map((s) => ({
      key: `store:${s.id}:${s.since}`,
      title: `Store ${s.store} is not connecting`,
      body: s.auth ? 'SQL login was refused. Check the password in Yonolight.' : 'Check its internet and VPN.',
    }));
  res.json({ data: stores });
}));

router.get('/logs', route(async (req, res) => {
  const { outcome, api, store, q, day, limit } = req.query;
  if (day && !/^\d{4}-\d\d-\d\d$/.test(day)) throw new ApiError(400, 'VALIDATION', 'day must be YYYY-MM-DD');
  const [data, days] = await Promise.all([
    metrics.search({ outcome, api, store, q, day, limit }),
    metrics.days(),
  ]);
  res.json({ data, days });
}));

router.get('/logs/:id', route(async (req, res) => {
  const day = /^\d{4}-\d\d-\d\d$/.test(req.query.day || '') ? req.query.day : metrics.localDay();
  const data = await metrics.find(req.params.id, day);
  if (!data) throw Object.assign(new Error('This request is no longer in the log'), { code: 'NOT_FOUND' });
  res.json({ data });
}));

/* Stores */
router.get('/stores', route(async (_req, res) => {
  const list = await getConnections();
  const stats = new Map(metrics.stores().map((s) => [s.name, s]));
  res.json({
    catalog: catalogInfo(),
    data: list.map((c) => ({
      ...toPublicConnection(c),
      label: labelOf(c),
      health: db.storeHealth(c.id),
      stats: stats.get(labelOf(c)) || null,
    })),
  });
}));

router.post('/stores/refresh', route(async (_req, res) => {
  try {
    const { list, changed } = await refreshConnections({ reason: 'manual' });
    res.json({ count: list.length, changed });
  } catch (err) {
    err.code = 'CATALOG_UNAVAILABLE';
    throw err;
  }
}));

router.post('/stores/:id/test', route(async (req, res) => {
  const connection = (await getConnections()).find((c) => c.id === req.params.id);
  if (!connection) throw Object.assign(new Error('Store not found'), { code: 'NOT_FOUND' });
  try {
    res.json({ ok: true, ...(await db.testStore(connection)), health: db.storeHealth(connection.id) });
  } catch (err) {
    const known = toApiError(err, { store: labelOf(connection) });
    res.json({ ok: false, error: errorBody(known), health: db.storeHealth(connection.id) });
  }
}));

/* System */
router.post('/cache/clear', route((_req, res) => {
  cache.clear();
  res.json({ message: 'Cache cleared' });
}));

router.get('/system', route(async (_req, res) => {
  const memory = process.memoryUsage();
  res.json({
    version,
    node: process.version,
    platform: `${os.type()} ${os.release()}`,
    host: os.hostname(),
    addresses: Object.values(os.networkInterfaces())
      .flat()
      .filter((n) => n && n.family === 'IPv4' && !n.internal)
      .map((n) => n.address),
    port: Number(process.env.PORT || 5000),
    uptimeSec: Math.round(process.uptime()),
    memory: { rss: memory.rss, heapUsed: memory.heapUsed, total: os.totalmem(), free: os.freemem() },
    queries: db.queryStats(),
    pools: db.poolStats(),
    cache: cache.stats(),
    catalog: catalogInfo(),
    paths: { apis: registry.filePath, logs: metrics.logDir() },
    limits: scale,
  });
}));

router.use((req, res) => {
  res.status(404).json({ success: false, error: 'Not Found', message: `Not found: ${req.path}` });
});

module.exports = router;
