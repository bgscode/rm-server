import { h, api, post, poll, pageHead, pageTop, num, bytes, duration, ago, action, toast, copy, confirmBox, dateTime, emptyState, download } from './lib.js';

/** Name in .env → label, unit, and how many of the unit in .env make one here */
const LIMITS = {
  MAX_CONCURRENT_QUERIES: ['Queries running at once', ''],
  MAX_QUERIES_PER_STORE: ['Queries at once on one store', ''],
  DB_POOL_MAX: ['SQL connections per store', ''],
  DB_REQUEST_TIMEOUT_MS: ['Query time limit', 'seconds', 1000],
  DB_CONNECTION_TIMEOUT_MS: ['Connect time limit', 'seconds', 1000],
  QUEUE_TIMEOUT_MS: ['Longest wait for a slot', 'seconds', 1000],
  CACHE_MAX_MB: ['Memory for cached answers', 'MB'],
  LOG_RETENTION_DAYS: ['Request history kept', 'days'],
};
const put = (path, body) => api(path, { method: 'PUT', body: JSON.stringify(body) });
const field = (label, input, help) => h('label', { class: 'field' }, h('span', null, label), input, help && h('small', null, help));

export default async function system(view, { signal, guard }) {
  const version = h('span', { class: 'quiet' });
  const vitals = h('section', { class: 'panel figures four', 'aria-label': 'Server now' });
  const address = h('section', { class: 'panel' });
  const server = h('section', { class: 'panel' });
  const daily = h('div', { class: 'stack' });
  const files = h('details', { class: 'panel fold' });
  const history = h('section', { class: 'panel' });
  const file = h('input', { type: 'file', accept: '.json,application/json', hidden: true, onchange: action(async () => {
    const picked = file.files[0];
    file.value = '';
    if (!picked) return;
    let json;
    try { json = JSON.parse(await picked.text()); } catch { throw new Error('This file is not a valid backup'); }
    const list = Array.isArray(json) ? json : json.apis;
    if (!Array.isArray(list)) throw new Error('This file has no APIs in it');
    if (!(await confirmBox('Load this backup?', `It has ${list.length} APIs. APIs with the same name are replaced; the old versions stay in the history below. Nothing is deleted.${json.keys?.length ? ` App keys in the file that are not on this computer come back too, also ones you deleted.` : ''}`, 'Load backup', false))) return;
    const r = await post('/import', { apis: list, keys: json.keys });
    toast(`${r.added} added, ${r.updated} replaced${r.keys ? `, ${r.keys} keys back` : ''}`);
    await loadHistory();
  }) });

  view.append(
    pageTop(pageHead('System', version)), vitals,
    h('div', { class: 'split even' }, address,
      h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Backup')),
        h('p', { class: 'quiet' }, 'Save all APIs to a file, or load them on another computer. Passwords are never in this file.'), daily,
        h('div', { class: 'actions' },
          h('button', { class: 'btn primary', onclick: action(async () => {
            const d = await api('/export');
            download(`rm-server-apis-${d.exportedAt.slice(0, 10)}.json`, JSON.stringify(d, null, 2), 'application/json');
          }) }, 'Download backup'),
          h('button', { class: 'btn', onclick: () => file.click() }, 'Load backup'), file))),
    server, history, files);

  const clearCache = action(async () => { await post('/cache/clear'); toast('Cache cleared'); await loadFacts(); });
  const figure = (label, value, note, extra) => h('div', { class: 'figure' }, h('span', null, label), h('strong', null, value), h('small', null, note), extra);
  const copyRow = (label, value, done) => h('li', null, h('div', null, h('span', { class: 'quiet' }, label), h('code', null, value)),
    h('button', { type: 'button', class: 'btn small', 'aria-label': `Copy ${label.toLowerCase()}`, onclick: () => copy(value, done) }, 'Copy'));

  let fixed = '';
  async function loadFacts() {
    const s = await api('/system', { signal });
    const looked = s.cache.hits + s.cache.misses;
    version.textContent = `Version ${s.version}`;
    vitals.replaceChildren(
      figure('Running for', duration(s.uptimeSec), 'since the last restart'),
      figure('Stores connected', num(s.pools.openPools), 'SQL connections open now'),
      figure('Memory used', bytes(s.memory.rss), `of ${bytes(s.memory.total)} on this computer`),
      figure('Answered from cache', looked ? `${Math.round((s.cache.hits / looked) * 100)}%` : '0%', `${num(s.cache.entries)} answers kept, ${bytes(s.cache.bytes)}`));

    // These rarely change; leaving them alone keeps focus and selected text in place.
    const key = JSON.stringify([s.addresses, s.port, s.paths, s.host, s.platform]);
    if (key === fixed) return;
    fixed = key;
    const url = (host) => `http://${host}:${s.port}`;
    address.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Address')),
      h('ul', { class: 'copy-list' }, copyRow('On this computer', url('localhost'), 'Address copied'),
        s.addresses.map((a) => copyRow('From other computers', url(a), 'Address copied'))));
    files.replaceChildren(h('summary', null, h('h2', null, 'Files and cache'), h('span', { class: 'quiet' }, `${s.host}, ${s.platform}`)),
      h('ul', { class: 'copy-list' }, copyRow('APIs file', s.paths.apis, 'Path copied'), copyRow('Logs folder', s.paths.logs, 'Path copied'),
        h('li', null, h('div', null, h('span', null, 'Cached answers'), h('span', { class: 'quiet' }, 'Clear them when a caller must see fresh data right now.')),
          h('button', { type: 'button', class: 'btn small', onclick: clearCache }, 'Clear cache'))));
  }
  async function loadHistory() {
    const { data } = await api('/history', { signal });
    history.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Changed and deleted APIs'), h('p', { class: 'quiet' }, 'The last 3 old versions of each API stay here, so a mistake can be undone.')), data.length
      ? h('div', { class: 'scroll short' }, h('table', null, h('tbody', null, data.map((v) => h('tr', null,
        h('td', null, h('strong', null, v.api.name)), h('td', null, h('span', { class: `tag ${v.action === 'deleted' ? 'gone' : ''}` }, v.action === 'deleted' ? 'Deleted' : 'Changed')), h('td', { class: 'quiet' }, dateTime(v.at)), h('td', null, v.by || ''),
        h('td', { class: 'n' }, h('button', { class: 'btn small', onclick: action(async () => {
          if (!(await confirmBox(`Bring back this version of ${v.api.name}?`, 'It goes live straight away. The current version stays in this list.', 'Bring back', false))) return;
          await post(`/history/${v.id}/restore`);
          toast(`${v.api.name} restored`);
          await loadHistory();
        }) }, 'Bring back')))))))
      : emptyState('No changes yet', 'Every time an API is changed or deleted, the old version is kept here.'));
  }
  let ownPort;
  function drawServer({ port, yonolightUrl, limits }) {
    ownPort = port;
    const text = (value, props) => h('input', { value: value ?? '', spellcheck: 'false', autocomplete: 'off', ...props });
    const secret = () => text('', { type: 'password', autocomplete: 'new-password', placeholder: 'Leave empty to keep it' });
    const f = { port: text(port, { type: 'number', min: 1, max: 65535, required: true }), yonolightUrl: text(yonolightUrl, { required: true }), mainKey: secret(), yonolightKey: secret() };
    const boxes = Object.fromEntries(limits.map((l) => {
      const per = LIMITS[l.name][2] || 1;
      return [l.name, text(l.value === '' ? '' : Number(l.value) / per, { type: 'number', min: Math.ceil(l.min / per), max: l.max / per, step: per > 1 ? 'any' : 1, placeholder: `${num(l.usual / per)} (usual)` })];
    }));
    const read = () => ({
      ...Object.fromEntries(Object.entries(f).map(([k, el]) => [k, el.value.trim()])),
      limits: Object.fromEntries(Object.entries(boxes).map(([k, el]) => [k, el.value === '' ? '' : String(Math.round(Number(el.value) * (LIMITS[k][2] || 1)))])),
    });
    const before = JSON.stringify(read());
    guard(() => JSON.stringify(read()) !== before);
    const save = h('button', { type: 'submit', class: 'btn primary' }, 'Save and restart');
    server.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Settings'), h('p', { class: 'quiet' }, 'Saving restarts the server. It is away for a few seconds.')),
      h('form', { class: 'stack', onsubmit: (e) => {
        e.preventDefault();
        action(async () => {
          const next = read();
          const portNow = Number(next.port);
          const risk = [portNow !== port && `Every app must call port ${portNow} instead of ${port}.`, next.mainKey && 'Apps that use the present main key stop working until they get the new one.'].filter(Boolean).join(' ');
          if (!(await confirmBox('Save and restart the server?', risk || 'Running requests are finished first. New ones fail for a few seconds.', 'Save and restart', Boolean(risk)))) return;
          save.disabled = true;
          try {
            await put('/settings/server', next);
          } catch (err) {
            save.disabled = false;
            throw err;
          }
          guard(null);
          save.textContent = 'Restarting…';
          await comeBack(portNow);
        })();
      } },
        h('div', { class: 'field-row' }, field('Port', f.port), field('Main API key', f.mainKey, 'The key your older apps use. Keys for single apps are on the Keys page.')),
        h('div', { class: 'field-row' }, field('Yonolight address', f.yonolightUrl), field('Yonolight key', f.yonolightKey)),
        h('details', { class: 'how' }, h('summary', null, 'Limits: how much work the server takes on at once'),
          h('p', { class: 'quiet' }, 'Leave a box empty for the usual value.'),
          h('div', { class: 'field-row even' }, Object.entries(boxes).map(([k, el]) => field(LIMITS[k][1] ? `${LIMITS[k][0]} (${LIMITS[k][1]})` : LIMITS[k][0], el)))),
        h('div', { class: 'actions' }, save)));
  }

  /** Wait for the restarted server, then open this page again, on the new port if it changed. */
  async function comeBack(port) {
    const url = new URL(location.href);
    if (port !== ownPort) url.port = port;
    await new Promise((r) => setTimeout(r, 1500));
    for (let i = 0; i < 60; i += 1) {
      const up = await fetch(`${url.origin}/health`, { cache: 'no-store' }).then((r) => r.json()).catch(() => null);
      // The old one may still be finishing its last requests.
      if (up && up.uptimeSec < i + 3) {
        if (port === ownPort) location.reload();
        else location.replace(url.href);
        return;
      }
      await new Promise((r) => setTimeout(r, 1000));
    }
    throw new Error('The server has not come back yet. Look at the tray icon on the server computer.');
  }

  function drawDaily({ backup: b, cloudFolders }) {
    const folder = h('input', { value: b.folder, list: 'cloud-folders', spellcheck: 'false', placeholder: 'None: only on this computer' });
    const on = h('input', { type: 'checkbox', role: 'switch', checked: b.enabled });
    const save = async () => {
      await put('/settings/backup', { enabled: on.checked, folder: folder.value.trim() });
      if (on.checked) await post('/settings/backup/run');
    };
    daily.replaceChildren(
      h('div', { class: 'actions' }, h('label', { class: 'switch' }, on, h('span', null, 'Back up every day by itself'))),
      field('Also save in this folder', folder, 'Choose a Google Drive folder of the server computer, so the backup survives if that computer breaks. It needs Google Drive for desktop.'),
      h('datalist', { id: 'cloud-folders' }, cloudFolders.map((c) => h('option', { value: c }))),
      h('p', { class: b.error ? 'form-error' : 'quiet', role: 'status' }, b.error ? `The last backup failed. ${b.error}` : `${b.doneAt ? `Last backup ${ago(b.doneAt)}. ` : ''}The last ${b.keepDays} days are kept; older ones are deleted by themselves.`),
      h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: action(async () => {
        try {
          await save();
          toast(on.checked ? 'Saved, and backed up now' : 'Saved');
        } finally {
          const now = await api('/settings', { signal });
          // Keep what was typed when the folder was refused.
          if (now.backup.folder === folder.value.trim()) drawDaily(now);
        }
      }) }, 'Save daily backup')),
      h('hr'));
  }
  async function loadSettings() {
    const d = await api('/settings', { signal });
    drawServer(d.server);
    drawDaily(d);
  }
  await Promise.all([loadFacts(), loadHistory(), loadSettings()]).catch((err) => signal.aborted || toast(err.message, true));
  poll(loadFacts, 10000, signal);
}
