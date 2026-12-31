import { h, api, poll, pageHead, pageTop, segmented, num, ms, pct, ago, badge, emptyState, action, post, toast, duration } from './lib.js';
import { liveRoll, volumeChart, speedChart, legend, seriesTable, hideTip } from './charts.js';
import { openRequest } from './requests.js';

let hours = 1;

const times = (n) => `${num(n)} ${n === 1 ? 'time' : 'times'}`;

export default async function overview(view, { signal, go }) {
  const board = h('section', { class: 'store-board four', 'aria-label': 'Right now' });
  const attention = h('section', { class: 'panel' });
  const roll = h('section', { class: 'panel' });
  const charts = h('div', { class: 'split even' });
  const table = h('section', { class: 'panel' });
  const password = h('div', { class: 'callout rejected', hidden: true }, h('strong', null, 'Set an admin password'),
    h('p', null, 'The main API key still opens these screens, so every app that has it could delete APIs.'),
    h('div', null, h('button', { type: 'button', class: 'btn small', onclick: () => go('keys') }, 'Set password')));
  const problem = h('p', { class: 'form-error', role: 'alert', hidden: true });
  view.append(
    pageTop(pageHead('Overview', segmented([[1, 'Last hour'], [6, '6 hours'], [24, '24 hours'], [168, '7 days']], hours, (v) => { hours = v; load().catch(fail); }, 'Time range'))),
    problem, password, board, attention, roll, charts, table);
  const fail = (err) => { problem.textContent = err.message; problem.hidden = false; };

  /** Redraw a part only when what it shows has changed, so focus and open tips survive. */
  const painted = new Map();
  function paint(el, data, make) {
    const key = JSON.stringify(data);
    if (painted.get(el) === key) return;
    painted.set(el, key);
    if (el === roll || el === charts) hideTip();
    const focused = el.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    el.replaceChildren(...make().filter(Boolean));
    if (focused) [...el.querySelectorAll('[data-key]')].find((x) => x.dataset.key === focused)?.focus({ preventScroll: true });
  }

  const tile = (kind, value, label, note, to) => h('button', { type: 'button', class: `store-count ${kind}`, 'data-key': label, onclick: () => go(to) },
    h('strong', null, value), h('span', null, label), h('small', null, note));
  const issue = (key, mark, title, text, small, button, onclick) => h('li', null,
    badge('failed', mark),
    h('div', null, h('strong', null, title), text && h('p', null, text), h('small', null, small)),
    h('button', { class: 'btn small', 'data-key': key, onclick: action(onclick) }, button));

  function storeIssue([store, dbs]) {
    const first = dbs[0];
    return issue(`store:${store}`, 'Offline', `Store ${store}${dbs.length > 1 ? `, ${dbs.length} databases` : ''}`,
      first.auth ? 'Login refused. Fix the username or password in Yonolight, then refresh the store list.' : 'No connection. Check that the store server is on and its internet or VPN is working.',
      `Offline for ${duration((Date.now() - Math.min(...dbs.map((d) => d.since))) / 1000)}`, 'Check again', async () => {
        const all = await Promise.all(dbs.map((d) => post(`/stores/${encodeURIComponent(d.id)}/test`)));
        const bad = all.find((r) => !r.ok);
        toast(bad ? bad.error.detail || bad.error.message : `${store} is online`, Boolean(bad));
        await load();
      });
  }

  async function load() {
    const asked = hours;
    const d = await api(`/overview?hours=${hours}`, { signal }).catch((err) => { if (!signal.aborted) fail(err); throw err; });
    if (asked !== hours) return;
    problem.hidden = true;
    password.hidden = d.passwordSet;
    const t = d.totals;
    const minute = Math.floor(Date.now() / 60000);

    const down = new Map();
    for (const s of d.storesDown) down.set(s.store, [...(down.get(s.store) || []), s]);
    // A store that is offline is already listed once; its failed requests say nothing new.
    const problems = d.problems.filter((p) => !/^STORE_(UNREACHABLE|LOGIN)/.test(p.code));

    paint(board, [t, down.size], () => [
      tile(down.size ? 'down' : 'none', num(down.size), down.size === 1 ? 'Store offline' : 'Stores offline', down.size ? 'See which ones' : 'None that were used or checked', 'stores'),
      tile(t.failed ? 'down' : 'none', num(t.failed), t.failed === 1 ? 'Request failed' : 'Requests failed', `${pct(t.failed, t.total)} of all requests`, 'requests?outcome=failed'),
      tile('', num(t.total), t.total === 1 ? 'Request' : 'Requests', `${num(t.rows)} rows sent`, 'requests'),
      tile('', ms(t.p50Ms), 'Usual time', `95% within ${ms(t.p95Ms)}`, 'requests'),
    ]);

    const issues = down.size + problems.length;
    paint(attention, [d.storesDown, problems, minute], () => (issues ? [
      h('div', { class: 'panel-head' }, h('h2', null, 'Needs attention'), h('span', { class: 'count bad' }, String(issues))),
      h('ul', { class: 'issues' }, [...down].map(storeIssue), problems.map((p) => issue(`problem:${p.lastId}`, 'Failed', p.message, p.hint,
        `${times(p.count)}, last ${ago(p.lastAt)}${p.stores.length ? `, ${/^\d+ stores$/.test(p.stores[0]) ? 'on' : 'store'} ${p.stores.slice(0, 4).join(', ')}` : ''}`, 'Details',
        async () => openRequest((await api(`/logs/${p.lastId}`)).data)))),
    ] : [h('p', { class: 'all-well' }, h('i', { 'aria-hidden': 'true' }), h('strong', null, 'Nothing needs attention'), h('span', { class: 'quiet' }, 'Failed requests and offline stores are listed here with the reason.'))]));

    const running = `${num(d.queries.active)} running now${d.queries.waiting ? `, ${num(d.queries.waiting)} waiting for a slot` : ''}`;
    paint(roll, [d.live[0]?.id, d.live.length, running], () => [
      h('div', { class: 'panel-head' }, h('h2', null, 'Live requests'), h('p', { class: d.queries.waiting ? 'warn' : 'quiet' }, running)),
      d.live.length ? liveRoll(d.live, openRequest) : emptyState('No requests yet', 'When an app calls one of your APIs, it shows up here within a few seconds.'),
      d.live.length > 0 && h('div', { class: 'roll-foot' }, h('p', { class: 'quiet' }, 'Each bar is one request, newest on the right. Taller is slower. Click one to see what happened.'), legend()),
    ]);

    if (!charts.querySelector('details[open]')) {
      paint(charts, d.series, () => [
        h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Requests over time')), volumeChart(d.series, d.stepMs), seriesTable(d.series, d.stepMs)),
        h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Response time'), h('p', { class: 'quiet' }, '95% finished within this')), speedChart(d.series, d.stepMs)),
      ]);
    }

    const open = (a) => go(`requests?api=${encodeURIComponent(a.name)}`);
    paint(table, [d.apis, t.cached, minute], () => [
      h('div', { class: 'panel-head' }, h('h2', null, 'APIs in use'), t.cached > 0 && h('p', { class: 'quiet' }, `${pct(t.cached, t.total)} of requests were answered from cache`)),
      d.apis.length ? h('div', { class: 'scroll' }, h('table', { class: 'rows' },
        h('thead', null, h('tr', null, h('th', null, 'API'), h('th', { class: 'n' }, 'Requests'), h('th', { class: 'n' }, 'Failed'), h('th', { class: 'n' }, 'No data'), h('th', { class: 'n' }, 'Usual'), h('th', { class: 'n' }, '95% within'), h('th', null, 'Last error'))),
        h('tbody', null, d.apis.map((a) => h('tr', { tabindex: 0, 'data-key': `api:${a.name}`, onclick: () => open(a), onkeydown: (e) => e.key === 'Enter' && open(a) },
          h('td', null, h('strong', null, a.name)), h('td', { class: 'n' }, num(a.total)),
          h('td', { class: 'n' }, a.failed ? badge('failed', num(a.failed)) : h('span', { class: 'quiet' }, '0')), h('td', { class: 'n' }, num(a.empty)),
          h('td', { class: 'n' }, ms(a.p50Ms)), h('td', { class: 'n' }, ms(a.p95Ms)),
          h('td', { class: 'quiet clip' }, a.last?.error ? `${a.last.error.message} (${ago(a.last.error.t)})` : ''))))))
        : emptyState('No API was called in this period', 'Pick a longer time range, or run one from the APIs page.'),
    ]);
  }
  await load().catch(() => {});
  poll(load, 4000, signal);
}
