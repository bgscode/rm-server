import { h, api, post, poll, pageHead, pageTop, segmented, num, ms, ago, badge, emptyState, action, toast, drawer } from './lib.js';

const STATE = { up: ['ok', 'Connected'], down: ['failed', 'Not connecting'], unknown: ['empty', 'Not used yet'] };

export default async function stores(view, { signal, go }) {
  let list = [];
  let loaded = '';
  let filter = '';
  let q = '';
  let year = '';
  let group = '';
  const testing = new Set();
  const grid = h('div', { class: 'store-grid' });
  const note = h('p', { class: 'quiet' });
  const progress = h('span', { class: 'quiet', role: 'status' });

  const yearOf = (s) => s.fiscalYear?.name || 'No year';
  const groupOf = (s) => s.group?.name || 'No group';
  const pick = (label, set) => h('select', { 'aria-label': label, onchange: (e) => { set(e.target.value); draw(); } });
  const years = pick('Financial year', (v) => (year = v));
  const groups = pick('Group', (v) => (group = v));
  /** Choices come from the stores themselves, so a new year or group shows up by itself. */
  function fill(select, all, of, value, order) {
    const counts = new Map();
    for (const s of list) counts.set(of(s), (counts.get(of(s)) || 0) + 1);
    if (value && !counts.has(value)) counts.set(value, 0);
    const names = [...counts.keys()].sort(order);
    const key = JSON.stringify([...counts]);
    if (select.dataset.key === key) return; // do not disturb an open list
    select.dataset.key = key;
    select.replaceChildren(h('option', { value: '' }, all), ...names.map((n) => h('option', { value: n }, `${n} (${num(counts.get(n))})`)));
    select.value = value;
  }
  const isLive = (n) => n.toLowerCase() === 'live';
  const isYear = (n) => /^\d/.test(n);
  // Live, then the newest year first, then the rest
  const yearOrder = (a, b) => isLive(b) - isLive(a) || isYear(b) - isYear(a) || (isYear(a) ? b.localeCompare(a) : a.localeCompare(b));

  const testOne = async (s) => {
    testing.add(s.id);
    draw();
    try {
      const r = await post(`/stores/${encodeURIComponent(s.id)}/test`, {}, { signal });
      s.health = r.health;
      s.result = r;
      return r;
    } finally {
      testing.delete(s.id);
      if (!signal.aborted) draw();
    }
  };

  view.append(pageTop(
    pageHead('Stores', progress,
      h('button', { class: 'btn', onclick: action(async () => {
        const r = await post('/stores/refresh');
        toast(`${num(r.count)} connections loaded${r.changed ? ', some details changed' : ', nothing changed'}`);
        await load();
      }) }, 'Refresh from Yonolight'),
      h('button', { class: 'btn primary', onclick: action(async () => {
        const queue = visible();
        const total = queue.length;
        let done = 0;
        let bad = 0;
        const worker = async () => {
          for (let s = queue.shift(); s && !signal.aborted; s = queue.shift()) {
            const r = await testOne(s);
            done += 1;
            if (!r.ok) bad += 1;
            progress.textContent = `Tested ${done} of ${total}`;
          }
        };
        await Promise.all(Array.from({ length: 5 }, worker));
        progress.textContent = '';
        toast(bad ? `${bad} of ${total} did not connect` : `All ${total} connected`, bad > 0);
      }) }, 'Test all shown')),
    h('div', { class: 'filters' },
      segmented([['', 'All'], ['down', 'Not connecting'], ['up', 'Connected'], ['unknown', 'Not used yet']], '', (v) => { filter = v; draw(); }, 'State'),
      years, groups,
      h('input', { type: 'search', placeholder: 'Store code, name, group or IP', 'aria-label': 'Search stores', oninput: (e) => { q = e.target.value.trim().toLowerCase(); draw(); } })),
    note), grid);

  const visible = () => list.filter((s) => (!filter || s.health.state === filter) &&
    (!year || yearOf(s) === year) && (!group || groupOf(s) === group) &&
    (!q || [s.label, s.name, s.store?.name, s.group?.name, s.vpnIp, s.staticIp, s.dbName, s.fiscalYear?.name].join(' ').toLowerCase().includes(q)));

  function details(s) {
    const row = (k, v) => v && h('div', null, h('dt', null, k), h('dd', null, v));
    drawer(`${s.label} ${s.store?.name || ''}`,
      h('div', { class: 'drawer-lead' }, badge(...STATE[s.health.state])),
      s.health.error && h('div', { class: 'callout failed' }, h('strong', null, 'Last connection error'), h('pre', null, s.health.error)),
      h('dl', { class: 'facts' }, row('Connection', s.name), row('Database', s.dbName), row('Fiscal year', s.fiscalYear?.name), row('Group', s.group?.name),
        row('VPN IP', s.vpnIp), row('Static IP', s.staticIp), row('Using now', s.health.host && (s.health.hostKind === 'vpn' ? 'VPN' : 'Static IP')),
        s.stats && row('Requests in 24 hours', num(s.stats.total)), s.stats && row('Failed in 24 hours', num(s.stats.failed)), s.stats && row('95% within', ms(s.stats.p95Ms)),
        s.stats?.last?.okAt && row('Last good answer', ago(s.stats.last.okAt)),
        s.result?.ok && row('SQL Server', s.result.server), s.result?.ok && row('SQL Server clock', s.result.clock), s.result?.ok && row('Test took', ms(s.result.totalMs))),
      h('button', { class: 'btn', onclick: () => { document.querySelector('dialog.drawer')?.close(); go(`requests?store=${encodeURIComponent(s.label)}`); } }, 'See its requests'));
  }

  function draw() {
    const rows = visible();
    note.textContent = `${rows.length < list.length ? `${num(rows.length)} of ${num(list.length)}` : num(list.length)} connections${loaded}`;
    rows.sort((a, b) => (b.health.state === 'down') - (a.health.state === 'down') || String(a.label).localeCompare(String(b.label), 'en', { numeric: true }));
    grid.replaceChildren(...(rows.length ? rows.map((s) => {
      const [kind, label] = STATE[s.health.state];
      return h('article', { class: `store ${kind}` },
        h('button', { type: 'button', class: 'store-main', onclick: () => details(s) },
          h('span', { class: 'store-code' }, s.label), h('span', { class: 'store-name' }, s.store?.name || s.name),
          s.fiscalYear?.name && s.fiscalYear.name.toLowerCase() !== 'live' && h('span', { class: 'quiet' }, `Year ${s.fiscalYear.name}`)),
        h('div', { class: 'store-state' }, badge(kind, label),
          h('span', { class: 'quiet' }, s.result?.ok ? ms(s.result.totalMs) : s.stats ? `${num(s.stats.total)} in 24 h` : '')),
        h('button', { type: 'button', class: 'btn small', disabled: testing.has(s.id), onclick: () => testOne(s).then((r) => r.ok || toast(r.error.detail || r.error.message, true), (e) => signal.aborted || toast(e.message, true)) }, testing.has(s.id) ? 'Testing' : 'Test'));
    }) : [emptyState('No stores match', 'Clear the search, or pick another state, year or group.')]));
  }

  async function load() {
    const d = await api('/stores', { signal });
    const results = new Map(list.map((s) => [s.id, s.result]));
    list = d.data.map((s) => ({ ...s, result: results.get(s.id) }));
    loaded = `, loaded from Yonolight ${ago(d.catalog.fetchedAt)}.`;
    fill(years, 'All years', yearOf, year, yearOrder);
    fill(groups, 'All groups', groupOf, group, (a, b) => a.localeCompare(b));
    if (!testing.size) draw();
  }
  await load().catch((err) => signal.aborted || grid.replaceChildren(emptyState(err.message, err.hint || 'Press “Refresh from Yonolight” to try again.')));
  poll(load, 10000, signal);
}
