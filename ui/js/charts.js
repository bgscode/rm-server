import { h, clock, num, ms, OUTCOMES, outcomeOf } from './lib.js';

let tip;
function showTip(target, lines) {
  if (!tip) document.body.append((tip = h('div', { class: 'tip', role: 'tooltip' })));
  tip.replaceChildren(...lines);
  tip.hidden = false;
  const r = target.getBoundingClientRect();
  const w = tip.offsetWidth;
  tip.style.left = `${Math.min(Math.max(8, r.left + r.width / 2 - w / 2), innerWidth - w - 8)}px`;
  const above = r.top - tip.offsetHeight - 8;
  tip.style.top = `${above > 8 ? above : r.bottom + 8}px`;
}
export const hideTip = () => tip && (tip.hidden = true);
const tipRow = (kind, label, value) =>
  h('div', { class: 'tip-row' }, kind && h('i', { class: `key ${kind}` }), h('span', null, label), h('b', null, value));

function niceMax(v, floor) {
  const max = Math.max(v, floor);
  const p = 10 ** Math.floor(Math.log10(max));
  return [1, 2, 4, 5, 10].map((m) => m * p).find((m) => m >= max);
}

/** The live roll: one bar per request, newest on the right. Taller means slower. */
export function liveRoll(records, onpick) {
  const list = [...records].reverse();
  const bars = list.map((r) => {
    const kind = outcomeOf(r);
    const height = Math.min(100, 12 + 24 * Math.log10(1 + r.ms / 8));
    const label = `${clock(r.t)} ${r.api || r.path}${r.store ? `, ${r.store}` : ''}: ${OUTCOMES[kind]}, ${ms(r.ms)}`;
    const btn = h('button', { type: 'button', class: `roll-bar ${kind}`, 'aria-label': label, onclick: () => onpick(r) },
      h('i', { style: `height:${height}%` }));
    const enter = () => showTip(btn, [
      h('strong', null, r.api || r.path),
      tipRow(kind, r.code && kind !== 'empty' ? r.code : OUTCOMES[kind], ms(r.ms)),
      h('div', { class: 'tip-foot' }, `${r.store ? `Store ${r.store}, ` : ''}${clock(r.t)}`),
    ]);
    btn.addEventListener('pointerenter', enter);
    btn.addEventListener('focus', enter);
    btn.addEventListener('pointerleave', hideTip);
    btn.addEventListener('blur', hideTip);
    return btn;
  });
  return h('div', { class: 'roll' }, bars);
}

const KINDS = ['ok', 'empty', 'rejected', 'failed'];
const PAD = { left: 44, right: 8, top: 8, bottom: 22 };

function frame(width, height, max, format) {
  const y = (v) => PAD.top + (height - PAD.top - PAD.bottom) * (1 - v / max);
  const grid = [0, 0.5, 1].map((f) =>
    h('g', null,
      h('line', { x1: PAD.left, x2: width - PAD.right, y1: y(max * f), y2: y(max * f), class: 'grid' }),
      h('text', { x: PAD.left - 8, y: y(max * f) + 4, 'text-anchor': 'end' }, format(max * f))));
  return { y, grid };
}
/** A point is a moment, or in the week graph some hours of a day. */
const HOUR = 3600000;
const weekday = (t) => new Date(t).toLocaleDateString('en-IN', { weekday: 'short', day: 'numeric', month: 'short' });
const when = (t, step) => (step > HOUR ? `${weekday(t)}, ${clock(t, false)} to ${clock(t + step, false)}` : clock(t, false));
const isMidnight = (t) => new Date(t).getHours() === 0;

function timeTicks(series, x, height, width, step) {
  if (step > HOUR) {
    const days = series.map((p, i) => [p, i]).filter(([p]) => isMidnight(p.t));
    // Every second day where there is no room for all
    const every = Math.ceil(days.length / Math.max(1, Math.floor(width / 80)));
    return days.filter((_, n) => n % every === 0).map(([p, i]) => h('text', { x: Math.min(x(i), width - 68), y: height - 5, 'text-anchor': 'start' }, weekday(p.t)));
  }
  const every = Math.max(1, Math.ceil(series.length / Math.max(2, Math.floor(width / 110))));
  return series.map((p, i) => i % every === 0 && i < series.length - every / 3 &&
    h('text', { x: x(i), y: height - 5, 'text-anchor': i ? 'middle' : 'start' }, clock(p.t, false)));
}

function chart(draw, label) {
  const box = h('div', { class: 'chart', role: 'img', 'aria-label': label });
  let last = 0;
  new ResizeObserver(([e]) => {
    const w = Math.floor(e.contentRect.width);
    if (w > 50 && w !== last) box.replaceChildren(draw((last = w)));
  }).observe(box);
  return box;
}

export function volumeChart(series, step) {
  return chart((width) => {
    const height = 190;
    const max = niceMax(Math.max(...series.map((p) => p.total)), 4);
    const { y, grid } = frame(width, height, max, (v) => num(v));
    const band = (width - PAD.left - PAD.right) / series.length;
    const bar = Math.max(1.5, Math.min(24, band - 2));
    const mid = (i) => PAD.left + band * (i + 0.5);
    const cols = series.map((p, i) => {
      let base = 0;
      const shown = KINDS.filter((k) => p[k]);
      const marks = shown.map((k, n) => {
        const y0 = y(base);
        base += p[k];
        const gap = n ? 2 : 0;
        const top = y(base);
        const hgt = Math.max(1, y0 - top - gap);
        const r = n === shown.length - 1 ? Math.min(4, bar / 2, hgt) : 0;
        const x = mid(i) - bar / 2;
        return h('path', { class: `fill ${k}`, d: `M${x} ${top + hgt}V${top + r}Q${x} ${top} ${x + r} ${top}H${x + bar - r}Q${x + bar} ${top} ${x + bar} ${top + r}V${top + hgt}Z` });
      });
      const hit = h('rect', { x: PAD.left + band * i, y: PAD.top, width: band, height: height - PAD.top - PAD.bottom, class: 'hit' });
      hit.addEventListener('pointerenter', () => showTip(hit, [
        h('strong', null, when(p.t, step)), ...KINDS.map((k) => tipRow(k, OUTCOMES[k], num(p[k]))),
      ]));
      hit.addEventListener('pointerleave', hideTip);
      return [marks, hit];
    });
    return h('svg', { width, height }, grid, timeTicks(series, mid, height, width, step), cols);
  }, 'Requests over time');
}

export function speedChart(series, step) {
  return chart((width) => {
    const height = 130;
    const max = niceMax(Math.max(...series.map((p) => p.p95Ms)), 100);
    const { y, grid } = frame(width, height, max, ms);
    const band = (width - PAD.left - PAD.right) / series.length;
    const mid = (i) => PAD.left + band * (i + 0.5);
    let pen = false;
    const d = series.map((p, i) => {
      if (!p.total) { pen = false; return ''; }
      const cmd = `${pen ? 'L' : 'M'}${mid(i)} ${y(p.p95Ms)}`;
      pen = true;
      return cmd;
    }).join('');
    const lone = series.map((p, i) => p.total && !series[i - 1]?.total && !series[i + 1]?.total &&
      h('circle', { cx: mid(i), cy: y(p.p95Ms), r: 3, class: 'dot' }));
    const cross = h('line', { y1: PAD.top, y2: height - PAD.bottom, class: 'cross', visibility: 'hidden' });
    const hits = series.map((p, i) => {
      const hit = h('rect', { x: PAD.left + band * i, y: PAD.top, width: band, height: height - PAD.top - PAD.bottom, class: 'hit' });
      hit.addEventListener('pointerenter', () => {
        cross.setAttribute('x1', mid(i));
        cross.setAttribute('x2', mid(i));
        cross.setAttribute('visibility', 'visible');
        showTip(hit, [h('strong', null, when(p.t, step)),
          p.total ? tipRow(null, '95% finished within', ms(p.p95Ms)) : h('span', null, 'No requests'),
          p.total && tipRow(null, 'Slowest', ms(p.maxMs))].filter(Boolean));
      });
      hit.addEventListener('pointerleave', () => { cross.setAttribute('visibility', 'hidden'); hideTip(); });
      return hit;
    });
    return h('svg', { width, height }, grid, timeTicks(series, mid, height, width, step), cross, h('path', { d, class: 'speed' }), lone, hits);
  }, 'Response time over time');
}

export const legend = () =>
  h('div', { class: 'legend' }, KINDS.map((k) => h('span', null, h('i', { class: `key ${k}` }), OUTCOMES[k])));

export function seriesTable(series, step) {
  const rows = series.filter((p) => p.total).reverse();
  return h('details', { class: 'as-table' }, h('summary', null, 'Show as table'),
    h('div', { class: 'scroll' }, h('table', null,
      h('thead', null, h('tr', null, h('th', null, 'Time'), KINDS.map((k) => h('th', { class: 'n' }, OUTCOMES[k])), h('th', { class: 'n' }, '95% within'), h('th', { class: 'n' }, 'Slowest'))),
      h('tbody', null, rows.map((p) => h('tr', null, h('td', null, when(p.t, step)), KINDS.map((k) => h('td', { class: 'n' }, num(p[k]))), h('td', { class: 'n' }, ms(p.p95Ms)), h('td', { class: 'n' }, ms(p.maxMs))))))));
}
