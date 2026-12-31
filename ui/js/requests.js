import { h, api, poll, pageHead, pageTop, num, ms, bytes, clock, badge, outcomeOf, emptyState, drawer, copy, download, toCsv, segmented } from './lib.js';

const fact = (label, value) => value != null && value !== '' && h('div', null, h('dt', null, label), h('dd', null, value));

export function openRequest(r) {
  const kind = outcomeOf(r);
  const steps = [['Waited for a slot', r.queueMs], ['Connected to store', r.connectMs], ['Ran SQL', r.sqlMs]].filter(([, v]) => v != null);
  drawer(r.api || r.path,
    h('div', { class: 'drawer-lead' }, badge(kind, r.code === 'CLIENT_CLOSED' && 'Caller left'), h('span', { class: 'quiet' }, `Status ${r.status}, ${ms(r.ms)}`)),
    kind !== 'ok' && kind !== 'empty' && h('div', { class: `callout ${kind}` },
      h('strong', null, r.message), r.detail && r.detail !== r.message && !String(r.message).includes(r.detail) && h('pre', null, r.detail),
      r.hint && h('p', null, r.hint)),
    h('dl', { class: 'facts' },
      fact('Time', `${new Date(r.t).toLocaleDateString('en-IN', { day: 'numeric', month: 'short' })}, ${clock(r.t)}`),
      fact('Store', r.store), fact('Fiscal year', r.fy), fact('Error code', r.code),
      fact('SQL error number', r.sql?.number), fact('SQL line', r.sql?.line),
      fact('Rows', r.rows != null ? num(r.rows) : null), fact('Size', r.bytes != null ? bytes(r.bytes) : null),
      fact('Answered from', r.cache ? 'Cache' : null), fact('Connected through', r.host && `${r.hostKind === 'vpn' ? 'VPN' : 'Static IP'} ${r.host}`),
      fact('Reconnected', r.retried ? 'Yes, the link dropped and was retried' : null),
      fact('Caller', r.ip), fact('Path', `${r.method} ${r.path}`), fact('Request ID', r.id)),
    steps.length > 0 && [h('h3', null, 'Where the time went'), h('ul', { class: 'steps' }, steps.map(([label, v]) =>
      h('li', null, h('span', null, label), h('i', { style: `--w:${Math.min(100, (v / Math.max(1, r.ms)) * 100)}%` }), h('b', null, ms(v)))))],
    r.params && Object.keys(r.params).length > 0 && [h('h3', null, 'Values sent'),
      h('dl', { class: 'facts' }, Object.entries(r.params).map(([k, v]) => fact(k, v)))],
    h('button', { class: 'btn', onclick: () => copy(JSON.stringify(r, null, 2), 'Details copied') }, 'Copy details'));
}

export default async function requests(view, { signal, query }) {
  const state = { outcome: query.get('outcome') || '', api: query.get('api') || '', store: query.get('store') || '', q: '', day: '' };
  let rows = [];
  const body = h('tbody');
  const wrap = h('div', { class: 'scroll tall' }, h('table', { class: 'rows' },
    h('thead', null, h('tr', null, ['Time', 'API', 'Store', 'Result', 'What happened'].map((t) => h('th', null, t)), h('th', { class: 'n' }, 'Rows'), h('th', { class: 'n' }, 'Took'))), body));
  const none = h('div');
  const note = h('p', { class: 'quiet', role: 'status' });
  const daySelect = h('select', { 'aria-label': 'Day', onchange: (e) => { state.day = e.target.value; load().catch(fail); } }, h('option', { value: '' }, 'Live'));
  const fail = (err) => signal.aborted || (note.textContent = err.message);
  let typing;
  const text = (key, label) => h('input', { type: 'search', placeholder: label, 'aria-label': label, value: state[key], oninput: (e) => {
    state[key] = e.target.value.trim();
    clearTimeout(typing);
    typing = setTimeout(() => load().catch(fail), 250);
  } });

  view.append(pageTop(
    pageHead('Requests', daySelect, h('button', { class: 'btn', onclick: () => download(`requests-${state.day || 'live'}.csv`, toCsv(rows.map((r) => ({
      time: new Date(r.t).toLocaleString('en-IN'), api: r.api, store: r.store, status: r.status, code: r.code, message: r.message, detail: r.detail, rows: r.rows, ms: r.ms, params: r.params, ip: r.ip, request_id: r.id })))) }, 'Download CSV')),
    h('div', { class: 'filters' },
      segmented([['', 'All'], ['failed', 'Failed'], ['rejected', 'Wrong request'], ['empty', 'No data'], ['ok', 'OK']], state.outcome, (v) => { state.outcome = v; load().catch(fail); }, 'Result'),
      text('api', 'API name'), text('store', 'Store code'), text('q', 'Bill no, IP, request ID, error text'))),
    h('section', { class: 'panel flush' }, wrap, none), note);

  let seq = 0;
  let shown = '';
  async function load() {
    const mine = (seq += 1);
    const qs = new URLSearchParams(Object.entries({ ...state, limit: 300 }).filter(([, v]) => v !== ''));
    const d = await api(`/logs?${qs}`, { signal });
    if (mine !== seq) return;
    if (daySelect.options.length !== d.days.length + 1) {
      daySelect.replaceChildren(h('option', { value: '' }, 'Live'), ...d.days.map((x) => h('option', { value: x }, x)));
      daySelect.value = state.day;
    }
    rows = d.data;
    const key = `${rows[0]?.id}${rows.length}${qs}`;
    if (key === shown) return;
    shown = key;
    body.replaceChildren(...rows.map((r) => {
      const kind = outcomeOf(r);
      return h('tr', { tabindex: 0, onclick: () => openRequest(r), onkeydown: (e) => e.key === 'Enter' && openRequest(r) },
        h('td', { class: 'num' }, clock(r.t)), h('td', null, h('strong', null, r.api || r.path)), h('td', null, r.store || ''),
        h('td', null, badge(kind, r.code === 'CLIENT_CLOSED' && 'Caller left')),
        h('td', { class: 'quiet clip' }, kind === 'ok' || kind === 'empty' ? Object.entries(r.params || {}).filter(([k]) => k !== 'store').map(([k, v]) => `${k}=${v}`).join('  ') : r.message),
        h('td', { class: 'n' }, r.rows != null ? num(r.rows) : ''), h('td', { class: 'n' }, r.cache ? 'cache' : ms(r.ms)));
    }));
    wrap.hidden = !rows.length;
    none.replaceChildren(rows.length ? '' : emptyState('No requests match', state.outcome === 'failed' ? 'Nothing has failed with these filters.' : 'Clear a filter or pick another day.'));
    note.textContent = rows.length ? `Showing the latest ${num(rows.length)}. Click a row for the full story.` : '';
  }
  await load().catch(fail);
  poll(() => (state.day ? Promise.resolve() : load()), 4000, signal);
}
