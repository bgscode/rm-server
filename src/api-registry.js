const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const bus = require('./bus');
const { TYPES } = require('./params');

const RESERVED = new Set([
  'health',
  'admin',
  'api',
  'favicon.ico',
]);

function defaultDataPath() {
  if (process.env.APIS_DATA_PATH) {
    return process.env.APIS_DATA_PATH;
  }
  if (process.env.APPDATA) {
    return path.join(process.env.APPDATA, 'RM Server', 'apis.json');
  }
  return path.join(__dirname, '..', 'data', 'apis.json');
}

function seedPath() {
  if (process.env.APIS_SEED_PATH) {
    return process.env.APIS_SEED_PATH;
  }
  const candidates = [
    path.join(__dirname, '..', 'data', 'apis.seed.json'),
    path.join(process.resourcesPath || '', 'data', 'apis.seed.json'),
  ];
  return candidates.find((p) => p && fs.existsSync(p)) || candidates[0];
}

function normalizeName(name) {
  return (name || '')
    .toString()
    .trim()
    .toLowerCase()
    .replace(/\\/g, '/')
    .replace(/^\/+|\/+$/g, '')
    .replace(/\/+/g, '/')
    .replace(/[^a-z0-9/_-]/g, '-')
    .replace(/-+/g, '-');
}

function validateName(name) {
  const n = normalizeName(name);
  if (!n) return { ok: false, message: 'name is required' };
  if (n.length > 80) return { ok: false, message: 'name too long' };
  const first = n.split('/')[0];
  if (RESERVED.has(first) || RESERVED.has(n)) {
    return { ok: false, message: `name "${n}" is reserved` };
  }
  if (!/^[a-z0-9][a-z0-9/_-]*$/.test(n)) {
    return { ok: false, message: 'name must be slug like audit-item or matka/customer-info' };
  }
  return { ok: true, name: n };
}

function invalid(message) {
  const err = new Error(message);
  err.code = 'VALIDATION';
  return err;
}

function cleanParams(params) {
  if (!Array.isArray(params)) return [];
  const seen = new Set();
  return params.map((p) => {
    const name = String(p?.name || '').trim().replace(/^@/, '');
    if (!/^[A-Za-z_]\w*$/.test(name)) {
      throw invalid(`Parameter name "${name}" can only use letters, numbers and _`);
    }
    if (seen.has(name.toLowerCase())) throw invalid(`Parameter "${name}" is listed twice`);
    seen.add(name.toLowerCase());
    const type = TYPES.find((t) => t.toLowerCase() === String(p.type || 'string').toLowerCase());
    if (!type) throw invalid(`Parameter "${name}" has unknown type "${p.type}"`);
    return { ...p, name, type };
  });
}

function limit(value, max, label) {
  if (value == null || value === '' || Number(value) === 0) return undefined;
  const n = Number(value);
  if (!Number.isInteger(n) || n < 0 || n > max) {
    throw invalid(`${label} must be a whole number from 0 to ${max}`);
  }
  return n;
}

const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'];
/** What an API answers to when no request type was chosen for it. */
const DEFAULT_METHODS = ['GET', 'POST'];

/**
 * Request types this API is limited to; undefined means not limited.
 * Kept apart from the old `method` field, which always said GET and was never enforced.
 */
function cleanMethods(methods) {
  if (methods == null) return undefined;
  if (!Array.isArray(methods)) throw invalid('Request types must be a list like ["GET"]');
  const wanted = methods.map((m) => String(m).trim().toUpperCase());
  const unknown = wanted.find((m) => !METHODS.includes(m));
  if (unknown != null) throw invalid(`Unknown request type "${unknown}". Use ${METHODS.join(', ')}`);
  return wanted.length ? METHODS.filter((m) => wanted.includes(m)) : undefined;
}

/** "Sales / Bills/" → "Sales/Bills". A slash puts a folder inside another. */
function cleanFolder(folder) {
  const clean = String(folder || '').split('/').map((s) => s.trim()).filter(Boolean).join('/');
  if (clean.length > 120) throw invalid('Folder name is too long');
  return clean || undefined;
}

/** Without a chosen folder, matka/customer-info sits in "matka". */
const nameFolder = (api) => api.name.split('/').slice(0, -1).join('/');
const folderOf = (api) => cleanFolder(api.group) || nameFolder(api);
const inside = (folder, parent) => folder === parent || folder.startsWith(`${parent}/`);
const fail = (code, message) => Object.assign(new Error(message), { code });

/** Fields shared by create, update and import. */
function cleanOptions(input) {
  return {
    cacheSeconds: limit(input.cacheSeconds, 86400, 'Cache seconds'),
    timeoutMs: limit(input.timeoutMs, 600000, 'Time limit'),
    group: cleanFolder(input.group),
    methods: cleanMethods(input.methods),
  };
}

const HISTORY_LIMIT = 200;
const WATCH_MS = 2000;

class ApiRegistry {
  constructor() {
    this.filePath = defaultDataPath();
    this.setApis([]);
  }

  ensureLoaded() {
    if (this._loaded) return;
    this.load();
    this._loaded = true;
    // Pick up edits made by another worker or by hand in apis.json.
    bus.subscribe('registry', () => this.reloadIfChanged());
    setInterval(() => this.reloadIfChanged(), WATCH_MS).unref();
  }

  fileMtime() {
    try {
      return fs.statSync(this.filePath).mtimeMs;
    } catch {
      return 0;
    }
  }

  setApis(list) {
    this.apis = list;
    this.byName = new Map(list.map((a) => [a.name, a]));
  }

  reloadIfChanged() {
    const mtime = this.fileMtime();
    if (!mtime || mtime === this.mtime) return;
    this.mtime = mtime;
    const parsed = this.readApisFile(this.filePath);
    if (parsed) this.setApis(parsed);
  }

  load() {
    fs.mkdirSync(path.dirname(this.filePath), { recursive: true });

    if (!fs.existsSync(this.filePath)) {
      const seed = seedPath();
      if (fs.existsSync(seed)) {
        fs.copyFileSync(seed, this.filePath);
      } else {
        fs.writeFileSync(this.filePath, '[]\n', 'utf8');
      }
    }

    this.mtime = this.fileMtime();
    const parsed = this.readApisFile(this.filePath);
    if (parsed) {
      this.setApis(parsed);
      return;
    }

    const bakPath = `${this.filePath}.bak`;
    const fromBak = this.readApisFile(bakPath);
    if (fromBak) {
      console.error('apis.json unreadable — restored from backup');
      this.setApis(fromBak);
      try {
        fs.copyFileSync(bakPath, this.filePath);
      } catch (err) {
        console.error('Could not restore apis.json from backup:', err.message);
      }
      return;
    }

    console.error('Failed to read apis.json; leaving file on disk unchanged');
    this.setApis([]);
  }

  readApisFile(file) {
    try {
      if (!fs.existsSync(file)) return null;
      const raw = fs.readFileSync(file, 'utf8');
      const parsed = JSON.parse(raw);
      const list = Array.isArray(parsed) ? parsed : parsed.apis;
      return Array.isArray(list) ? list : null;
    } catch (err) {
      console.error(`Failed to read ${file}:`, err.message);
      return null;
    }
  }

  save() {
    fs.mkdirSync(path.dirname(this.filePath), { recursive: true });
    const json = `${JSON.stringify(this.apis, null, 2)}\n`;
    const tmp = `${this.filePath}.tmp`;
    const bak = `${this.filePath}.bak`;
    fs.writeFileSync(tmp, json, 'utf8');
    if (fs.existsSync(this.filePath)) {
      try {
        fs.copyFileSync(this.filePath, bak);
      } catch {
        // backup is best-effort
      }
    }
    try {
      fs.renameSync(tmp, this.filePath);
    } catch {
      fs.copyFileSync(tmp, this.filePath);
      try {
        fs.unlinkSync(tmp);
      } catch {
        // ignore
      }
    }
    this.mtime = this.fileMtime();
    this.setApis(this.apis);
    bus.publish('registry', 1);
  }

  list() {
    this.ensureLoaded();
    return this.apis.map((a) => ({ ...a }));
  }

  getById(id) {
    this.ensureLoaded();
    return this.apis.find((a) => a.id === id) || null;
  }

  /** Includes switched-off APIs, so callers can say why nothing ran. */
  findByName(name) {
    this.ensureLoaded();
    return this.byName.get(normalizeName(name)) || null;
  }

  checkName(name, exceptId) {
    const checked = validateName(name);
    if (!checked.ok) throw invalid(checked.message);
    if (this.apis.some((a) => a.name === checked.name && a.id !== exceptId)) {
      const err = new Error(`API already exists: ${checked.name}`);
      err.code = 'CONFLICT';
      throw err;
    }
    return checked.name;
  }

  build(input) {
    if (!(input.sql || '').toString().trim()) throw invalid('sql is required');
    const now = new Date().toISOString();
    return {
      id: crypto.randomUUID(),
      name: this.checkName(input.name),
      description: (input.description || '').toString().trim(),
      method: 'GET',
      enabled: input.enabled !== false,
      sql: input.sql.toString(),
      params: cleanParams(input.params),
      ...cleanOptions(input),
      createdAt: now,
      updatedAt: now,
    };
  }

  create(input) {
    this.ensureLoaded();
    this.reloadIfChanged();
    const api = this.build(input);
    this.apis.push(api);
    this.save();
    return { ...api };
  }

  indexOf(id) {
    this.ensureLoaded();
    this.reloadIfChanged();
    const idx = this.apis.findIndex((a) => a.id === id);
    if (idx < 0) {
      const err = new Error('API not found');
      err.code = 'NOT_FOUND';
      throw err;
    }
    return idx;
  }

  merged(current, input) {
    if (input.sql != null && !String(input.sql).trim()) throw invalid('sql is required');
    return {
      ...current,
      name: input.name != null ? this.checkName(input.name, current.id) : current.name,
      description:
        input.description != null ? String(input.description).trim() : current.description,
      enabled: input.enabled != null ? Boolean(input.enabled) : current.enabled,
      sql: input.sql != null ? String(input.sql) : current.sql,
      params: input.params != null ? cleanParams(input.params) : current.params,
      ...cleanOptions({ ...current, ...input }),
      updatedAt: new Date().toISOString(),
    };
  }

  update(id, input) {
    const idx = this.indexOf(id);
    const updated = this.merged(this.apis[idx], input);
    this.remember('changed', this.apis[idx]);
    this.apis[idx] = updated;
    this.save();
    return { ...updated };
  }

  remove(id) {
    const idx = this.indexOf(id);
    this.remember('deleted', this.apis[idx]);
    const [removed] = this.apis.splice(idx, 1);
    this.save();
    return removed;
  }

  foldersPath() {
    return this.filePath.replace(/\.json$/, '') + '.folders.json';
  }

  /** Folders made by hand, kept so that an empty one does not disappear. */
  folders() {
    try {
      const list = JSON.parse(fs.readFileSync(this.foldersPath(), 'utf8'));
      return Array.isArray(list) ? list.filter((f) => typeof f === 'string') : [];
    } catch {
      return [];
    }
  }

  saveFolders(list) {
    const tmp = `${this.foldersPath()}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify([...new Set(list)].sort(), null, 2));
    fs.renameSync(tmp, this.foldersPath());
  }

  createFolder(name) {
    this.ensureLoaded();
    this.reloadIfChanged();
    const folder = cleanFolder(name);
    if (!folder) throw invalid('Folder name is required');
    const made = this.folders();
    const lower = folder.toLowerCase();
    if ([...made, ...this.apis.map(folderOf)].some((f) => inside(f.toLowerCase(), lower))) {
      throw fail('CONFLICT', `Folder already exists: ${folder}`);
    }
    this.saveFolders([...made, folder]);
    return folder;
  }

  /** Rename or move a folder with everything inside it. An empty new name returns APIs to the folder in their name. */
  renameFolder(from, to) {
    this.ensureLoaded();
    this.reloadIfChanged();
    const source = cleanFolder(from);
    if (!source) throw invalid('Folder name is required');
    const target = cleanFolder(to) || '';
    const move = (folder) => cleanFolder(target + folder.slice(source.length));
    const made = this.folders();
    let moved = 0;
    const next = this.apis.map((api) => {
      const folder = folderOf(api);
      if (!inside(folder, source)) return api;
      moved += 1;
      const group = move(folder);
      return { ...api, group: group === nameFolder(api) ? undefined : group };
    });
    const madeHere = made.some((f) => inside(f, source));
    if (!moved && !madeHere) throw fail('NOT_FOUND', 'Folder not found');
    const nextMade = made.map((f) => (inside(f, source) ? move(f) : f)).filter(Boolean);
    if (moved) {
      this.apis = next;
      this.save();
    }
    if (madeHere) this.saveFolders(nextMade);
    return moved;
  }

  /** Only an empty folder can be deleted, so APIs are never lost with it. */
  removeFolder(name) {
    this.ensureLoaded();
    this.reloadIfChanged();
    const source = cleanFolder(name);
    if (!source) throw invalid('Folder name is required');
    const made = this.folders();
    if ([...made, ...this.apis.map(folderOf)].some((f) => f !== source && inside(f, source)) || this.apis.some((api) => folderOf(api) === source)) {
      throw fail('CONFLICT', `Folder ${source} is not empty`);
    }
    if (!made.includes(source)) throw fail('NOT_FOUND', 'Folder not found');
    // Keep the folder around it, which may only exist because of this one.
    const parent = source.split('/').slice(0, -1).join('/');
    this.saveFolders([...made.filter((f) => f !== source), parent].filter(Boolean));
  }

  /** Add new APIs and update same-named ones. Nothing is saved if any entry is invalid. */
  importAll(list) {
    this.ensureLoaded();
    this.reloadIfChanged();
    if (!Array.isArray(list) || !list.length) throw invalid('The file has no APIs in it');
    const before = [...this.apis];
    const result = { added: 0, updated: 0 };
    const replaced = [];
    try {
      for (const item of list) {
        const name = normalizeName(item?.name);
        const idx = this.apis.findIndex((a) => a.name === name);
        try {
          if (idx < 0) {
            this.apis.push(this.build(item || {}));
            result.added += 1;
          } else {
            replaced.push(this.apis[idx]);
            // Keys missing from the file mean "off", not "keep the old value".
            this.apis[idx] = this.merged(this.apis[idx], {
              cacheSeconds: null,
              timeoutMs: null,
              group: null,
              methods: null,
              ...item,
            });
            result.updated += 1;
          }
        } catch (err) {
          throw invalid(`"${name || 'unnamed'}": ${err.message}`);
        }
      }
    } catch (err) {
      this.apis = before;
      throw err;
    }
    this.remember('changed', ...replaced);
    this.save();
    return result;
  }

  historyPath() {
    return this.filePath.replace(/\.json$/, '') + '.history.json';
  }

  history() {
    try {
      const list = JSON.parse(fs.readFileSync(this.historyPath(), 'utf8'));
      return Array.isArray(list) ? list : [];
    } catch {
      return [];
    }
  }

  /** Keep the version that is about to be replaced. */
  remember(action, ...apis) {
    if (!apis.length) return;
    const at = new Date().toISOString();
    const rows = apis.map((api) => ({ id: crypto.randomUUID(), at, action, api: { ...api } }));
    try {
      const tmp = `${this.historyPath()}.tmp`;
      fs.writeFileSync(tmp, JSON.stringify([...rows, ...this.history()].slice(0, HISTORY_LIMIT)));
      fs.renameSync(tmp, this.historyPath());
    } catch (err) {
      console.error('Could not save API history:', err.message);
    }
  }

  restore(historyId) {
    const row = this.history().find((h) => h.id === historyId);
    if (!row) {
      const err = new Error('This version is no longer available');
      err.code = 'NOT_FOUND';
      throw err;
    }
    this.ensureLoaded();
    this.reloadIfChanged();
    if (this.apis.some((a) => a.id === row.api.id)) {
      return this.update(row.api.id, { cacheSeconds: null, timeoutMs: null, group: null, methods: null, ...row.api });
    }
    this.checkName(row.api.name);
    const api = { ...row.api, updatedAt: new Date().toISOString() };
    this.apis.push(api);
    this.save();
    return { ...api };
  }
}

const registry = new ApiRegistry();

module.exports = {
  registry,
  normalizeName,
  validateName,
  RESERVED,
  METHODS,
  DEFAULT_METHODS,
};
