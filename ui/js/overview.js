import { h, api, poll, pageHead, pageTop, segmented, num, ms, pct, ago, badge, emptyState, action, post, toast, duration } from './lib.js';
import { liveRoll, volumeChart, speedChart, legend, seriesTable, hideTip } from './charts.js';
import { openRequest } from './requests.js';

let hours = 1;

export default async function overview(view, { signal, go }) {
  const roll = h('section', { class: 'panel roll-panel' });
  const figures = h('section', { class: 'figures', 'aria-label': 'Totals' });
  const attention = h('section', { class: 'panel' });
  const charts = h('section', { class: 'panel' });
  const table = h('section', { class: 'panel' });
  const problem = h('p', { class: 'form-error', role: 'alert', hidden: true });
  view.append(
    pageTop(pageHead('Overview', segmented([[1, 'Last hour'], [6, '6 hours'], [24, '24 hours']], hours, (v) => { hours = v; load().catch(fail); }, 'Time range'))),
    problem, roll, figures, h('div', { class: 'split' }, charts, attention), table
  );
  const fail = (err) => { problem.textContent = err.message; problem.hidden = false; };

  let lastSeries = '';
  let lastRoll = '';
  async function load() {
    const asked = hours;
    const d = await api(`/overview?hours=${hours}`, { signal }).catch((err) => { if (!signal.aborted) fail(err); throw err; });
    if (asked !== hours) return;
    problem.hidden = true;
    const t = d.totals;

    const rollKey = d.live[0]?.id + d.live.length;
    if (rollKey !== lastRoll) {
      lastRoll = rollKey;
      hideTip();
      roll.replaceChildren(
        h('div', { class: 'panel-head' }, h('h2', null, 'Live requests'), h('p', { class: 'quiet' }, 'One bar is one request, newest on the right. Taller is slower. Click a bar to see what happened.')),
        d.live.length ? liveRoll(d.live, openRequest)
          : emptyState('No requests yet', 'When an app calls one of your APIs, it shows up here within a few seconds.'));
    }

    const figure = (label, value, note, tone) =>
      h('div', { class: `figure ${tone || ''}` }, h('span', null, label), h('strong', null, value), h('small', null, note));
    figures.replaceChildren(
      figure('Requests', num(t.total), `${num(t.rows)} rows sent`),
      figure('Failed', num(t.failed), `${pct(t.failed, t.total)} of requests`, t.failed ? 'bad' : ''),
      figure('Usual response', ms(t.p50Ms), `95% within ${ms(t.p95Ms)}`),
      figure('From cache', pct(t.cached, t.total), `${num(t.cached)} requests skipped SQL`),
      figure('Running now', num(d.queries.active), d.queries.waiting ? `${num(d.queries.waiting)} waiting for a slot` : `room for ${num(d.queries.max)}`, d.queries.waiting ? 'warn' : ''));

    const seriesKey = JSON.stringify(d.series);
    if (seriesKey !== lastSeries && !charts.querySelector('details[open]')) {
      lastSeries = seriesKey;
      hideTip();
      charts.replaceChildren(
        h('div', { class: 'panel-head' }, h('h2', null, 'Requests over time'), legend()),
        volumeChart(d.series),
        h('div', { class: 'panel-head' }, h('h2', null, 'Response time'), h('p', { class: 'quiet' }, '95% of requests finished within this time')),
        speedChart(d.series), seriesTable(d.series));
    }

    const issues = [
      ...d.storesDown.map((s) => h('li', null,
        h('div', null, h('strong', null, `Store ${s.store} is not connecting`),
          h('p', null, s.auth ? 'SQL login was refused. Fix the username or password in Yonolight, then refresh the store list.' : 'Check that the store server is on and its VPN or internet is working.'),
          h('small', null, `Down for ${duration((Date.now() - s.since) / 1000)}, tried ${s.fails} ${s.fails === 1 ? 'time' : 'times'}`)),
        h('button', { class: 'btn small', onclick: action(async () => {
          const r = await post(`/stores/${encodeURIComponent(s.id)}/test`);
          toast(r.ok ? `Store ${s.store} is connected` : r.error.detail || r.error.message, !r.ok);
          await load();
        }) }, 'Test now'))),
      ...d.problems.filter((p) => !/^STORE_(UNREACHABLE|LOGIN)/.test(p.code)).map((p) => h('li', null,
        h('div', null, h('strong', null, p.message), p.hint && h('p', null, p.hint),
          h('small', null, `${num(p.count)} ${p.count === 1 ? 'time' : 'times'}, last ${ago(p.lastAt)}${p.stores.length ? `, store ${p.stores.slice(0, 4).join(', ')}` : ''}`)),
        h('button', { class: 'btn small', onclick: action(async () => openRequest((await api(`/logs/${p.lastId}`)).data)) }, 'Details'))),
    ];
    attention.replaceChildren(
      h('div', { class: 'panel-head' }, h('h2', null, 'Needs attention'), issues.length ? h('span', { class: 'count bad' }, String(issues.length)) : null),
      issues.length ? h('ul', { class: 'issues' }, issues) : emptyState('Nothing is broken', 'Failed queries and stores that stop answering are listed here with the reason.'));

    table.replaceChildren(
      h('div', { class: 'panel-head' }, h('h2', null, 'APIs in use')),
      d.apis.length ? h('div', { class: 'scroll' }, h('table', { class: 'rows' },
        h('thead', null, h('tr', null, h('th', null, 'API'), h('th', { class: 'n' }, 'Requests'), h('th', { class: 'n' }, 'Failed'), h('th', { class: 'n' }, 'No data'), h('th', { class: 'n' }, 'Usual'), h('th', { class: 'n' }, '95% within'), h('th', null, 'Last error'))),
        h('tbody', null, d.apis.map((a) => h('tr', { tabindex: 0, onclick: () => go(`requests?api=${encodeURIComponent(a.name)}`), onkeydown: (e) => e.key === 'Enter' && go(`requests?api=${encodeURIComponent(a.name)}`) },
          h('td', null, h('strong', null, a.name)), h('td', { class: 'n' }, num(a.total)),
          h('td', { class: 'n' }, a.failed ? badge('failed', num(a.failed)) : '0'), h('td', { class: 'n' }, num(a.empty)),
          h('td', { class: 'n' }, ms(a.p50Ms)), h('td', { class: 'n' }, ms(a.p95Ms)),
          h('td', { class: 'quiet clip' }, a.last?.error ? `${a.last.error.message} (${ago(a.last.error.t)})` : '')))))) 
        : emptyState('No API was called in this period', 'Pick a longer time range, or run one from the APIs page.'));
  }
  await load().catch(() => {});
  poll(load, 4000, signal);
}
