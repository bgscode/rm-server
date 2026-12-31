const {
  app,
  Tray,
  Menu,
  nativeImage,
  dialog,
  shell,
  BrowserWindow,
  Notification,
  ipcMain,
} = require('electron');
const path = require('path');
const fs = require('fs');
const dotenv = require('dotenv');
const { ProcessManager } = require('./process-manager');
const { setAutoStart, isAutoStartEnabled } = require('./autostart');
const config = require('./config');
const { Updates } = require('./updater');

function alwaysOnPath() {
  return path.join(app.getPath('userData'), 'always-on');
}

function setAlwaysOn(on) {
  try {
    if (on) fs.writeFileSync(alwaysOnPath(), '1');
    else fs.unlinkSync(alwaysOnPath());
  } catch {
    // ignore
  }
}

const skipKeepalive =
  process.argv.includes('--keepalive') && !fs.existsSync(alwaysOnPath());

const gotLock = skipKeepalive ? false : app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  let tray = null;
  let manager = null;
  let adminWin = null;
  let watchdogTimer = null;
  let relaunching = false;
  const startedAt = Date.now();
  const logs = [];
  const MAX_LOGS = 400;
  /** --updated: started by the installer after an automatic update. */
  const openedByUser = !['--hidden', '--keepalive', '--updated'].some((a) => process.argv.includes(a));
  /** One slow answer is not a crash: restarting would cut off every running request. */
  const FAILS_BEFORE_RESTART = 3;
  const notified = new Set();
  let logFolder = null;
  let stableDir = null;
  let updates = null;

  function appRoot() {
    if (app.isPackaged) {
      return process.resourcesPath;
    }
    return path.join(__dirname, '..');
  }

  function configureApiStorage() {
    stableDir = path.join(app.getPath('appData'), 'RM Server');
    fs.mkdirSync(stableDir, { recursive: true });
    const dest = path.join(stableDir, 'apis.json');

    if (!fs.existsSync(dest)) {
      const migrateFrom = [
        path.join(app.getPath('userData'), 'apis.json'),
        path.join(path.dirname(process.execPath), 'apis.json'),
        path.join(path.dirname(process.execPath), 'data', 'apis.json'),
      ];
      for (const src of migrateFrom) {
        try {
          if (src !== dest && fs.existsSync(src)) {
            fs.copyFileSync(src, dest);
            break;
          }
        } catch {
          // keep looking
        }
      }
    }

    process.env.APIS_DATA_PATH = dest;
    logFolder = path.join(stableDir, 'logs');
    fs.mkdirSync(logFolder, { recursive: true });
    const seed = path.join(appRoot(), 'data', 'apis.seed.json');
    if (fs.existsSync(seed)) {
      process.env.APIS_SEED_PATH = seed;
    }
  }

  /** Find the keys, or ask for them on a new computer. */
  async function loadEnv() {
    if (!app.isPackaged && fs.existsSync(path.join(appRoot(), '.env'))) {
      const file = path.join(appRoot(), '.env');
      dotenv.config({ path: file, override: true });
      return file;
    }
    const legacy = [
      path.join(appRoot(), '.env'),
      path.join(path.dirname(process.execPath), '.env'),
    ];
    let file = config.findEnv(stableDir, legacy);
    while (!file) {
      // eslint-disable-next-line no-await-in-loop
      if (!(await askForSettings())) return null;
      file = config.findEnv(stableDir, legacy);
    }
    dotenv.config({ path: file, override: true });
    return file;
  }

  /** First-run window. Resolves false when it is closed without saving. */
  function askForSettings() {
    return new Promise((resolve) => {
      let saved = false;
      const win = new BrowserWindow({
        width: 600,
        height: 610,
        resizable: false,
        autoHideMenuBar: true,
        title: 'Set up RM Server',
        webPreferences: {
          nodeIntegration: false,
          contextIsolation: true,
          preload: path.join(__dirname, 'setup-preload.js'),
        },
      });
      const attempt = (fn) => {
        try {
          fn();
          saved = true;
          setImmediate(() => win.close());
          return {};
        } catch (err) {
          return { error: err.message };
        }
      };
      ipcMain.handle('setup:defaults', () => ({
        yonolightUrl: config.DEFAULT_YONOLIGHT_URL,
        port: 5000,
        newKey: config.newKey(),
      }));
      ipcMain.handle('setup:save', (_e, form) => attempt(() => config.saveForm(stableDir, form || {})));
      ipcMain.handle('setup:pick', async () => {
        const picked = await dialog.showOpenDialog(win, {
          title: 'Choose the settings file',
          properties: ['openFile', 'showHiddenFiles'],
        });
        if (picked.canceled) return {};
        return attempt(() => config.importFile(stableDir, picked.filePaths[0]));
      });
      win.on('closed', () => {
        ['setup:defaults', 'setup:save', 'setup:pick'].forEach((c) => ipcMain.removeHandler(c));
        resolve(saved);
      });
      win.loadFile(path.join(__dirname, 'setup.html'));
    });
  }

  /** The updater for this computer, or null where updating cannot work. */
  function createUpdater() {
    if (!app.isPackaged) return null;
    if (process.platform === 'darwin') return macUpdater();
    const ready =
      process.platform === 'win32' &&
      !process.env.PORTABLE_EXECUTABLE_FILE &&
      fs.existsSync(path.join(process.resourcesPath, 'app-update.yml'));
    return ready ? require('electron-updater').autoUpdater : null;
  }

  function macUpdater() {
    const { MacUpdater, installedAppPath } = require('./mac-updater');
    const { repo, url } = require('../package.json').updates || {};
    const appPath = installedAppPath(process.execPath);
    if (!appPath) pushLog('updates are off: move RM Server to the Applications folder');
    if (!appPath || !(url || repo)) return null;
    return new MacUpdater({
      url: url || `https://github.com/${repo}/releases/latest/download`,
      currentVersion: app.getVersion(),
      arch: process.arch,
      appPath,
      dataDir: stableDir,
      quit: () => app.quit(),
    });
  }

  /** Stop the server cleanly, then hand over to the installer, which starts the new version. */
  async function installUpdate(updater) {
    app.isQuitting = true;
    clearInterval(watchdogTimer);
    updates.stop();
    await manager.stop();
    if (adminWin && !adminWin.isDestroyed()) adminWin.destroy();
    updater.quitAndInstall(true, true);
    // Still here after a minute means the installer never started: carry on as before.
    setTimeout(() => {
      app.relaunch({ args: ['--hidden'] });
      app.exit(0);
    }, 60000);
  }

  function pushLog(line) {
    const stamped = `${new Date().toISOString()} ${line}`;
    logs.push(stamped);
    if (logs.length > MAX_LOGS) logs.shift();
    console.log(stamped);
    if (logFolder) {
      const d = new Date();
      const day = [d.getFullYear(), d.getMonth() + 1, d.getDate()]
        .map((n) => String(n).padStart(2, '0'))
        .join('-');
      // Old files are removed by the server after LOG_RETENTION_DAYS.
      fs.appendFile(path.join(logFolder, `server-${day}.log`), `${stamped}\n`, () => {});
    }
  }

  function iconImage() {
    const iconPath = path.join(__dirname, 'icon.png');
    if (fs.existsSync(iconPath)) {
      const size = process.platform === 'darwin' ? 18 : 32;
      return nativeImage.createFromPath(iconPath).resize({ width: size, height: size, quality: 'best' });
    }
    const png = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAIElEQVQ4T2NkYGD4z0ABYBzVMKoBBg0MDAwM/4cBBgYGAKU2BBGkP5VWAAAAAElFTkSuQmCC',
      'base64'
    );
    return nativeImage.createFromBuffer(png);
  }

  function loginLabel() {
    if (process.platform === 'darwin') return 'Start at Login (Mac)';
    if (process.platform === 'win32') return 'Start with Windows';
    return 'Start at Login';
  }

  function localUrl() {
    return `http://localhost:${process.env.PORT || 5000}`;
  }

  function notify(title, body, page) {
    if (!Notification.isSupported()) return;
    const note = new Notification({ title, body });
    note.on('click', () => openAdminUi(page));
    note.show();
  }

  async function checkAlerts() {
    const alerts = await manager.fetchAlerts((process.env.RM_API_KEY || '').trim());
    const current = new Set(alerts.map((a) => a.key));
    for (const key of notified) if (!current.has(key)) notified.delete(key);
    const fresh = alerts.filter((a) => !notified.has(a.key));
    fresh.forEach((a) => notified.add(a.key));
    if (fresh.length > 3) {
      notify(`${fresh.length} stores are not connecting`, 'Check the internet and VPN of this computer.', 'stores');
    } else {
      fresh.forEach((a) => notify(a.title, a.body, 'stores'));
    }
  }

  function openAdminUi(page = 'overview') {
    const url = `${localUrl()}/admin/#/${page}`;
    if (adminWin && !adminWin.isDestroyed()) {
      if (adminWin.isMinimized()) adminWin.restore();
      adminWin.show();
      adminWin.focus();
      return;
    }
    adminWin = new BrowserWindow({
      width: 1320,
      height: 860,
      minWidth: 860,
      minHeight: 600,
      title: 'RM Server',
      autoHideMenuBar: true,
      backgroundColor: '#0d3b2e',
      webPreferences: {
        nodeIntegration: false,
        contextIsolation: true,
      },
    });
    adminWin.webContents.setWindowOpenHandler(({ url: target }) => {
      if (/^https?:/.test(target)) shell.openExternal(target);
      return { action: 'deny' };
    });
    // The page warns about unsaved SQL with beforeunload; Electron needs its own dialog for it.
    adminWin.webContents.on('will-prevent-unload', (event) => {
      const choice = dialog.showMessageBoxSync(adminWin, {
        type: 'question',
        buttons: ['Close without saving', 'Keep editing'],
        defaultId: 1,
        cancelId: 1,
        message: 'Your changes to this API are not saved.',
      });
      if (choice === 0) event.preventDefault();
    });
    adminWin.loadURL(url).catch((err) => pushLog(`admin window: ${err.message}`));
    adminWin.on('closed', () => {
      adminWin = null;
    });
  }

  function buildMenu() {
    const status = manager ? manager.status.api : 'stopped';
    const launchEnabled = isAutoStartEnabled();

    return Menu.buildFromTemplate([
      {
        label: `Server: ${status}`,
        enabled: false,
      },
      {
        label: localUrl(),
        enabled: false,
      },
      {
        label: `Version ${app.getVersion()}`,
        enabled: false,
      },
      ...(updates ? [updates.menuItem()] : []),
      { type: 'separator' },
      {
        label: 'Open RM Server',
        click: () => openAdminUi(),
      },
      {
        label: 'Failed requests',
        click: () => openAdminUi('requests?outcome=failed'),
      },
      { type: 'separator' },
      {
        label: 'Start',
        click: async () => {
          await manager.start();
          rebuildMenu();
        },
      },
      {
        label: 'Stop',
        click: async () => {
          await manager.stop();
          rebuildMenu();
        },
      },
      {
        label: 'Restart',
        click: async () => {
          await manager.restart();
          rebuildMenu();
        },
      },
      { type: 'separator' },
      {
        label: loginLabel(),
        type: 'checkbox',
        checked: launchEnabled,
        click: (item) => {
          setAutoStart(item.checked);
        },
      },
      {
        label: 'Show recent logs',
        click: () => {
          dialog.showMessageBox({
            type: 'info',
            title: 'RM Server logs',
            message: 'Recent logs',
            detail: logs.slice(-40).join('\n') || '(empty)',
          });
        },
      },
      {
        label: 'Open logs folder',
        click: () => shell.openPath(logFolder),
      },
      { type: 'separator' },
      {
        label: 'Quit',
        click: async () => {
          await shutdownAndQuit();
        },
      },
    ]);
  }

  function rebuildMenu() {
    if (!tray) return;
    tray.setContextMenu(buildMenu());
    const status = manager ? manager.status.api : 'stopped';
    tray.setToolTip(`RM Server — ${status}`);
  }

  async function shutdownAndQuit({ relaunch = false } = {}) {
    if (app.isQuitting) return;
    app.isQuitting = true;
    relaunching = relaunch;

    if (watchdogTimer) {
      clearInterval(watchdogTimer);
      watchdogTimer = null;
    }

    try {
      if (manager) await manager.stop();
    } catch (err) {
      pushLog(`shutdown error: ${err.message}`);
    }

    if (!relaunch) {
      setAlwaysOn(false);
    }

    if (relaunch) {
      app.relaunch();
    }
    app.quit();
  }

  async function boot() {
    configureApiStorage();
    const envFile = await loadEnv();
    if (!envFile) {
      pushLog('setup was closed without saving; quitting');
      app.isQuitting = true;
      app.quit();
      return;
    }
    pushLog(`Loaded env: ${envFile}`);
    pushLog(`APIs file: ${process.env.APIS_DATA_PATH}`);
    pushLog(`version ${app.getVersion()} starting`);

    if (process.platform === 'darwin' && app.dock) {
      app.dock.hide();
    }

    const port = Number(process.env.PORT || 5000);

    manager = new ProcessManager({
      port,
      onLog: pushLog,
      onStatus: () => rebuildMenu(),
      env: {
        APIS_DATA_PATH: process.env.APIS_DATA_PATH || '',
        APIS_SEED_PATH: process.env.APIS_SEED_PATH || '',
        PORT: String(port),
      },
    });

    tray = new Tray(iconImage());
    if (process.platform === 'darwin') {
      tray.setIgnoreDoubleClickEvents(true);
    }
    rebuildMenu();

    if (app.isPackaged) {
      setAlwaysOn(true);
      setAutoStart(true);
    }

    await manager.start();
    rebuildMenu();

    if (openedByUser) openAdminUi();

    const updater = createUpdater();
    updates = new Updates({
      updater,
      currentVersion: app.getVersion(),
      dataDir: stableDir,
      log: pushLog,
      onChange: rebuildMenu,
      notify: (title, body) => notify(title, body, 'system'),
      getHealth: () => manager.fetchHealth(),
      isWindowOpen: () => Boolean(adminWin && !adminWin.isDestroyed()),
      install: () => installUpdate(updater),
    });
    updates.start();
    rebuildMenu();

    let fails = 0;
    let checking = false;
    let checks = 0;
    watchdogTimer = setInterval(async () => {
      if (!manager?.wantRunning || manager.starting || checking || relaunching || app.isQuitting) return;
      checking = true;
      try {
        if (await manager.checkHealth()) {
          fails = 0;
          checks += 1;
          if (checks % 3 === 0) await checkAlerts();
          return;
        }
        fails += 1;
        pushLog(`watchdog: no answer from server (${fails}/${FAILS_BEFORE_RESTART})`);
        if (fails < FAILS_BEFORE_RESTART) return;
        fails = 0;
        await manager.restart();
        rebuildMenu();
      } finally {
        checking = false;
      }
    }, 10000);
  }

  app.on('second-instance', (_event, argv) => {
    // Startup / keepalive pings carry --hidden: stay up, do nothing.
    if (argv.includes('--hidden') || argv.includes('--keepalive')) return;
    // The user opened the app from its icon: show the window.
    if (manager) openAdminUi();
  });

  app.whenReady().then(boot);

  app.on('window-all-closed', (e) => {
    e.preventDefault();
  });

  app.on('before-quit', (e) => {
    if (!app.isQuitting) {
      e.preventDefault();
      shutdownAndQuit();
    }
  });

  process.on('SIGINT', () => shutdownAndQuit());
  process.on('SIGTERM', () => shutdownAndQuit());
  process.on('uncaughtException', (err) => {
    pushLog(`uncaughtException: ${err && err.stack ? err.stack : err}`);
    shutdownAndQuit({ relaunch: Date.now() - startedAt > 5000 });
  });
  process.on('unhandledRejection', (reason) => {
    pushLog(`unhandledRejection: ${reason && reason.stack ? reason.stack : reason}`);
  });
}
