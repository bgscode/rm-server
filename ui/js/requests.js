import { h, api, action, poll, pageHead, pageTop, num, ms, bytes, clock, badge, outcomeOf, emptyState, drawer, copy, segmented } from './lib.js';

/** Slower than this is worth a look. */
const SLOW_MS = 5000;
/** Rows on the screen */
const LIMIT = 300;

const fact = (label, value) => value != null && value !== '' && h('div', null, h('dt', null, label), h('dd', null, value));

export function openRequest(r) {
  const kind = outcomeOf(r);
  const steps = [['Waited for a slot', r.queueMs], ['Connected to store', r.connectMs], ['Ran SQL', r.sqlMs]].filter(([, v]) => v != null);
  drawer(r.api || r.path,
    h('div', { class: 'drawer-lead' }, badge(kind, r.code === 'CLIENT_CLOSED' && 'Caller left'), h('span', { class: 'quiet' }, `Status ${r.status}, ${ms(r.ms)}`)),
    kind !== 'ok' && kind !== 'empty' && h('div', { class: `callout ${kind}` },
      h('strong', null, r.message), r.detail && r.detail !== r.message && !String(r.message).includes(r.detail) && h('pre', null, r.detail),
      r.hint && h('p', null, r.hint)),
    r.stores?.failed > 0 && h('div', { class: 'callout rejected' }, h('strong', null, `${r.stores.failed} of ${r.stores.total} stores failed`),
      h('ul', null, r.stores.errors.map((e) => h('li', null, h('b', null, e.store), ` ${e.message}`))),
      r.stores.failed > r.stores.errors.length && h('p', { class: 'quiet' }, `and ${num(r.stores.failed - r.stores.errors.length)} more`)),
    h('dl', { class: 'facts' },
      fact('Time', `${new Date(r.t).toLocaleDateString('en-IN', { day: 'numeric', month: 'short' })}, ${clock(r.t)}`),
      fact('Store', r.store), fact('Fiscal year', r.fy), fact('Error code', r.code),
      fact('SQL error number', r.sql?.number), fact('SQL line', r.sql?.line),
      fact('Rows', r.rows != null ? num(r.rows) : null), fact('Size', r.bytes != null ? bytes(r.bytes) : null),
      fact('Answered from', r.cache ? 'Cache' : null), fact('Connected through', r.host && `${r.hostKind === 'vpn' ? 'VPN' : 'Static IP'} ${r.host}`),
      fact('Reconnected', r.retried ? 'Yes, the link dropped and was retried' : null),
      fact('App key', r.key), fact('Caller', r.ip), fact('Path', `${r.method} ${r.path}`), fact('Request ID', r.id)),
    steps.length > 0 && [h('h3', null, 'Where the time went'), h('ul', { class: 'steps' }, steps.map(([label, v]) =>
      h('li', null, h('span', null, label), h('i', { style: `--w:${Math.min(100, (v / Math.max(1, r.ms)) * 100)}%` }), h('b', null, ms(v)))))],
    r.params && Object.keys(r.params).length > 0 && [h('h3', null, 'Values sent'),
      h('dl', { class: 'facts' }, Object.entries(r.params).map(([k, v]) => fact(k, v)))],
    h('button', { class: 'btn', onclick: () => copy(JSON.stringify(r, null, 2), 'Details copied') }, 'Copy details'));
}

export default async function requests(view, { signal, query, go }) {
  const state = { outcome: query.get('outcome') || '', api: query.get('api') || '', store: query.get('store') || '', q: '', day: '' };
  let rows = [];
  const body = h('tbody');
  const wrap = h('div', { class: 'scroll tall' }, h('table', { class: 'rows' },
    h('thead', null, h('tr', null, ['Time', 'Result', 'Store', 'API', 'What happened'].map((t) => h('th', null, t)), h('th', { class: 'n' }, 'Rows'), h('th', { class: 'n' }, 'Took'))), body));
  const none = h('div');
  const note = h('p', { class: 'quiet', role: 'status' });
  const daySelect = h('select', { 'aria-label': 'Day', onchange: (e) => { state.day = e.target.value; load().catch(fail); } }, h('option', { value: '' }, 'Latest, live'));
  const clear = h('button', { type: 'button', class: 'btn quiet-btn', onclick: () => go('requests', true) }, 'Clear filters');
  const pip = (kind, label) => [h('i', { class: `pip ${kind}`, 'aria-hidden': 'true' }), label];
  const fail = (err) => signal.aborted || (note.textContent = err.message);
  const chosen = () => Object.entries(state).filter(([, v]) => v !== '');
  /** The server writes the file, so it has every request of the day and not only the rows shown here. */
  const csv = h('button', { class: 'btn', onclick: action(async () => {
    await api('/session'); // or a sign-in that has ended would be saved as the file
    h('a', { href: `/admin/logs.csv?${new URLSearchParams(chosen())}`, download: '' }).click();
  }) });
  let typing;
  const text = (key, label) => h('input', { type: 'search', placeholder: label, 'aria-label': label, value: state[key], oninput: (e) => {
    state[key] = e.target.value.trim();
    clearTimeout(typing);
    typing = setTimeout(() => load().catch(fail), 250);
  } });

  view.append(pageTop(
    pageHead('Requests', daySelect, csv),
    h('div', { class: 'filters' },
      segmented([['', 'All'], ['failed', pip('failed', 'Failed')], ['rejected', pip('rejected', 'Wrong request')], ['empty', pip('empty', 'No data')], ['ok', pip('ok', 'OK')]], state.outcome, (v) => { state.outcome = v; load().catch(fail); }, 'Result'),
      text('api', 'API name'), text('store', 'Store code'), text('q', 'Bill no, IP, request ID, error text'), clear)),
    h('section', { class: 'panel flush' }, wrap, none), note);

  let seq = 0;
  let shown = '';
  async function load() {
    const mine = (seq += 1);
    clear.hidden = !(state.outcome || state.api || state.store || state.q || state.day);
    const qs = new URLSearchParams([...chosen(), ['limit', LIMIT]]);
    csv.textContent = state.day ? 'Download this day as CSV' : 'Download today as CSV';
    const d = await api(`/logs?${qs}`, { signal });
    if (mine !== seq) return;
    if (daySelect.options.length !== d.days.length + 1) {
      daySelect.replaceChildren(h('option', { value: '' }, 'Latest, live'), ...d.days.map((x) => h('option', { value: x }, new Date(`${x}T00:00`).toLocaleDateString('en-IN', { weekday: 'short', day: 'numeric', month: 'short' }))));
      daySelect.value = state.day;
    }
    rows = d.data;
    const key = `${rows[0]?.id}${rows.length}${qs}`;
    if (key === shown) return;
    shown = key;
    body.replaceChildren(...rows.map((r) => {
      const kind = outcomeOf(r);
      const good = kind === 'ok' || kind === 'empty';
      return h('tr', { tabindex: 0, class: `req ${kind}`, onclick: () => openRequest(r), onkeydown: (e) => e.key === 'Enter' && openRequest(r) },
        h('td', { class: 'num quiet' }, clock(r.t)),
        h('td', null, badge(kind, r.code === 'CLIENT_CLOSED' && 'Caller left')),
        h('td', null, h('strong', null, r.store || '')), h('td', null, r.api || r.path),
        h('td', { class: `clip ${good ? 'sent' : 'req-why'}` }, good
          ? [r.stores?.failed > 0 && h('span', { class: 'warn' }, `${r.stores.failed} of ${r.stores.total} stores failed`), ...Object.entries(r.params || {}).filter(([k]) => k !== 'store').map(([k, v]) => h('span', null, `${k} `, h('b', null, String(v))))]
          : r.message),
        h('td', { class: 'n' }, r.rows != null ? num(r.rows) : ''),
        h('td', { class: `n${!r.cache && r.ms >= SLOW_MS ? ' slow' : ''}` }, r.cache ? 'Cache' : ms(r.ms)));
    }));
    wrap.hidden = !rows.length;
    none.replaceChildren(rows.length ? '' : emptyState('No requests match', state.outcome === 'failed' ? 'Nothing has failed with these filters.' : 'Clear a filter or pick another day.'));
    note.textContent = rows.length ? `${rows.length < LIMIT ? `Showing ${num(rows.length)}.` : `Showing the latest ${num(rows.length)}. The CSV has every request of the day that fits the filters.`} Click a row to see everything about it.` : '';
  }
  await load().catch(fail);
  poll(() => (state.day ? Promise.resolve() : load()), 4000, signal);
}
