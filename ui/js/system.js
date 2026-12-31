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
  const facts = h('section', { class: 'panel' });
  const limits = h('section', { class: 'panel' });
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
    pageTop(pageHead('System')), facts,
    h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Backup')),
      h('p', { class: 'quiet' }, 'Save all APIs to a file, or load them on another computer. Passwords are never in this file.'),
      h('div', { class: 'actions' },
        h('button', { class: 'btn primary', onclick: action(async () => {
          const d = await api('/export');
          download(`rm-server-apis-${d.exportedAt.slice(0, 10)}.json`, JSON.stringify(d, null, 2), 'application/json');
        }) }, 'Download backup'),
        h('button', { class: 'btn', onclick: () => file.click() }, 'Load backup'), file)),
    history, limits);

  async function loadFacts() {
    const s = await api('/system', { signal });
    const row = (k, v) => h('div', null, h('dt', null, k), h('dd', null, v));
    const urls = ['localhost', ...s.addresses].map((a) => `http://${a}:${s.port}`);
    const looked = s.cache.hits + s.cache.misses;
    facts.replaceChildren(
      h('div', { class: 'panel-head' }, h('h2', null, `RM Server ${s.version}`),
        h('button', { class: 'btn small', onclick: action(async () => { await post('/cache/clear'); toast('Cache cleared'); await loadFacts(); }) }, 'Clear cache')),
      h('dl', { class: 'facts wide' },
        row('Running for', duration(s.uptimeSec)), row('Computer', `${s.host}, ${s.platform}`),
        row('Memory used', `${bytes(s.memory.rss)} of ${bytes(s.memory.total)}`),
        row('SQL connections', `${num(s.pools.openPools)} stores open`),
        row('Cached answers', `${num(s.cache.entries)}, ${bytes(s.cache.bytes)}${looked ? `, used ${Math.round((s.cache.hits / looked) * 100)}% of the time` : ''}`),
        row('Address', urls.map((u) => h('button', { class: 'copy-code', title: 'Copy', onclick: () => copy(u, 'Address copied') }, u))),
        row('APIs file', h('code', null, s.paths.apis)), row('Logs folder', h('code', null, s.paths.logs))));
    if (!limits.childElementCount) {
      limits.append(h('div', { class: 'panel-head' }, h('h2', null, 'Limits'), h('p', { class: 'quiet' }, 'Change these in the .env file, then restart RM Server.')),
        h('div', { class: 'scroll' }, h('table', null, h('thead', null, h('tr', null, h('th', null, 'Limit'), h('th', null, 'Now'), h('th', null, 'Name in .env'))),
          h('tbody', null, LIMITS.map(([key, env, label, fmt]) => h('tr', null, h('td', null, label), h('td', null, fmt ? fmt(s.limits[key]) : num(s.limits[key])), h('td', null, h('code', null, env))))))));
    }
  }
  async function loadHistory() {
    const { data } = await api('/history', { signal });
    history.replaceChildren(h('div', { class: 'panel-head' }, h('h2', null, 'Changed and deleted APIs')), data.length
      ? h('div', { class: 'scroll short' }, h('table', null, h('tbody', null, data.map((v) => h('tr', null,
        h('td', null, h('strong', null, v.api.name)), h('td', null, v.action === 'deleted' ? 'Deleted' : 'Changed'), h('td', { class: 'quiet' }, dateTime(v.at)),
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
