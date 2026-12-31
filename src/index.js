require('dotenv').config();
const path = require('path');
const fs = require('fs');
const cluster = require('cluster');
const { scale } = require('./scale');

// Persist dynamic APIs next to project in dev
if (!process.env.APIS_DATA_PATH) {
  process.env.APIS_DATA_PATH = path.join(__dirname, '..', 'data', 'apis.json');
}
if (!process.env.APIS_SEED_PATH) {
  const seed = path.join(__dirname, '..', 'data', 'apis.seed.json');
  if (fs.existsSync(seed)) process.env.APIS_SEED_PATH = seed;
}

const PORT = Number(process.env.PORT || 5000);
const watching =
  process.execArgv.some((a) => a.includes('watch')) ||
  process.argv.some((a) => a.includes('watch'));
const useCluster =
  scale.workers > 1 && !watching && process.env.CLUSTER !== '0';

function startWorker() {
  const { startServer } = require('./server');
  return startServer(PORT);
}

/** Finish running requests, then exit. */
const DRAIN_MS = 5000;

function bootPrimary() {
  const { relayBetweenWorkers } = require('./bus');
  relayBetweenWorkers();
  console.log(`Primary ${process.pid} starting ${scale.workers} workers on port ${PORT}`);
  for (let i = 0; i < scale.workers; i += 1) cluster.fork();

  let stopping = false;
  let quickDeaths = 0;
  let lastDeath = 0;
  cluster.on('exit', (worker, code, signal) => {
    if (stopping) {
      if (!Object.keys(cluster.workers).length) process.exit(0);
      return;
    }
    quickDeaths = Date.now() - lastDeath < 10000 ? quickDeaths + 1 : 0;
    lastDeath = Date.now();
    const wait = Math.min(250 * 2 ** quickDeaths, 15000);
    console.warn(
      `Worker ${worker.process.pid} died (code=${code}, signal=${signal}), restarting in ${wait}ms`
    );
    if (process.env.CLUSTER_NO_RESTART === '1') return;
    setTimeout(() => {
      if (!stopping) cluster.fork();
    }, wait);
  });

  const stop = () => {
    stopping = true;
    for (const worker of Object.values(cluster.workers)) worker.process.kill('SIGTERM');
    setTimeout(() => process.exit(0), DRAIN_MS + 1500);
  };
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
}

if (useCluster && cluster.isPrimary) {
  bootPrimary();
} else {
  let server = null;
  startWorker()
    .then((s) => {
      server = s;
    })
    .catch((err) => {
      console.error('Failed to start server:', err.message);
      process.exit(1);
    });

  process.on('uncaughtException', (err) => {
    console.error('uncaughtException:', err);
    process.exit(1);
  });
  process.on('unhandledRejection', (reason) => {
    console.error('unhandledRejection:', reason);
  });

  let stopping = false;
  const shutdown = async () => {
    if (stopping) return;
    stopping = true;
    setTimeout(() => process.exit(0), DRAIN_MS).unref();
    if (server) {
      await new Promise((resolve) => {
        server.close(resolve);
        server.closeIdleConnections();
      });
    }
    await require('./metrics').flush();
    await require('./db').closeAllPools();
    process.exit(0);
  };
  process.on('SIGTERM', shutdown);
  process.on('SIGINT', shutdown);
}
