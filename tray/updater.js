const fs = require('fs');
const path = require('path');

const MIN = 60 * 1000;
const HOUR = 60 * MIN;
const MAX_ATTEMPTS = 3;

/**
 * Is this a good moment to restart the server for about a minute?
 *  - never while a query is running
 *  - at night (1 to 5), or after 10 quiet minutes, when nobody has the window open
 *  - after waiting a full day, at the first moment nothing is running
 */
function canInstallNow({ health, windowOpen, waitingMs, hour }) {
  if (!health) return waitingMs > HOUR;
  const { active = 0, waiting = 0 } = health.load?.queries || {};
  if (active || waiting) return false;
  if (waitingMs > 24 * HOUR) return true;
  if (windowOpen) return false;
  return (hour >= 1 && hour < 5) || health.idleSec == null || health.idleSec >= 600;
}

/**
 * Checks hourly, downloads in the background, installs at a quiet moment.
 * `updater` is electron-updater's autoUpdater, or MacUpdater on a Mac.
 */
class Updates {
  constructor({ updater, currentVersion, dataDir, log, onChange, notify, getHealth, isWindowOpen, install }) {
    Object.assign(this, { updater, currentVersion, dataDir, log, onChange, notify, getHealth, isWindowOpen, install });
    this.state = updater ? 'idle' : 'off';
    this.version = null;
    this.percent = 0;
    this.readyAt = 0;
    this.attemptFile = path.join(dataDir, 'update-attempt.json');
    if (updater) this.wire();
  }

  set(state) {
    this.state = state;
    this.onChange();
  }

  wire() {
    const u = this.updater;
    u.autoDownload = true;
    u.autoInstallOnAppQuit = false;
    u.allowDowngrade = false;
    u.logger = null;
    u.on('update-available', (info) => {
      this.version = info.version;
      this.log(`update ${info.version} found, downloading`);
      this.set('downloading');
    });
    u.on('download-progress', (p) => {
      const next = Math.floor(p.percent / 10) * 10;
      if (next === this.percent) return;
      this.percent = next;
      this.onChange();
    });
    u.on('update-downloaded', (info) => {
      this.version = info.version;
      this.readyAt = this.readyAt || Date.now();
      this.log(`update ${info.version} is ready to install`);
      this.set('ready');
    });
    u.on('update-not-available', () => this.set('idle'));
    u.on('error', (err) => {
      this.log(`update problem: ${String(err?.message || err).split('\n')[0]}`);
      if (this.state !== 'ready') this.set('idle');
    });
  }

  attempts() {
    try {
      const a = JSON.parse(fs.readFileSync(this.attemptFile, 'utf8'));
      return a.version === this.version ? a.count : 0;
    } catch {
      return 0;
    }
  }

  start() {
    this.reportResult();
    if (!this.updater) return;
    setTimeout(() => this.check(), 30 * 1000);
    this.checkTimer = setInterval(() => this.check(), HOUR);
    this.installTimer = setInterval(() => this.maybeInstall(), MIN);
  }

  stop() {
    clearInterval(this.checkTimer);
    clearInterval(this.installTimer);
  }

  /** After a restart: say whether the last install worked. */
  reportResult() {
    let attempt;
    try {
      attempt = JSON.parse(fs.readFileSync(this.attemptFile, 'utf8'));
    } catch {
      return;
    }
    if (attempt.version === this.currentVersion) {
      fs.rmSync(this.attemptFile, { force: true });
      this.log(`updated to ${this.currentVersion}`);
      this.notify('RM Server is updated', `Version ${this.currentVersion} is running.`);
    } else {
      this.log(`update to ${attempt.version} did not finish (try ${attempt.count} of ${MAX_ATTEMPTS})`);
      if (attempt.count === MAX_ATTEMPTS) {
        this.notify('RM Server could not update', `Version ${attempt.version} must be installed by hand on this computer.`);
      }
    }
  }

  async check() {
    if (!this.updater || this.state === 'downloading') return;
    try {
      const found = await this.updater.checkForUpdates();
      await found?.downloadPromise;
    } catch {
      // already logged by the error event; the next hourly check tries again
    }
  }

  async maybeInstall() {
    if (this.state !== 'ready' || this.attempts() >= MAX_ATTEMPTS) return;
    const health = await this.getHealth();
    const ok = canInstallNow({
      health,
      windowOpen: this.isWindowOpen(),
      waitingMs: Date.now() - this.readyAt,
      hour: new Date().getHours(),
    });
    if (ok) await this.installNow();
  }

  async installNow() {
    if (this.state !== 'ready') return;
    const count = this.attempts() + 1;
    this.set('installing');
    this.log(`installing ${this.version} (try ${count})`);
    try {
      fs.writeFileSync(this.attemptFile, JSON.stringify({ version: this.version, count }));
      await this.install();
    } catch (err) {
      this.log(`install failed to start: ${err.message}`);
      this.set('ready');
    }
  }

  menuItem() {
    const items = {
      off: { label: 'Automatic updates are not set up', enabled: false },
      idle: { label: 'Check for updates', click: () => this.check() },
      downloading: { label: `Downloading version ${this.version} (${this.percent}%)`, enabled: false },
      ready: { label: `Install version ${this.version} now`, click: () => this.installNow() },
      installing: { label: `Installing version ${this.version}`, enabled: false },
    };
    return items[this.state];
  }
}

module.exports = { Updates, canInstallNow };
