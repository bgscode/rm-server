import { h, num } from './lib.js';

/** Year filter value: each store's Live database, or whatever it has when there is none. */
const CURRENT = 'current';

export const yearOf = (s) => s.fiscalYear?.name || 'No year';
export const groupOf = (s) => s.group?.name || 'No group';
const liveName = (n) => n.trim().toLowerCase() === 'live';
export const isLive = (s) => liveName(yearOf(s));
const isYear = (n) => /^\d/.test(n);
// Live, then the newest year first, then the rest
const yearOrder = (a, b) => liveName(b) - liveName(a) || isYear(b) - isYear(a) || (isYear(a) ? b.localeCompare(a) : a.localeCompare(b));
export const byLabel = (a, b) => String(a.label).localeCompare(String(b.label), 'en', { numeric: true });

/** Search box, financial year and group, with the rules for what they let through. */
export function storeFilter(onchange, year = CURRENT) {
  let group = '';
  let q = '';
  const pick = (label, set) => h('select', { 'aria-label': label, onchange: (e) => { set(e.target.value); onchange(); } });
  const years = pick('Financial year', (v) => (year = v));
  const groups = pick('Group', (v) => (group = v));
  const search = h('input', { type: 'search', placeholder: 'Search store code, name or IP', 'aria-label': 'Search stores', oninput: (e) => { q = e.target.value.trim().toLowerCase(); onchange(); } });

  /** Choices come from the stores themselves, so a new year or group shows up by itself. */
  function fill(select, list, first, of, value, order) {
    const counts = new Map();
    for (const s of list) counts.set(of(s), (counts.get(of(s)) || 0) + 1);
    if (value && value !== CURRENT && !counts.has(value)) counts.set(value, 0);
    const key = JSON.stringify([...counts]);
    if (select.dataset.key === key) return; // do not disturb an open list
    select.dataset.key = key;
    select.replaceChildren(...first.map(([v, text]) => h('option', { value: v }, text)),
      ...[...counts.keys()].sort(order).map((n) => h('option', { value: n }, `${n} (${num(counts.get(n))})`)));
    select.value = value;
  }

  const inGroup = (list) => list.filter((s) => !group || groupOf(s) === group);
  /** A store with no Live database still counts as current, so it is never lost. */
  function inYear(list) {
    const mine = inGroup(list);
    if (year !== CURRENT) return mine.filter((s) => !year || yearOf(s) === year);
    const live = new Set(mine.filter(isLive).map((s) => s.label));
    return mine.filter((s) => isLive(s) || !live.has(s.label));
  }
  const found = (list) => list.filter((s) =>
    !q || [s.label, s.name, s.store?.name, s.group?.name, s.vpnIp, s.staticIp, s.dbName, s.fiscalYear?.name].join(' ').toLowerCase().includes(q));

  return {
    controls: [search, years, groups],
    update(list) {
      fill(years, list, [[CURRENT, 'Current'], ['', 'All years']], yearOf, year, yearOrder);
      fill(groups, list, [['', 'All groups']], groupOf, group, (a, b) => a.localeCompare(b));
    },
    found,
    matching: (list) => found(inYear(list)),
    /** Stores that only the year setting is hiding */
    otherYears: (list) => {
      const seen = new Set(inYear(list));
      return year === CURRENT ? inGroup(list).filter((s) => !seen.has(s)) : [];
    },
    active: () => Boolean(q || group || year !== CURRENT),
  };
}
