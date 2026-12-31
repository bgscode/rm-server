const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('fs');
const os = require('os');
const path = require('path');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rm-test-'));
process.env.APIS_DATA_PATH = path.join(dir, 'apis.json');
fs.writeFileSync(process.env.APIS_DATA_PATH, '[]');
test.after(() => fs.rmSync(dir, { recursive: true, force: true }));

const { Semaphore } = require('../src/semaphore');
const { ResponseCache } = require('../src/cache');
const { resolveParams, parseDate } = require('../src/params');
const { isReadOnly, usedParams } = require('../src/sql-text');
const { toApiError, errorBody } = require('../src/errors');
const { registry } = require('../src/api-registry');

const STORE = { name: 'store', type: 'store', required: true };
const req = (query) => ({ query, body: {}, headers: {} });
const bound = (params, query) => {
  const out = {};
  resolveParams({ params: [STORE, ...params] }, req({ store: 'A', ...query })).bind({
    input: (name, _type, value) => (out[name] = value),
  });
  return out;
};

test('semaphore never runs more than max, and times out waiters', async () => {
  const gate = new Semaphore(3);
  let now = 0;
  let peak = 0;
  await Promise.all(
    Array.from({ length: 50 }, () =>
      gate.run(async () => {
        peak = Math.max(peak, (now += 1));
        await new Promise((r) => setTimeout(r, 1));
        now -= 1;
      })
    )
  );
  assert.equal(peak, 3);
  assert.deepEqual(gate.stats(), { max: 3, active: 0, waiting: 0 });

  const one = new Semaphore(1);
  await one.acquire();
  await assert.rejects(one.acquire({ timeoutMs: 5 }), { code: 'QUEUE_TIMEOUT' });
  one.release();
  assert.equal(one.stats().active, 0);
});

test('cache expires and stays within its memory limit', async () => {
  const c = new ResponseCache(100);
  for (const k of 'abcdef') c.set(k, k, 1000, 25);
  assert.equal(c.stats().bytes, 100);
  assert.equal(c.get('a'), null);
  assert.equal(c.get('f'), 'f');
  c.set('x', 1, 1, 5);
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(c.get('x'), null);
});

test('dates keep the day that was typed', () => {
  const iso = (v, t) => parseDate(v, t)?.toISOString();
  assert.equal(iso('2026-12-31'), '2026-12-31T00:00:00.000Z');
  assert.equal(iso('31/12/2026'), '2026-12-31T00:00:00.000Z');
  assert.equal(iso('20261231'), '2026-12-31T00:00:00.000Z');
  assert.equal(iso('2026-12-31 18:30', true), '2026-12-31T18:30:00.000Z');
  for (const bad of ['2026-02-30', 'hello', '2026-13-01', '2026-12-31abc']) assert.equal(parseDate(bad), null);
});

test('parameters: aliases, defaults, LIKE, null and clear errors', () => {
  assert.deepEqual(bound([{ name: 'bill', type: 'nvarchar', aliases: ['billNo'], transform: 'likeWrap' }], { billNo: '55' }), { bill: '%55%' });
  assert.deepEqual(bound([{ name: 'min', type: 'decimal', default: '0' }], {}), { min: 0 });
  assert.deepEqual(bound([{ name: 'opt', type: 'string' }], {}), { opt: null });
  assert.throws(() => bound([{ name: 'n', type: 'int' }], { n: 'abc' }), { code: 'PARAM_INVALID' });
  assert.throws(() => resolveParams({ params: [STORE] }, req({})), { code: 'PARAM_MISSING', message: 'store is required' });
});

test('read-only check ignores strings and brackets, and refuses writes', () => {
  assert.ok(isReadOnly("SELECT [update], 'delete' FROM t -- drop"));
  assert.ok(isReadOnly('WITH a AS (SELECT 1 x) SELECT * FROM a'));
  for (const sql of ['DELETE FROM t', 'SELECT * INTO x FROM t', 'EXEC dbo.p', 'select 1; update t set a=1']) assert.ok(!isReadOnly(sql), sql);
  assert.deepEqual(usedParams("DECLARE @a int = 1; SELECT @a, @b, '@c', @@ROWCOUNT, @B"), ['b']);
});

test('SQL Server errors keep their number, line and message', () => {
  const err = Object.assign(new Error("Invalid column name 'X'."), { number: 207, lineNumber: 4 });
  const body = errorBody(toApiError(err, { api: 'item', store: 'A' }), { requestId: 'r1' });
  assert.equal(body.code, 'SQL_ERROR');
  assert.equal(body.sql.line, 4);
  assert.match(body.message, /Invalid column name/);
  assert.ok(body.hint);
  assert.equal(body.requestId, 'r1');
});

test('registry: history, restore and all-or-nothing import', () => {
  const api = registry.create({ name: 'one', sql: 'SELECT 1', params: [STORE], cacheSeconds: 5 });
  registry.update(api.id, { sql: 'SELECT 2', cacheSeconds: 0 });
  assert.equal(registry.findByName('ONE').sql, 'SELECT 2');
  assert.equal(registry.findByName('one').cacheSeconds, undefined);
  registry.restore(registry.history()[0].id);
  assert.equal(registry.findByName('one').sql, 'SELECT 1');
  assert.equal(registry.findByName('one').cacheSeconds, 5);

  registry.remove(api.id);
  assert.equal(registry.findByName('one'), null);
  registry.restore(registry.history()[0].id);
  assert.ok(registry.findByName('one'));

  assert.throws(() => registry.importAll([{ name: 'two', sql: 'SELECT 1' }, { name: 'bad', sql: '' }]), { code: 'VALIDATION' });
  assert.equal(registry.list().length, 1);
  assert.deepEqual(registry.importAll([{ name: 'one', sql: 'SELECT 9' }, { name: 'two', sql: 'SELECT 1' }]), { added: 1, updated: 1 });
  assert.throws(() => registry.create({ name: 'p', sql: 'x', params: [{ name: 'a' }, { name: 'A' }] }), { code: 'VALIDATION' });
});

test('folders: nested paths are tidied, renamed together and removable', () => {
  const make = (name, group) => registry.create({ name, group, sql: 'SELECT 1', params: [STORE] });
  make('f1', ' Sales / Bills/ ');
  make('f2', 'Sales');
  make('f3', 'SalesOld');
  const folder = (name) => registry.findByName(name).group;
  assert.equal(folder('f1'), 'Sales/Bills');
  assert.equal(registry.renameFolder('Sales', 'Shop/Sales'), 2);
  assert.deepEqual(['f1', 'f2', 'f3'].map(folder), ['Shop/Sales/Bills', 'Shop/Sales', 'SalesOld']);
  registry.renameFolder('Shop/Sales', '');
  assert.deepEqual(['f1', 'f2'].map(folder), ['Bills', undefined]);
  make('matka/a');
  assert.equal(registry.renameFolder('matka', 'Games'), 1);
  assert.equal(folder('matka/a'), 'Games');
  registry.renameFolder('Games', 'matka');
  assert.equal(folder('matka/a'), undefined);
  assert.throws(() => registry.renameFolder('Nope', 'x'), { code: 'NOT_FOUND' });
});

test('folders: empty ones are kept, and only empty ones can be deleted', () => {
  assert.equal(registry.createFolder('box / inner'), 'box/inner');
  assert.throws(() => registry.createFolder('Box'), { code: 'CONFLICT' });
  registry.renameFolder('box', 'crate');
  assert.deepEqual(registry.folders(), ['crate/inner']);
  assert.throws(() => registry.removeFolder('crate'), { code: 'CONFLICT' });
  const b = registry.create({ name: 'b', group: 'crate/inner', sql: 'SELECT 1', params: [STORE] });
  assert.throws(() => registry.removeFolder('crate/inner'), { code: 'CONFLICT' });
  registry.remove(b.id);
  registry.removeFolder('crate/inner');
  assert.deepEqual(registry.folders(), ['crate']);
  registry.removeFolder('crate');
  assert.deepEqual(registry.folders(), []);
  assert.throws(() => registry.removeFolder('crate'), { code: 'NOT_FOUND' });
});

test('request types: enforced only when chosen', async (t) => {
  process.env.RM_API_KEY = 'test-key';
  const { createApp } = require('../src/server');
  const server = createApp().listen(0, '127.0.0.1');
  t.after(() => server.close());
  await new Promise((r) => server.once('listening', r));
  const call = async (name, method) => {
    const res = await fetch(`http://127.0.0.1:${server.address().port}/api/${name}/`, { method, headers: { 'X-API-Key': 'test-key', Connection: 'close' } });
    return { status: res.status, allow: res.headers.get('allow'), code: (await res.json()).code };
  };
  const api = registry.create({ name: 'any', sql: 'SELECT 1', params: [STORE] });
  registry.create({ name: 'only', sql: 'SELECT 1', params: [STORE], methods: ['delete', 'POST', 'post'] });
  assert.deepEqual(registry.findByName('only').methods, ['POST', 'DELETE']);

  // The store is not sent, so PARAM_MISSING means the request type was let through.
  for (const m of ['GET', 'POST']) assert.equal((await call('any', m)).code, 'PARAM_MISSING');
  assert.equal((await call('any', 'PUT')).status, 404);
  for (const m of ['POST', 'DELETE']) assert.equal((await call('only', m)).code, 'PARAM_MISSING');
  assert.deepEqual(await call('only', 'GET'), { status: 405, allow: 'POST, DELETE', code: 'METHOD_NOT_ALLOWED' });

  registry.update(api.id, { methods: ['GET'] });
  assert.equal((await call('any', 'POST')).status, 405);
  registry.restore(registry.history()[0].id);
  assert.equal(registry.findByName('any').methods, undefined);
  assert.throws(() => registry.update(api.id, { methods: ['FETCH'] }), { code: 'VALIDATION' });
});
