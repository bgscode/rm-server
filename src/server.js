const http = require('http');
const express = require('express');
const cors = require('cors');
const { requireApiKey } = require('./middleware/auth');
const { registry } = require('./api-registry');
const { createDynamicMiddleware, requestContext, sendError } = require('./dynamic-runner');
const { poolStats, queryStats, downStores } = require('./db');
const { ApiError } = require('./errors');
const adminRoutes = require('./routes/admin');
const metrics = require('./metrics');
const { scale } = require('./scale');
const { version } = require('../package.json');

const EXPOSED_HEADERS = ['X-Request-Id', 'X-Response-Time', 'X-Cache', 'Retry-After'];

function createApp() {
  const app = express();

  app.disable('x-powered-by');
  app.set('etag', false);

  registry.ensureLoaded();

  app.use(requestContext);
  app.use(cors({ exposedHeaders: EXPOSED_HEADERS }));

  app.get('/health', (_req, res) => {
    res.json({
      ok: true,
      version,
      uptimeSec: Math.round(process.uptime()),
      pid: process.pid,
      workersHint: scale.workers,
      apis: registry.list().filter((a) => a.enabled !== false).length,
      storesDown: downStores().length,
      idleSec: metrics.idleSec(),
      load: {
        queries: queryStats(),
        pools: poolStats(),
      },
    });
  });

  // Imports can carry many APIs; live requests stay small.
  app.use('/admin', express.json({ limit: '10mb' }), adminRoutes);

  app.use(requireApiKey, express.json({ limit: '1mb' }), createDynamicMiddleware(registry));

  app.use((req, res) => {
    sendError(
      req,
      res,
      new ApiError(404, 'API_NOT_FOUND', `Not found: ${req.method} ${req.path}`, {
        hint: 'Check the API name. All live names are on the APIs page of RM Server.',
      })
    );
  });

  // Never leak stack traces; keep worker alive under bad requests
  app.use((err, req, res, _next) => {
    if (err.type === 'entity.parse.failed') {
      return sendError(req, res, new ApiError(400, 'BODY_INVALID', 'The request body is not valid JSON', { detail: err.message }));
    }
    if (err.type === 'entity.too.large') {
      return sendError(req, res, new ApiError(413, 'BODY_TOO_LARGE', 'The request body is too large'));
    }
    if (err instanceof URIError) {
      return sendError(req, res, new ApiError(400, 'URL_INVALID', 'The URL is not encoded correctly'));
    }
    return sendError(
      req,
      res,
      new ApiError(500, 'INTERNAL_ERROR', 'Unexpected server error', { cause: err })
    );
  });

  return app;
}

async function startServer(port = Number(process.env.PORT || 5000)) {
  await metrics.start().catch((err) => console.error('Request history unavailable:', err.message));
  const app = createApp();

  return new Promise((resolve, reject) => {
    const server = http.createServer(app);

    server.keepAliveTimeout = scale.keepAliveTimeoutMs;
    server.headersTimeout = scale.headersTimeoutMs;
    server.requestTimeout = scale.requestTimeoutMs;

    server.listen(port, '0.0.0.0', scale.listenBacklog, () => {
      const apis = registry.list().filter((a) => a.enabled !== false);
      console.log(`RM Server ${version} running on http://localhost:${port} (pid ${process.pid})`);
      console.log(
        `Scale: workers=${scale.workers} poolMax=${scale.dbPoolMax} maxQueries=${scale.maxConcurrentQueries}`
      );
      console.log(`Admin UI: http://localhost:${port}/admin/`);
      console.log(`Dynamic APIs (${apis.length}): ${apis.map((a) => a.name).join(', ')}`);
      resolve(server);
    });

    server.on('error', reject);
  });
}

module.exports = { createApp, startServer };
