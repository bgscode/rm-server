const { spawn } = require('child_process');
const { app } = require('electron');

const RUN_VALUE = 'RM Server';
const TASK_ONLOGON = 'RM Server';
const TASK_KEEPALIVE = 'RM Server Keepalive';

function hiddenArgs() {
  if (app.isPackaged) return ['--hidden'];
  return [require('path').join(__dirname, 'main.js'), '--hidden'];
}

function launchCommand(extraArgs = []) {
  const args = [...hiddenArgs(), ...extraArgs].map((a) => `"${a}"`).join(' ');
  return `"${process.execPath}" ${args}`.trim();
}

function runHidden(command, args) {
  try {
    const child = spawn(command, args, {
      windowsHide: true,
      stdio: 'ignore',
      detached: true,
    });
    child.unref();
  } catch {
    // ignore — login-item API is the fallback
  }
}

function electronLoginItem(enabled) {
  app.setLoginItemSettings({
    openAtLogin: enabled,
    openAsHidden: true,
    enabled,
    name: RUN_VALUE,
    path: process.execPath,
    args: hiddenArgs(),
  });
}

function enableWindowsKeepalive() {
  const cmd = launchCommand();
  runHidden('reg', [
    'add',
    'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
    '/v',
    RUN_VALUE,
    '/t',
    'REG_SZ',
    '/d',
    cmd,
    '/f',
  ]);
  runHidden('schtasks', [
    '/Create',
    '/F',
    '/RL',
    'LIMITED',
    '/SC',
    'ONLOGON',
    '/DELAY',
    '0000:20',
    '/TN',
    TASK_ONLOGON,
    '/TR',
    cmd,
  ]);
  runHidden('schtasks', [
    '/Create',
    '/F',
    '/RL',
    'LIMITED',
    '/SC',
    'MINUTE',
    '/MO',
    '5',
    '/TN',
    TASK_KEEPALIVE,
    '/TR',
    launchCommand(['--keepalive']),
  ]);
}

function disableWindowsKeepalive() {
  runHidden('reg', [
    'delete',
    'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
    '/v',
    RUN_VALUE,
    '/f',
  ]);
  runHidden('schtasks', ['/Delete', '/F', '/TN', TASK_ONLOGON]);
  runHidden('schtasks', ['/Delete', '/F', '/TN', TASK_KEEPALIVE]);
}

function setAutoStart(enabled) {
  electronLoginItem(enabled);
  if (process.platform !== 'win32') return;
  if (enabled) enableWindowsKeepalive();
  else disableWindowsKeepalive();
}

function isAutoStartEnabled() {
  try {
    return Boolean(app.getLoginItemSettings().openAtLogin);
  } catch {
    return false;
  }
}

module.exports = {
  setAutoStart,
  isAutoStartEnabled,
};
