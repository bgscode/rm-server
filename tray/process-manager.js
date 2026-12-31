const http = require('http');
const path = require('path');
const { spawn } = require('child_process');

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Runs the API as a clustered Node child process (ELECTRON_RUN_AS_NODE)
 * so the tray UI stays light while many workers handle requests.
 */
class ProcessManager {
  constructor({ port, onLog, onStatus, env = {} }) {
    this.port = port;
    this.onLog = onLog || (() => {});
    this.onStatus = onStatus || (() => {});
    this.extraEnv = env;

    this.child = null;
    this.wantRunning = false;
    this.restartTimer = null;
    this.starting = false;
    this.status = { api: 'stopped' };
  }

  setStatus(value) {
    this.status.api = value;
    this.onStatus({ ...this.status });
  }

  log(message) {
    const line = String(message).trim();
    if (!line) return;
    this.onLog(`[api] ${line}`);
  }

  indexPath() {
    return path.join(__dirname, '..', 'src', 'index.js');
  }

  async waitHealthy(timeoutMs = 20000) {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
      // eslint-disable-next-line no-await-in-loop
      const ok = await this.checkHealth();
      if (ok) return true;
      // eslint-disable-next-line no-await-in-loop
      await sleep(400);
    }
    return false;
  }

  async startApi() {
    if (this.child || this.starting) return;
    this.starting = true;
    this.setStatus('starting');

    const maxAttempts = 8;
    try {
      for (let attempt = 1; attempt <= maxAttempts; attempt++) {
        if (!this.wantRunning) {
          this.setStatus('stopped');
          return;
        }

        try {
          const childEnv = {
            ...process.env,
            ...this.extraEnv,
            ELECTRON_RUN_AS_NODE: '1',
            PORT: String(this.port),
            CLUSTER: process.env.CLUSTER || '1',
          };
          const child = spawn(process.execPath, [this.indexPath()], {
            env: childEnv,
            stdio: ['ignore', 'pipe', 'pipe'],
            windowsHide: true,
          });
          this.child = child;

          child.stdout.on('data', (buf) => this.log(buf.toString()));
          child.stderr.on('data', (buf) => this.log(buf.toString()));
          child.on('error', (err) => this.log(`could not start: ${err.message}`));

          child.on('exit', (code, signal) => {
            this.log(`process exited code=${code} signal=${signal || ''}`);
            // A child we already replaced or stopped must not touch the new one.
            if (this.child !== child) return;
            this.child = null;
            this.setStatus('stopped');
            if (this.wantRunning) this.scheduleRestart();
          });

          const ok = await this.waitHealthy(20000);
          if (!ok) {
            throw new Error('API did not become healthy in time');
          }

          this.setStatus('running');
          this.log(`listening on port ${this.port} (clustered child)`);
          return;
        } catch (err) {
          await this.killChild();
          const busy =
            err && (err.code === 'EADDRINUSE' || /EADDRINUSE|healthy/i.test(err.message || ''));
          if (busy && attempt < maxAttempts) {
            this.log(`start retry ${attempt}/${maxAttempts}: ${err.message}`);
            await sleep(1000);
            continue;
          }
          throw err;
        }
      }
    } catch (err) {
      this.child = null;
      this.setStatus('error');
      this.log(`error: ${err.message}`);
      if (this.wantRunning) this.scheduleRestart();
    } finally {
      this.starting = false;
    }
  }

  async killChild() {
    const child = this.child;
    this.child = null;
    if (!child || child.killed) return;

    await new Promise((resolve) => {
      const done = () => resolve();
      child.once('exit', done);

      try {
        if (process.platform === 'win32') {
          spawn('taskkill', ['/pid', String(child.pid), '/T', '/F'], {
            windowsHide: true,
            stdio: 'ignore',
          }).on('exit', done);
        } else {
          child.kill('SIGTERM');
          setTimeout(() => {
            try {
              child.kill('SIGKILL');
            } catch {
              // ignore
            }
          }, 7000).unref();
        }
      } catch {
        done();
      }
      setTimeout(done, 8000);
    });
  }

  async stopApi() {
    if (this.restartTimer) {
      clearTimeout(this.restartTimer);
      this.restartTimer = null;
    }
    await this.killChild();
    this.setStatus('stopped');
  }

  scheduleRestart() {
    if (this.restartTimer || !this.wantRunning) return;
    this.log('restarting in 3s...');
    this.restartTimer = setTimeout(() => {
      this.restartTimer = null;
      if (!this.wantRunning) return;
      this.startApi();
    }, 3000);
  }

  async start() {
    this.wantRunning = true;
    await this.startApi();
  }

  async stop() {
    this.wantRunning = false;
    await this.stopApi();
  }

  async restart() {
    this.wantRunning = true;
    await this.stopApi();
    await this.startApi();
  }

  /** Stores that stopped connecting, for desktop notifications. */
  fetchAlerts(apiKey) {
    return new Promise((resolve) => {
      const req = http.get(
        {
          host: '127.0.0.1',
          port: this.port,
          path: '/admin/alerts',
          timeout: 4000,
          headers: { 'X-API-Key': apiKey },
        },
        (res) => {
          let text = '';
          res.setEncoding('utf8');
          res.on('data', (part) => (text += part));
          res.on('end', () => {
            try {
              resolve(JSON.parse(text).data || []);
            } catch {
              resolve([]);
            }
          });
          res.on('error', () => resolve([]));
        }
      );
      req.on('error', () => resolve([]));
      req.on('timeout', () => req.destroy());
    });
  }

  /** Full /health answer, or null when the server is not answering. */
  fetchHealth() {
    return fetch(`http://127.0.0.1:${this.port}/health`, { signal: AbortSignal.timeout(4000) })
      .then((res) => (res.ok ? res.json() : null))
      .catch(() => null);
  }

  checkHealth() {
    return new Promise((resolve) => {
      const req = http.get(
        { host: '127.0.0.1', port: this.port, path: '/health', timeout: 4000 },
        (res) => {
          resolve(res.statusCode === 200);
          res.resume();
        }
      );
      req.on('error', () => resolve(false));
      req.on('timeout', () => {
        req.destroy();
        resolve(false);
      });
    });
  }
}

module.exports = { ProcessManager };
