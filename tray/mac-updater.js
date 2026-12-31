const { EventEmitter } = require('events');
const { execFile, spawn } = require('child_process');
const { promisify } = require('util');
const { pipeline } = require('stream/promises');
const { Readable, Transform } = require('stream');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

const run = promisify(execFile);
const MANIFEST = 'update-mac.json';

function isNewer(a, b) {
  const [x, y] = [a, b].map((v) => String(v).split('.').map(Number));
  for (let i = 0; i < 3; i += 1) if (x[i] !== y[i]) return x[i] > y[i];
  return false;
}

/** "/Applications/RM Server.app", or null when running from the disk image or a read-only copy. */
function installedAppPath(execPath) {
  const app = path.resolve(execPath, '..', '..', '..');
  if (!app.endsWith('.app') || /^\/Volumes\/|\/AppTranslocation\//.test(app)) return null;
  try {
    fs.accessSync(path.dirname(app), fs.constants.W_OK);
    fs.accessSync(app, fs.constants.W_OK);
    return app;
  } catch {
    return null;
  }
}

/**
 * Updates the Mac app without a paid Apple certificate, which Apple's own
 * updater requires. Has the same events and methods as electron-updater.
 */
class MacUpdater extends EventEmitter {
  constructor({ url, currentVersion, arch, appPath, dataDir, quit }) {
    super();
    Object.assign(this, { url, currentVersion, arch, appPath, quit });
    this.dir = path.join(dataDir, 'update');
    this.attemptFile = path.join(dataDir, 'update-attempt.json');
    this.logFile = path.join(dataDir, 'logs', 'mac-update.log');
    this.ready = null;
  }

  async checkForUpdates() {
    try {
      const res = await fetch(`${this.url}/${MANIFEST}`, { signal: AbortSignal.timeout(20000) });
      if (!res.ok) throw new Error(`update list answered ${res.status}`);
      const manifest = await res.json();
      const file = manifest.files?.[this.arch];
      const valid = /^\d+\.\d+\.\d+$/.test(manifest.version) && /^[\w.-]+\.zip$/.test(file?.name || '') && file.sha512;
      if (!valid) throw new Error('update list is not valid');
      if (!isNewer(manifest.version, this.currentVersion)) {
        this.emit('update-not-available');
        return;
      }
      if (this.ready?.version !== manifest.version) {
        this.emit('update-available', { version: manifest.version });
        this.ready = { version: manifest.version, app: await this.download(manifest.version, file) };
      }
      this.emit('update-downloaded', { version: manifest.version });
    } catch (err) {
      this.emit('error', err);
    }
  }

  async download(version, file) {
    fs.rmSync(this.dir, { recursive: true, force: true });
    fs.mkdirSync(this.dir, { recursive: true });
    const zip = path.join(this.dir, 'update.zip');
    const res = await fetch(`${this.url}/${file.name}`, { signal: AbortSignal.timeout(30 * 60 * 1000) });
    if (!res.ok) throw new Error(`download answered ${res.status}`);

    const hash = crypto.createHash('sha512');
    let done = 0;
    const meter = new Transform({
      transform: (chunk, _enc, next) => {
        hash.update(chunk);
        done += chunk.length;
        this.emit('download-progress', { percent: Math.min(100, (done / file.size) * 100) });
        next(null, chunk);
      },
    });
    await pipeline(Readable.fromWeb(res.body), meter, fs.createWriteStream(zip));
    if (hash.digest('base64') !== file.sha512) {
      fs.rmSync(zip, { force: true });
      throw new Error('checksum mismatch, download thrown away');
    }

    const out = path.join(this.dir, 'new');
    await run('/usr/bin/ditto', ['-x', '-k', zip, out]);
    fs.rmSync(zip);
    const app = path.join(out, path.basename(this.appPath));
    await run('/usr/bin/codesign', ['--verify', '--deep', '--strict', app]);
    const plist = path.join(app, 'Contents', 'Info.plist');
    const { stdout } = await run('/usr/bin/plutil', ['-extract', 'CFBundleShortVersionString', 'raw', plist]);
    if (stdout.trim() !== version) throw new Error(`downloaded app is ${stdout.trim()}, expected ${version}`);
    return app;
  }

  /** A small script outlives this app: it swaps the two copies and opens the new one. */
  quitAndInstall() {
    if (!this.ready) throw new Error('no update is ready');
    // Copied out, because the script inside the app is about to be replaced.
    const script = path.join(this.dir, 'swap.sh');
    fs.writeFileSync(script, fs.readFileSync(path.join(__dirname, 'mac-swap.sh')));
    fs.mkdirSync(path.dirname(this.logFile), { recursive: true });
    const log = fs.openSync(this.logFile, 'a');
    spawn('/bin/bash', [script, String(process.pid), this.appPath, this.ready.app, this.attemptFile], {
      detached: true,
      stdio: ['ignore', log, log],
    }).unref();
    this.quit();
  }
}

module.exports = { MacUpdater, MANIFEST, isNewer, installedAppPath };
