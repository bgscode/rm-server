const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync, execFileSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const os = require('os');
const path = require('path');
const { MacUpdater, isNewer, installedAppPath } = require('../tray/mac-updater');

const mac = { skip: process.platform !== 'darwin' && 'only on Mac' };
const tmp = () => fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'rm-mac-')));

/** A tiny signed app. When opened it writes its version, and removes the attempt file if it is a good one. */
function fakeApp(dir, version, { seen, attempt, good = true }) {
  const app = path.join(dir, 'RM Server.app');
  fs.mkdirSync(path.join(app, 'Contents/MacOS'), { recursive: true });
  fs.writeFileSync(path.join(app, 'Contents/Info.plist'), `<?xml version="1.0"?><plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>run</string><key>CFBundleIdentifier</key><string>test.rm.${process.pid}</string>
<key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/>
<key>CFBundleShortVersionString</key><string>${version}</string></dict></plist>`);
  fs.writeFileSync(path.join(app, 'Contents/MacOS/run'), `#!/bin/bash\necho "${version} $*" >> "${seen}"\n${good ? `rm -f "${attempt}"` : ''}\n`, { mode: 0o755 });
  execFileSync('codesign', ['--force', '--sign', '-', app], { stdio: 'ignore' });
  return app;
}

test('versions and install location', () => {
  assert.ok(isNewer('2.1.10', '2.1.9') && isNewer('3.0.0', '2.9.9') && !isNewer('2.1.0', '2.1.0') && !isNewer('2.0.9', '2.1.0'));
  assert.equal(installedAppPath('/Volumes/RM Server/RM Server.app/Contents/MacOS/RM Server'), null);
  assert.equal(installedAppPath('/private/var/x/AppTranslocation/y/d/RM Server.app/Contents/MacOS/RM Server'), null);
});

test('downloads and checks the new app; refuses a changed file', mac, async () => {
  const dir = tmp();
  const env = { seen: path.join(dir, 'seen'), attempt: path.join(dir, 'a') };
  const app = fakeApp(path.join(dir, 'build'), '2.0.0', env);
  const zip = path.join(dir, 'n.zip');
  execFileSync('ditto', ['-c', '-k', '--keepParent', app, zip]);
  let data = fs.readFileSync(zip);
  const sha512 = crypto.createHash('sha512').update(data).digest('base64');
  const server = http.createServer((req, res) => res.end(
    req.url.endsWith('.json') ? JSON.stringify({ version: '2.0.0', files: { arm64: { name: 'n.zip', size: data.length, sha512 } } }) : data));
  await new Promise((r) => server.listen(0, r));
  const check = async (currentVersion) => {
    const u = new MacUpdater({ url: `http://127.0.0.1:${server.address().port}`, currentVersion, arch: 'arm64', appPath: '/Applications/RM Server.app', dataDir: dir, quit() {} });
    const events = [];
    for (const e of ['update-available', 'update-not-available', 'update-downloaded', 'error']) u.on(e, (x) => events.push(e === 'error' ? x.message : e));
    await u.checkForUpdates();
    return events;
  };
  assert.deepEqual(await check('1.0.0'), ['update-available', 'update-downloaded']);
  assert.deepEqual(await check('2.0.0'), ['update-not-available']);
  data = Buffer.from(data);
  data[100] ^= 1;
  assert.match((await check('1.0.0'))[1], /checksum/);
  server.close();
  fs.rmSync(dir, { recursive: true });
});

test('swaps the app, and brings the old one back when the new one does not start', mac, () => {
  for (const good of [true, false]) {
    const dir = tmp();
    const env = { seen: path.join(dir, 'seen'), attempt: path.join(dir, 'attempt') };
    const installed = fakeApp(path.join(dir, 'Applications'), '1.0.0', env);
    const next = fakeApp(path.join(dir, 'new'), '2.0.0', { ...env, good });
    fs.writeFileSync(env.attempt, '{}');
    const r = spawnSync('bash', [path.join(__dirname, '../tray/mac-swap.sh'), '999999', installed, next, env.attempt], { env: { ...process.env, RM_SWAP_WAIT: good ? '20' : '3' }, encoding: 'utf8' });
    assert.equal(r.status, good ? 0 : 1, r.stdout + r.stderr);
    assert.match(fs.readFileSync(path.join(installed, 'Contents/Info.plist'), 'utf8'), good ? /2\.0\.0/ : /1\.0\.0/);
    assert.match(fs.readFileSync(env.seen, 'utf8'), /^2\.0\.0 --updated/);
    spawnSync('sleep', ['1']);
    if (!good) assert.match(fs.readFileSync(env.seen, 'utf8'), /1\.0\.0 --hidden/);
    fs.rmSync(dir, { recursive: true });
  }
});
