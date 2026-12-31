import { h, api, post, poll, pageHead, segmented, num, ms, ago, duration, emptyState, action, toast, drawer } from './lib.js';

/** Order here is the order on the page: what needs work comes first. */
const STATES = [
  ['down', 'Offline'],
  ['up', 'Online'],
  ['unknown', 'Not checked'],
];
const LABEL = Object.fromEntries(STATES);
const CHECKS_AT_ONCE = 5;

const isLive = (s) => (s.fiscalYear?.name || '').trim().toLowerCase() === 'live';
const reason = (s) => (s.health.auth ? 'Login refused. Check the password in Yonolight.' : 'No connection. Check its internet and VPN.');
const lasted = (t) => duration((Date.now() - t) / 1000);
const byLabel = (a, b) => String(a.label).localeCompare(String(b.label), 'en', { numeric: true });

export default async function stores(view, { signal, go }) {
  let list = [];
  let scope = 'current';
  let state = '';
  let q = '';
  const checking = new Set();
  const board = h('div', { class: 'store-board', role: 'group', 'aria-label': 'Show by status' });
  const sections = h('div', { class: 'store-sections' });
  const note = h('p', { class: 'quiet' });
  const progress = h('span', { class: 'quiet', role: 'status' });

  const check = async (s) => {
    checking.add(s.id);
    draw();
    try {
      const r = await post(`/stores/${encodeURIComponent(s.id)}/test`, {}, { signal });
      // The list may have been reloaded while this was running.
      const now = list.find((x) => x.id === s.id) || s;
      for (const row of new Set([s, now])) Object.assign(row, { health: r.health, result: r });
      return r;
    } finally {
      checking.delete(s.id);
      if (!signal.aborted) draw();
    }
  };
  const checkOne = (s) => check(s).then(
    (r) => toast(r.ok ? `${s.label} is online` : r.error.detail || r.error.message, !r.ok),
    (e) => signal.aborted || toast(e.message, true));

  const checkAll = h('button', { class: 'btn primary', onclick: action(async () => {
    const queue = shown();
    const total = queue.length;
    let done = 0;
    let bad = 0;
    const worker = async () => {
      for (let s = queue.shift(); s && !signal.aborted; s = queue.shift()) {
        const r = await check(s);
        done += 1;
        if (!r.ok) bad += 1;
        progress.textContent = `Checked ${done} of ${total}`;
      }
    };
    try {
      await Promise.all(Array.from({ length: CHECKS_AT_ONCE }, worker));
    } finally {
      progress.textContent = '';
    }
    toast(bad ? `${bad} of ${total} are offline` : `All ${total} are online`, bad > 0);
  }) }, 'Check all');

  view.append(
    pageHead('Stores', progress,
      h('button', { class: 'btn', onclick: action(async () => {
        const r = await post('/stores/refresh');
        toast(`${num(r.count)} connections loaded${r.changed ? ', some details changed' : ', nothing changed'}`);
        await load();
      }) }, 'Refresh from Yonolight'),
      checkAll),
    board,
    h('div', { class: 'filters' },
      h('input', { type: 'search', placeholder: 'Search store code or IP', 'aria-label': 'Search stores', oninput: (e) => { q = e.target.value.trim().toLowerCase(); draw(); } }),
      segmented([['current', 'Current'], ['past', 'Past years'], ['all', 'All']], scope, (v) => { scope = v; draw(); }, 'Databases')),
    sections, note);

  /** A store with no Live database still counts as current, so it is never lost. */
  function inScope() {
    if (scope === 'all') return list;
    const live = new Set(list.filter(isLive).map((s) => s.label));
    return list.filter((s) => (isLive(s) || !live.has(s.label)) === (scope === 'current'));
  }
  const matching = () => inScope().filter((s) =>
    !q || [s.label, s.name, s.store?.name, s.group?.name, s.vpnIp, s.staticIp, s.dbName, s.fiscalYear?.name].join(' ').toLowerCase().includes(q));
  const shown = () => matching().filter((s) => !state || s.health.state === state);

  const status = (s) => h('span', { class: `store-status ${s.health.state}` }, h('i', { 'aria-hidden': 'true' }), LABEL[s.health.state]);

  function details(s) {
    const body = h('div', { class: 'store-details' });
    const row = (k, v) => v && h('div', null, h('dt', null, k), h('dd', null, v));
    const fill = () => {
      const { health, stats, result } = s;
      body.replaceChildren(...[
        h('div', { class: 'drawer-lead' }, status(s), health.state !== 'unknown' && health.since && h('span', { class: 'quiet' }, `for ${lasted(health.since)}`)),
        health.state === 'down' && h('div', { class: 'callout failed' }, h('strong', null, reason(s)), health.error && h('pre', null, health.error)),
        h('div', { class: 'actions' },
          h('button', { class: 'btn primary', onclick: async (e) => {
            Object.assign(e.currentTarget, { disabled: true, textContent: 'Checking…' });
            await checkOne(s);
            fill();
          } }, 'Check now'),
          h('button', { class: 'btn', onclick: () => { dlg.close(); go(`requests?store=${encodeURIComponent(s.label)}`); } }, 'See its requests')),
        h('dl', { class: 'facts' }, row('Connection', s.name), row('Database', s.dbName), row('Fiscal year', s.fiscalYear?.name), row('Group', s.group?.name),
          row('VPN IP', s.vpnIp), row('Static IP', s.staticIp), row('Using now', health.state === 'up' && health.host && (health.hostKind === 'vpn' ? 'VPN' : 'Static IP')),
          stats && row('Requests in 24 hours', num(stats.total)), stats && row('Failed in 24 hours', num(stats.failed)), stats && row('95% within', ms(stats.p95Ms)),
          stats?.last?.okAt && row('Last good answer', ago(stats.last.okAt)),
          result?.ok && row('SQL Server', result.server), result?.ok && row('SQL Server clock', result.clock), result?.ok && row('Check took', ms(result.totalMs))),
      ].filter(Boolean));
    };
    fill();
    const title = s.store?.name && s.store.name !== s.label ? `${s.label} ${s.store.name}` : s.label;
    const dlg = drawer(title, body);
  }

  function card(s, repeated) {
    const busy = checking.has(s.id);
    const { state: now, since } = s.health;
    // Say which database only when the store code alone does not settle it.
    const sub = !isLive(s) && s.fiscalYear?.name ? s.fiscalYear.name : repeated.has(s.label) ? s.name : '';
    const name = s.store?.name && s.store.name !== s.label ? s.store.name : '';
    return h('article', { class: `store-card ${now}` },
      h('button', { type: 'button', class: 'store-open', 'data-key': `open:${s.id}`, onclick: () => details(s) },
        h('span', { class: 'store-title' }, h('strong', null, s.label), (name || sub) && h('span', { class: 'quiet' }, [name, sub].filter(Boolean).join(', '))),
        status(s),
        now === 'down' && h('span', { class: 'store-why' }, reason(s), since && h('small', null, `Offline for ${lasted(since)}`))),
      now !== 'up' && h('button', { type: 'button', class: 'btn small', disabled: busy, 'data-key': `check:${s.id}`, 'aria-label': `Check ${s.label} ${sub}`.trim(), onclick: () => checkOne(s) },
        busy ? 'Checking…' : now === 'down' ? 'Check again' : 'Check'));
  }

  function draw() {
    // Redrawing must not throw a keyboard user back to the top of the page.
    const focused = view.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    const pool = matching();
    const count = (k) => pool.filter((s) => s.health.state === k).length;
    board.replaceChildren(...STATES.map(([k, label]) =>
      h('button', { type: 'button', class: `store-count ${k}${count(k) ? '' : ' none'}`, 'aria-pressed': String(state === k), 'data-key': `count:${k}`, onclick: () => { state = state === k ? '' : k; draw(); } },
        h('strong', null, num(count(k))), h('span', null, label))));

    const seen = new Set();
    const repeated = new Set();
    for (const s of pool.filter(isLive)) (seen.has(s.label) ? repeated : seen).add(s.label);
    const rows = shown().sort(byLabel);
    checkAll.textContent = q || state ? `Check these ${num(rows.length)}` : 'Check all';

    const blocks = STATES.map(([k, label]) => [k, label, rows.filter((s) => s.health.state === k)]).filter(([, , part]) => part.length);
    const outside = scope === 'current' ? list.filter((s) => s.health.state === 'down').length - inScope().filter((s) => s.health.state === 'down').length : 0;
    sections.replaceChildren(
      ...(outside ? [h('p', { class: 'store-outside' }, `${num(outside)} past-year ${outside === 1 ? 'database is' : 'databases are'} also offline. Open “Past years” to see ${outside === 1 ? 'it' : 'them'}.`)] : []),
      ...(blocks.length ? blocks.map(([k, label, part]) =>
        h('section', { 'aria-label': label },
          h('h2', null, label, h('span', { class: 'quiet' }, num(part.length))),
          h('div', { class: `store-cards ${k}` }, part.map((s) => card(s, repeated)))))
        : [state && !q ? emptyState(`No stores are ${LABEL[state].toLowerCase()}`, 'Press the same status above again to see every store.')
          : emptyState('No stores match', 'Clear the search or pick another status.')]));
    if (focused) [...view.querySelectorAll('[data-key]')].find((el) => el.dataset.key === focused)?.focus({ preventScroll: true });
  }

  async function load() {
    const d = await api('/stores', { signal });
    const results = new Map(list.map((s) => [s.id, s.result]));
    list = d.data.map((s) => ({ ...s, result: results.get(s.id) }));
    note.textContent = `${num(d.catalog.count)} connections, loaded from Yonolight ${ago(d.catalog.fetchedAt)}.`;
    if (!checking.size) draw();
  }
  await load().catch((err) => signal.aborted || sections.replaceChildren(emptyState(err.message, err.hint || 'Press “Refresh from Yonolight” to try again.')));
  poll(load, 10000, signal);
}
