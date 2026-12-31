const cluster = require('cluster');

/**
 * Tiny pub/sub between cluster workers. With one worker it does nothing.
 * publish() reaches every OTHER worker; the sender updates itself directly.
 */
const handlers = new Map();
let pending = [];
let timer = null;

function flush() {
  timer = null;
  const batch = pending;
  pending = [];
  if (batch.length && process.connected) {
    process.send({ rmBus: batch }, () => {});
  }
}

function publish(topic, payload) {
  if (!cluster.isWorker) return;
  pending.push([topic, payload]);
  if (!timer) timer = setTimeout(flush, 100);
}

function subscribe(topic, fn) {
  if (!handlers.has(topic)) handlers.set(topic, []);
  handlers.get(topic).push(fn);
}

if (cluster.isWorker) {
  process.on('message', (msg) => {
    if (!msg || !Array.isArray(msg.rmBus)) return;
    for (const [topic, payload] of msg.rmBus) {
      for (const fn of handlers.get(topic) || []) {
        try {
          fn(payload);
        } catch (err) {
          console.error(`bus handler failed [${topic}]:`, err.message);
        }
      }
    }
  });
}

/** Primary side: relay each worker's messages to its siblings. */
function relayBetweenWorkers() {
  cluster.on('message', (from, msg) => {
    if (!msg || !Array.isArray(msg.rmBus)) return;
    for (const worker of Object.values(cluster.workers)) {
      if (worker && worker.id !== from.id && worker.isConnected()) {
        worker.send(msg, () => {});
      }
    }
  });
}

module.exports = { publish, subscribe, relayBetweenWorkers };
