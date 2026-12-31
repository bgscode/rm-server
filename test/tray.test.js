const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('events');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { Updates, canInstallNow } = require('../tray/updater');
const config = require('../tray/config');

const tmp = () => fs.mkdtempSync(path.join(os.tmpdir(), 'rm-tray-'));
const health = (idleSec, active = 0) => ({ idleSec, load: { queries: { active, waiting: 0 } } });

test('installs only at a quiet moment', () => {
  const base = { windowOpen: false, waitingMs: 0, hour: 14 };
  assert.equal(canInstallNow({ ...base, health: health(5) }), false);
  assert.equal(canInstallNow({ ...base, health: health(700) }), true);
  assert.equal(canInstallNow({ ...base, health: health(700), windowOpen: true }), false);
  assert.equal(canInstallNow({ ...base, health: health(5), hour: 3 }), true);
  assert.equal(canInstallNow({ ...base, health: health(5, 1), hour: 3 }), false);
  assert.equal(canInstallNow({ ...base, health: health(5), waitingMs: 25 * 3600e3 }), true);
});

test('stops after three failed tries, and reports success', async () => {
  const dataDir = tmp();
  let installs = 0;
  const said = [];
  const make = (currentVersion) => {
    const updater = new EventEmitter();
    const u = new Updates({
      updater, currentVersion, dataDir, log() {}, onChange() {}, notify: (t) => said.push(t),
      getHealth: async () => health(700), isWindowOpen: () => false, install: async () => (installs += 1),
    });
    u.reportResult();
    updater.emit('update-downloaded', { version: '2.0.1' });
    return u;
  };
  for (let i = 0; i < 5; i += 1) await make('2.0.0').maybeInstall();
  assert.equal(installs, 3);
  make('2.0.1');
  assert.ok(said.includes('RM Server could not update'));
  assert.ok(said.includes('RM Server is updated'));
  fs.rmSync(dataDir, { recursive: true });
});

test('keys move from an old install once and are never overwritten', () => {
  const data = tmp();
  const old = path.join(tmp(), '.env');
  assert.equal(config.findEnv(data, [old]), null);
  fs.writeFileSync(old, 'RM_API_KEY=a\nYONOLIGHT_API_KEY=b\n');
  assert.equal(config.findEnv(data, [old]), path.join(data, '.env'));
  fs.writeFileSync(old, 'RM_API_KEY=changed\nYONOLIGHT_API_KEY=b\n');
  config.findEnv(data, [old]);
  assert.match(fs.readFileSync(path.join(data, '.env'), 'utf8'), /RM_API_KEY=a/);

  const fresh = tmp();
  assert.throws(() => config.saveForm(fresh, { apiKey: 'x"\nPORT=1', yonolightKey: 'y' }));
  config.saveForm(fresh, { apiKey: 'k1', yonolightKey: 'k2', port: '5001' });
  assert.ok(config.findEnv(fresh, []));
});
