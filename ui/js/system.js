import { h, api, post, poll, pageHead, pageTop, num, bytes, duration, action, toast, copy, confirmBox, dateTime, emptyState, download } from './lib.js';

const LIMITS = [
  ['maxConcurrentQueries', 'MAX_CONCURRENT_QUERIES', 'Queries running at once'],
  ['maxQueriesPerStore', 'MAX_QUERIES_PER_STORE', 'Queries at once on one store'],
  ['dbPoolMax', 'DB_POOL_MAX', 'SQL connections per store'],
  ['dbRequestTimeoutMs', 'DB_REQUEST_TIMEOUT_MS', 'Query time limit', (v) => duration(v / 1000)],
  ['dbConnectTimeoutMs', 'DB_CONNECTION_TIMEOUT_MS', 'Connect time limit', (v) => duration(v / 1000)],
  ['queueTimeoutMs', 'QUEUE_TIMEOUT_MS', 'Longest wait for a slot', (v) => duration(v / 1000)],
  ['cacheMaxBytes', 'CACHE_MAX_MB', 'Memory for cached answers', bytes],
  ['logRetentionDays', 'LOG_RETENTION_DAYS', 'Request history kept', (v) => `${v} days`],
  ['workers', 'CLUSTER_WORKERS', 'Server processes'],
];

export default async function system(view, { signal }) {
  const version = h('span', { class: 'quiet' });
  const vitals = h('section', { class: 'panel figures four', 'aria-label': 'Server now' });
  const address = h('section', { class: 'panel' });
  const limits = h('details', { class: 'panel fold' });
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
    if (!(await confirmBox('Load this backup?', `It has ${list.length} APIs. APIs with the same name are replaced; the old versions stay in the history below. Nothing is deleted.`, 'Load backup', false))) return;
    const r = await post('/import', { apis: list });
    toast(`${r.added} added, ${r.updated} replaced`);
    await loadHistory();
  }) });

  view.append(
    pageTop(pageHead('System', version)), vitals,
    h('div', { class: 'split even' }, address,
      h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Backup')),
        h('p', { class: 'quiet' }, 'Save all APIs to a file, or load them on another computer. Passwords are never in this file.'),
        h('div', { class: 'actions' },
          h('button', { class: 'btn primary', onclick: action(async () => {
            const d = await api('/export');
            download(`rm-server-apis-${d.exportedAt.slice(0, 10)}.json`, JSON.stringify(d, null, 2), 'application/json');
          }) }, 'Download backup'),
          h('button', { class: 'btn', onclick: () => file.click() }, 'Load backup'), file))),
    history, limits, files);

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
    const key = JSON.stringify([s.addresses, s.port, s.paths, s.limits, s.host, s.platform]);
    if (key === fixed) return;
    fixed = key;
    const url = (host) => `http://${host}:${s.port}`;
    address.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Address')),
      h('ul', { class: 'copy-list' }, copyRow('On this computer', url('localhost'), 'Address copied'),
        s.addresses.map((a) => copyRow('From other computers', url(a), 'Address copied'))));
    limits.replaceChildren(h('summary', null, h('h2', null, 'Limits'), h('span', { class: 'quiet' }, 'How much work the server takes on at once')),
      h('p', { class: 'quiet' }, 'Change these in the .env file, then restart RM Server.'),
      h('div', { class: 'scroll' }, h('table', null, h('thead', null, h('tr', null, h('th', null, 'Limit'), h('th', null, 'Now'), h('th', null, 'Name in .env'))),
        h('tbody', null, LIMITS.map(([k, env, label, fmt]) => h('tr', null, h('td', null, label), h('td', null, h('strong', null, fmt ? fmt(s.limits[k]) : num(s.limits[k]))), h('td', null, h('code', null, env))))))));
    files.replaceChildren(h('summary', null, h('h2', null, 'Files and cache'), h('span', { class: 'quiet' }, `${s.host}, ${s.platform}`)),
      h('ul', { class: 'copy-list' }, copyRow('APIs file', s.paths.apis, 'Path copied'), copyRow('Logs folder', s.paths.logs, 'Path copied'),
        h('li', null, h('div', null, h('span', null, 'Cached answers'), h('span', { class: 'quiet' }, 'Clear them when a caller must see fresh data right now.')),
          h('button', { type: 'button', class: 'btn small', onclick: clearCache }, 'Clear cache'))));
  }
  async function loadHistory() {
    const { data } = await api('/history', { signal });
    history.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Changed and deleted APIs'), h('p', { class: 'quiet' }, 'Old versions stay here, so a mistake can be undone.')), data.length
      ? h('div', { class: 'scroll short' }, h('table', null, h('tbody', null, data.map((v) => h('tr', null,
        h('td', null, h('strong', null, v.api.name)), h('td', null, h('span', { class: `tag ${v.action === 'deleted' ? 'gone' : ''}` }, v.action === 'deleted' ? 'Deleted' : 'Changed')), h('td', { class: 'quiet' }, dateTime(v.at)),
        h('td', { class: 'n' }, h('button', { class: 'btn small', onclick: action(async () => {
          if (!(await confirmBox(`Bring back this version of ${v.api.name}?`, 'It goes live straight away. The current version stays in this list.', 'Bring back', false))) return;
          await post(`/history/${v.id}/restore`);
          toast(`${v.api.name} restored`);
          await loadHistory();
        }) }, 'Bring back')))))))
      : emptyState('No changes yet', 'Every time an API is changed or deleted, the old version is kept here.'));
  }
  await Promise.all([loadFacts(), loadHistory()]).catch((err) => signal.aborted || toast(err.message, true));
  poll(loadFacts, 10000, signal);
}
