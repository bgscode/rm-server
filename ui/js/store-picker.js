import { h, api, num, icon, emptyState } from './lib.js';
import { storeFilter, byLabel, yearOf, groupOf } from './store-filter.js';

const STATE = { up: 'Online', down: 'Offline', unknown: 'Not checked' };

/** Choose any number of connections, or some `from` a given list of ids. Resolves to their ids, or to null when cancelled. */
export function pickStores(selected, { from, title = 'Choose stores' } = {}) {
  return new Promise((resolve) => {
    let list = [];
    let answer = null;
    let onlyChosen = false;
    const chosen = new Set(selected);
    const rows = h('div', { class: 'pick-list' });
    const filter = storeFilter(draw, from ? '' : undefined);
    const all = h('input', { type: 'checkbox', disabled: true, onchange: () => { for (const s of shown()) all.checked ? chosen.add(s.id) : chosen.delete(s.id); draw(); } });
    const allText = h('span');
    const only = h('button', { type: 'button', class: 'btn small', onclick: () => { onlyChosen = !onlyChosen; draw(); } });
    const clear = h('button', { type: 'button', class: 'btn small', onclick: () => { chosen.clear(); onlyChosen = false; draw(); } }, 'Clear');
    const done = h('button', { type: 'button', class: 'btn primary', onclick: () => { answer = [...chosen]; dlg.close(); } });

    const shown = () => (onlyChosen ? filter.found(list).filter((s) => chosen.has(s.id)) : filter.matching(list));

    function count() {
      const now = shown();
      const on = now.filter((s) => chosen.has(s.id)).length;
      all.checked = now.length > 0 && on === now.length;
      all.indeterminate = on > 0 && on < now.length;
      all.disabled = !now.length;
      allText.textContent = `Select all ${num(now.length)} shown`;
      only.textContent = onlyChosen ? 'Show every store' : `Show chosen (${num(chosen.size)})`;
      only.disabled = !chosen.size && !onlyChosen;
      clear.disabled = !chosen.size;
      done.disabled = !chosen.size;
      done.textContent = chosen.size ? `Use ${num(chosen.size)} ${chosen.size === 1 ? 'store' : 'stores'}` : 'Choose a store';
    }
    function draw() {
      const now = shown();
      rows.replaceChildren(...(now.length ? now.map((s) => h('label', { class: 'pick' },
        h('input', { type: 'checkbox', checked: chosen.has(s.id), onchange: (e) => { e.target.checked ? chosen.add(s.id) : chosen.delete(s.id); count(); } }),
        h('strong', null, s.label), h('span', { class: 'quiet clip' }, s.name), h('span', { class: 'quiet' }, s.gone ? '' : yearOf(s)), h('span', { class: 'quiet clip' }, s.gone ? '' : groupOf(s)),
        h('span', { class: `store-status ${s.health.state}` }, h('i', { 'aria-hidden': 'true' }), s.gone ? 'No longer in Yonolight' : STATE[s.health.state])))
        : [emptyState('No stores match', 'Clear the search, or pick another year or group.')]));
      count();
    }

    const dlg = h('dialog', { class: 'picker', 'aria-label': title },
      h('header', null, h('h2', null, title), h('button', { type: 'button', class: 'btn icon-only', 'aria-label': 'Close', onclick: () => dlg.close() }, icon('close'))),
      h('div', { class: 'filters' }, filter.controls),
      h('div', { class: 'pick-bar' }, h('label', null, all, allText), h('div', { class: 'actions' }, only, clear)),
      rows,
      h('footer', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'), done));
    dlg.addEventListener('close', () => { dlg.remove(); resolve(answer); });
    document.body.append(dlg);
    count();
    rows.replaceChildren(h('p', { class: 'quiet blank', role: 'status' }, 'Loading stores…'));
    dlg.showModal();
    api('/stores').then((d) => {
      const known = new Set(d.data.map((s) => s.id));
      const gone = (from || selected).filter((id) => !known.has(id)).map((id) => ({ id, label: 'Removed store', name: id, gone: true, health: { state: 'unknown' } }));
      const offered = d.data.filter((s) => !from || from.includes(s.id)).sort(byLabel);
      list = [...gone, ...offered];
      filter.update(offered);
      draw();
    }).catch((err) => rows.replaceChildren(emptyState('Could not load the stores', err.message)));
  });
}
