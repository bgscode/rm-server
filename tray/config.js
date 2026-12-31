const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const dotenv = require('dotenv');

/**
 * Keys live in the user's data folder, never inside the installer. That keeps
 * them out of published updates and lets them survive every update.
 */
const REQUIRED = ['RM_API_KEY', 'YONOLIGHT_API_KEY'];
const DEFAULT_YONOLIGHT_URL = 'https://link.yonolight.com/api/connections';

function readEnv(file) {
  try {
    return dotenv.parse(fs.readFileSync(file));
  } catch {
    return null;
  }
}

const isComplete = (env) => Boolean(env) && REQUIRED.every((k) => (env[k] || '').trim());

/** Use the settings in the data folder; bring them over from an older install once. */
function findEnv(dataDir, legacyFiles) {
  const target = path.join(dataDir, '.env');
  if (isComplete(readEnv(target))) return target;
  for (const file of legacyFiles) {
    if (file === target || !isComplete(readEnv(file))) continue;
    fs.copyFileSync(file, target);
    fs.chmodSync(target, 0o600);
    return target;
  }
  return null;
}

function clean(value, label) {
  const text = String(value || '').trim();
  if (!text) throw new Error(`${label} is empty`);
  if (/[\r\n"'`\\#]/.test(text)) throw new Error(`${label} has a character that is not allowed`);
  return text;
}

/** Save the first-run form. */
function saveForm(dataDir, form) {
  const port = Number(form.port || 5000);
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('Port must be from 1 to 65535');
  const lines = [
    `PORT=${port}`,
    `RM_API_KEY="${clean(form.apiKey, 'API key')}"`,
    `YONOLIGHT_API_URL="${clean(form.yonolightUrl || DEFAULT_YONOLIGHT_URL, 'Yonolight address')}"`,
    `YONOLIGHT_API_KEY="${clean(form.yonolightKey, 'Yonolight key')}"`,
  ];
  fs.writeFileSync(path.join(dataDir, '.env'), `${lines.join('\n')}\n`, { mode: 0o600 });
}

/** Take settings from a .env file copied from another computer. */
function importFile(dataDir, file) {
  if (!isComplete(readEnv(file))) throw new Error(`This file must have ${REQUIRED.join(' and ')}`);
  fs.copyFileSync(file, path.join(dataDir, '.env'));
  fs.chmodSync(path.join(dataDir, '.env'), 0o600);
}

const newKey = () => crypto.randomBytes(24).toString('hex');

module.exports = { findEnv, saveForm, importFile, newKey, DEFAULT_YONOLIGHT_URL };
