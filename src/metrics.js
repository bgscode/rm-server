const fs = require('fs');
const path = require('path');
const readline = require('readline');
const bus = require('./bus');
const { scale } = require('./scale');

/**
 * Request history and statistics.
 *  - last N requests in memory, for the live view
 *  - every request in data/logs/requests-YYYY-MM-DD.jsonl, for older days
 *  - per-minute totals and 5-minute API/store totals for the last 24 hours
 */
const MIN = 60 * 1000;
const SLOT = 5 * MIN;
const DAY = 24 * 60 * MIN;
const EDGES = [10, 25, 50, 100, 200, 400, 800, 1500, 3000, 6000, 12000, 30000, 60000, 120000];

function logDir() {
  return path.join(
    path.dirname(process.env.APIS_DATA_PATH || path.join(__dirname, '..', 'data', 'apis.json')),
    'logs'
  );
}

function localDay(t = Date.now()) {
  const d = new Date(t);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** ok: data returned · empty: ran fine, no rows · rejected: caller's mistake · failed: ours or the store's */
function outcomeOf(rec) {
  if (rec.status < 400) return 'ok';
  if (rec.code === 'NO_DATA') return 'empty';
  if (rec.status >= 500) return 'failed';
  return 'rejected';
}

class Tally {
  constructor() {
    this.ok = 0;
    this.empty = 0;
    this.rejected = 0;
    this.failed = 0;
    this.cached = 0;
    this.sumMs = 0;
    this.maxMs = 0;
    this.rows = 0;
    this.hist = new Uint32Array(EDGES.length + 1);
  }

  add(rec) {
    this[outcomeOf(rec)] += 1;
    if (rec.cache) this.cached += 1;
    this.sumMs += rec.ms;
    if (rec.ms > this.maxMs) this.maxMs = rec.ms;
    this.rows += rec.rows || 0;
    let i = 0;
    while (i < EDGES.length && rec.ms > EDGES[i]) i += 1;
    this.hist[i] += 1;
  }

  merge(other) {
    for (const k of ['ok', 'empty', 'rejected', 'failed', 'cached', 'sumMs', 'rows']) this[k] += other[k];
    this.maxMs = Math.max(this.maxMs, other.maxMs);
    for (let i = 0; i < this.hist.length; i += 1) this.hist[i] += other.hist[i];
  }

  get total() {
    return this.ok + this.empty + this.rejected + this.failed;
  }

  percentile(q) {
    const target = this.total * q;
    if (!target) return 0;
    let seen = 0;
    for (let i = 0; i < this.hist.length; i += 1) {
      const n = this.hist[i];
      if (n && seen + n >= target) {
        const lo = i ? EDGES[i - 1] : 0;
        const hi = Math.min(i < EDGES.length ? EDGES[i] : this.maxMs, this.maxMs);
        return Math.round(lo + Math.max(0, hi - lo) * ((target - seen) / n));
      }
      seen += n;
    }
    return this.maxMs;
  }

  toJSON() {
    const total = this.total;
    return {
      total,
      ok: this.ok,
      empty: this.empty,
      rejected: this.rejected,
      failed: this.failed,
      cached: this.cached,
      rows: this.rows,
      avgMs: total ? Math.round(this.sumMs / total) : 0,
      p50Ms: this.percentile(0.5),
      p95Ms: this.percentile(0.95),
      maxMs: this.maxMs,
    };
  }
}

const recent = [];
const minutes = new Map();
const slots = new Map();
const last = { api: new Map(), store: new Map() };
let writeBuffer = [];
let writeTimer = null;

function tallyIn(map, key) {
  let t = map.get(key);
  if (!t) map.set(key, (t = new Tally()));
  return t;
}

function trimOld() {
  const cutoff = Date.now() - DAY - SLOT;
  for (const map of [minutes, slots]) {
    for (const t of map.keys()) {
      if (t >= cutoff) break;
      map.delete(t);
    }
  }
}

function ingest(rec) {
  recent.push(rec);
  if (recent.length > scale.logMemory * 1.2) recent.splice(0, recent.length - scale.logMemory);

  tallyIn(minutes, Math.floor(rec.t / MIN) * MIN).add(rec);

  const slotKey = Math.floor(rec.t / SLOT) * SLOT;
  let slot = slots.get(slotKey);
  if (!slot) {
    slots.set(slotKey, (slot = { api: new Map(), store: new Map() }));
    trimOld();
  }
  for (const dim of ['api', 'store']) {
    if (!rec[dim]) continue;
    tallyIn(slot[dim], rec[dim]).add(rec);
    const l = last[dim].get(rec[dim]) || {};
    l.at = rec.t;
    if (outcomeOf(rec) === 'failed') {
      l.error = { t: rec.t, id: rec.id, code: rec.code, message: rec.message };
    } else if (outcomeOf(rec) !== 'rejected') {
      l.okAt = rec.t;
    }
    last[dim].set(rec[dim], l);
  }
}

function flushWrites() {
  writeTimer = null;
  if (!writeBuffer.length) return Promise.resolve();
  const byDay = new Map();
  for (const rec of writeBuffer) {
    const day = localDay(rec.t);
    byDay.set(day, `${byDay.get(day) || ''}${JSON.stringify(rec)}\n`);
  }
  writeBuffer = [];
  return Promise.all(
    [...byDay].map(([day, text]) =>
      fs.promises
        .appendFile(path.join(logDir(), `requests-${day}.jsonl`), text)
        .catch((err) => console.error('Could not write request log:', err.message))
    )
  );
}

function record(rec) {
  ingest(rec);
  bus.publish('request', rec);
  writeBuffer.push(rec);
  if (!writeTimer) writeTimer = setTimeout(flushWrites, 500);
}
bus.subscribe('request', ingest);

async function pruneFiles() {
  const cutoff = localDay(Date.now() - scale.logRetentionDays * DAY);
  const names = await fs.promises.readdir(logDir()).catch(() => []);
  for (const name of names) {
    const m = name.match(/^(?:requests|server)-(\d{4}-\d\d-\d\d)\.(?:jsonl|log)$/);
    if (m && m[1] < cutoff) {
      // eslint-disable-next-line no-await-in-loop
      await fs.promises.unlink(path.join(logDir(), name)).catch(() => {});
    }
  }
}

async function readDay(day, onRecord) {
  const file = path.join(logDir(), `requests-${day}.jsonl`);
  if (!fs.existsSync(file)) return;
  const lines = readline.createInterface({
    input: fs.createReadStream(file, 'utf8'),
    crlfDelay: Infinity,
  });
  for await (const line of lines) {
    if (!line) continue;
    try {
      onRecord(JSON.parse(line));
    } catch {
      // half-written line after a power cut
    }
  }
}

/** Load the last 24 hours so the dashboard survives a restart. */
async function start() {
  fs.mkdirSync(logDir(), { recursive: true });
  const since = Date.now() - DAY;
  for (const day of [localDay(since), localDay()]) {
    // eslint-disable-next-line no-await-in-loop
    await readDay(day, (rec) => {
      if (rec.t >= since) ingest(rec);
    });
  }
  pruneFiles();
  setInterval(pruneFiles, 6 * 60 * MIN).unref();
}

function dimension(dim, since) {
  const out = new Map();
  for (const [t, slot] of slots) {
    if (t + SLOT <= since) continue;
    for (const [key, tally] of slot[dim]) tallyIn(out, key).merge(tally);
  }
  return [...out].map(([name, tally]) => ({
    name,
    ...tally.toJSON(),
    last: last[dim].get(name) || null,
  }));
}

function overview(hours) {
  const now = Date.now();
  const step = hours <= 1 ? MIN : hours <= 6 ? 5 * MIN : 15 * MIN;
  const end = Math.floor(now / step) * step;
  const start = end - hours * 60 * MIN + step;
  const points = new Map();
  for (let t = start; t <= end; t += step) points.set(t, new Tally());
  const totals = new Tally();
  for (const [t, tally] of minutes) {
    const p = points.get(Math.floor(t / step) * step);
    if (!p) continue;
    p.merge(tally);
    totals.merge(tally);
  }

  const groups = new Map();
  for (const rec of recent) {
    if (rec.t < start || outcomeOf(rec) !== 'failed') continue;
    const key = `${rec.code}|${rec.api || ''}|${rec.code.startsWith('SQL_') ? rec.message : rec.store || ''}`;
    const g = groups.get(key) || { code: rec.code, api: rec.api, count: 0, stores: new Set() };
    g.count += 1;
    if (rec.store) g.stores.add(rec.store);
    Object.assign(g, { message: rec.message, hint: rec.hint, lastAt: rec.t, lastId: rec.id });
    groups.set(key, g);
  }

  return {
    stepMs: step,
    totals: totals.toJSON(),
    series: [...points].map(([t, tally]) => ({ t, ...tally.toJSON() })),
    apis: dimension('api', start).sort((a, b) => b.total - a.total),
    problems: [...groups.values()]
      .map((g) => ({ ...g, stores: [...g.stores].slice(0, 20) }))
      .sort((a, b) => b.lastAt - a.lastAt)
      .slice(0, 20),
  };
}

function matcher({ outcome, api, store, q }) {
  const needle = (q || '').trim().toLowerCase();
  return (rec) =>
    (!outcome || (outcome === 'problems' ? ['failed', 'rejected'].includes(outcomeOf(rec)) : outcomeOf(rec) === outcome)) &&
    (!api || rec.api === api) &&
    (!store || rec.store === store) &&
    (!needle || JSON.stringify(rec).toLowerCase().includes(needle));
}

/** Newest first. Today comes from memory when it is all there, otherwise from the day's file. */
async function search({ day, limit = 200, ...filter }) {
  const match = matcher(filter);
  const wanted = Math.min(Math.max(1, Number(limit) || 200), 1000);
  const out = [];
  if (day) {
    await flushWrites();
    await readDay(day, (rec) => {
      if (!match(rec)) return;
      out.push(rec);
      if (out.length > wanted * 2) out.splice(0, out.length - wanted);
    });
    return out.slice(-wanted).reverse();
  }
  for (let i = recent.length - 1; i >= 0 && out.length < wanted; i -= 1) {
    if (match(recent[i])) out.push(recent[i]);
  }
  return out;
}

async function find(id, day) {
  const hit = recent.find((r) => r.id === id);
  if (hit || !day) return hit || null;
  let found = null;
  await readDay(day, (rec) => {
    if (rec.id === id) found = rec;
  });
  return found;
}

async function days() {
  const names = await fs.promises.readdir(logDir()).catch(() => []);
  return names
    .map((n) => n.match(/^requests-(\d{4}-\d\d-\d\d)\.jsonl$/)?.[1])
    .filter(Boolean)
    .sort()
    .reverse();
}

/** Seconds since the last API request; null when there was none in the log. */
function idleSec() {
  const latest = recent[recent.length - 1];
  return latest ? Math.max(0, Math.round((Date.now() - latest.t) / 1000)) : null;
}

module.exports = {
  start,
  idleSec,
  record,
  flush: flushWrites,
  overview,
  stores: () => dimension('store', Date.now() - DAY),
  search,
  find,
  days,
  logDir,
  localDay,
  outcomeOf,
};
