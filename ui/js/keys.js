import { h, icon, api, post, pageHead, pageTop, num, action, toast, copy, confirmBox, dateTime, emptyState } from './lib.js';

const change = (key, body) => api(`/keys/${key.id}`, { method: 'PUT', body: JSON.stringify(body) });
const count = (n, one, many = `${one}s`) => `${num(n)} ${n === 1 ? one : many}`;
const names = (list, most = 5) => list.slice(0, most).map((a) => a.name).join(', ') + (list.length > most ? ` and ${num(list.length - most)} more` : '');

/** Keys are shown once: only their hashes are kept. */
export function showKeys(keys) {
  return new Promise((resolve) => {
    const one = keys.length === 1;
    const dlg = h('dialog', { class: 'confirm wide' },
      h('h2', null, one ? `Key for ${keys[0].name}` : 'Your new keys'),
      h('p', null, `Copy ${one ? 'it' : 'them'} now. For safety ${one ? 'it is' : 'they are'} not shown again. If a key gets lost, use “New key text”.`),
      h('ul', { class: 'copy-list' }, keys.map((k) => h('li', null, h('div', null, !one && h('strong', null, k.name), h('code', { class: 'secret' }, k.key)),
        h('button', { type: 'button', class: 'btn primary', 'aria-label': `Copy the key for ${k.name}`, onclick: () => copy(k.key, 'Key copied') }, 'Copy')))),
      h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Done')));
    // Escape must not lose a key that was not copied yet.
    dlg.addEventListener('cancel', (e) => e.preventDefault());
    dlg.addEventListener('close', () => { dlg.remove(); resolve(); });
    document.body.append(dlg);
    dlg.showModal();
  });
}

/** Name a key and tick its APIs. `save` gets both; the dialog stays open when it returns false or fails. */
function keyDialog({ key, apis, save, signal }) {
  const chosen = new Set(key?.apis);
  const known = new Set(apis.map((a) => a.id));
  const total = () => [...chosen].filter((id) => known.has(id)).length;
  const name = h('input', { value: key?.name || '', maxlength: 60, required: true, placeholder: 'Who will use it, like Billing app', autocomplete: 'off' });
  const search = h('input', { type: 'search', placeholder: 'Search APIs', 'aria-label': 'Search APIs', oninput: () => draw(), onkeydown: (e) => e.key === 'Enter' && e.preventDefault() });
  const all = h('input', { type: 'checkbox', onchange: () => { for (const a of shown()) all.checked ? chosen.add(a.id) : chosen.delete(a.id); draw(); } });
  const allText = h('span');
  const chosenText = h('span', { class: 'quiet', role: 'status' });
  const rows = h('div', { class: 'pick-list' });
  const done = h('button', { type: 'submit', class: 'btn primary' }, key ? 'Save' : 'Create key');
  const shown = () => {
    const q = search.value.trim().toLowerCase();
    return apis.filter((a) => !q || `${a.name} ${a.description || ''} ${a.group || ''}`.toLowerCase().includes(q));
  };
  function tally() {
    const now = shown();
    const on = now.filter((a) => chosen.has(a.id)).length;
    all.checked = now.length > 0 && on === now.length;
    all.indeterminate = on > 0 && on < now.length;
    all.disabled = !now.length;
    allText.textContent = search.value.trim() ? `Select all ${num(now.length)} shown` : 'Select all APIs';
    chosenText.textContent = total() ? `${count(total(), 'API')} chosen` : 'Choose at least one API';
    done.disabled = !total();
  }
  function draw() {
    const now = shown();
    rows.replaceChildren(...(now.length ? now.map((a) => h('label', { class: 'pick api-pick' },
      h('input', { type: 'checkbox', checked: chosen.has(a.id), onchange: (e) => { e.target.checked ? chosen.add(a.id) : chosen.delete(a.id); tally(); } }),
      h('span', null, h('strong', null, a.name), a.description && h('small', { class: 'quiet' }, a.description)),
      !a.enabled && h('span', { class: 'tag' }, 'Switched off')))
      : [emptyState(apis.length ? 'No match' : 'No APIs yet', apis.length ? 'Try another word.' : 'Create an API first, then give it a key.')]));
    tally();
  }
  const dlg = h('dialog', { class: 'picker key-dialog', 'aria-label': key ? `Edit ${key.name}` : 'New key' },
    h('header', null, h('h2', null, key ? 'Edit key' : 'New key'), h('button', { type: 'button', class: 'btn icon-only', 'aria-label': 'Close', onclick: () => dlg.close() }, icon('close'))),
    h('form', { onsubmit: (e) => {
      e.preventDefault();
      if (done.disabled) return;
      done.disabled = true;
      action(async () => { if ((await save(name.value.trim(), [...chosen])) !== false) dlg.close(); })().finally(tally);
    } },
      h('div', { class: 'key-fields' }, h('label', { class: 'field' }, h('span', null, 'Name'), name),
        h('div', { class: 'field' }, h('span', null, 'APIs this key can call'), search)),
      h('div', { class: 'pick-bar' }, h('label', null, all, allText), chosenText),
      rows,
      h('footer', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'), done)));
  const leave = () => dlg.close();
  signal.addEventListener('abort', leave);
  dlg.addEventListener('close', () => { signal.removeEventListener('abort', leave); dlg.remove(); });
  document.body.append(dlg);
  draw();
  dlg.showModal();
  (key ? search : name).focus();
}

export default async function keysPage(view, { signal, go }) {
  let keys = [];
  let apis = [];
  const byId = () => new Map(apis.map((a) => [a.id, a]));
  /** APIs that no key but `except` belongs to: the API key from the setup calls them. */
  const open = (except) => apis.filter((a) => !keys.some((k) => k.id !== except && k.apis.includes(a.id)));
  const create = h('button', { type: 'button', class: 'btn primary', onclick: () => edit() }, icon('plus'), 'New key');
  const setup = h('section', { class: 'panel setup-key' });
  const list = h('section', { class: 'panel' });
  view.append(pageTop(pageHead('API keys', create)), list, setup);

  async function load() {
    const [k, a] = await Promise.all([api('/keys', { signal }), api('/apis', { signal })]);
    keys = k.data;
    apis = a.data.sort((x, y) => x.name.localeCompare(y.name));
    draw();
  }

  /** Say which APIs change over from or to the API key from the setup. True when it is fine to go on. */
  async function agreed(key, chosen, yes) {
    const free = open(key?.id);
    const closes = free.filter((a) => chosen.includes(a.id) && !key?.apis.includes(a.id));
    const opens = free.filter((a) => key?.apis.includes(a.id) && !chosen.includes(a.id));
    if (!closes.length && !opens.length) return true;
    const text = [closes.length && `The API key from the setup stops working for ${names(closes)}. Apps that call ${closes.length === 1 ? 'it' : 'them'} with that key must get this one.`,
      opens.length && `No key is left for ${names(opens)}, so the API key from the setup works there again.`].filter(Boolean).join(' ');
    return confirmBox('Change who can call these APIs?', text, yes, false);
  }

  function edit(key) {
    keyDialog({ key, apis, signal, save: async (name, chosen) => {
      if (!(await agreed(key, chosen, key ? 'Save' : 'Create key'))) return false;
      if (key) {
        await change(key, { name, apis: chosen });
        toast(`${name} saved`);
        await load();
        return true;
      }
      const r = await post('/keys', { name, apis: chosen });
      // The key exists now, so its text must be shown whatever happens to the list.
      await showKeys([{ name: r.data.name, key: r.key }]);
      load().catch((err) => signal.aborted || toast(err.message, true));
      return true;
    } });
  }

  function row(k) {
    const known = byId();
    const mine = k.apis.map((id) => known.get(id)).filter(Boolean).sort((a, b) => a.name.localeCompare(b.name));
    const button = (label, onclick, more = '') => h('button', { type: 'button', class: `btn small ${more}`, 'aria-label': `${label}: ${k.name}`, onclick }, label);
    return h('li', { class: k.enabled ? null : 'off' },
      h('div', { class: 'key-who' }, h('strong', null, k.name), h('span', { class: 'quiet' }, `Ends in ${k.tail}, made ${dateTime(k.createdAt)}`)),
      h('div', { class: 'key-apis' }, h('span', { class: 'quiet' }, mine.length ? `${mine.length === apis.length ? 'All ' : ''}${count(mine.length, 'API')}` : 'No APIs'),
        h('div', null, mine.slice(0, 4).map((a) => h('a', { class: 'tag', href: `#/apis/${a.id}` }, a.name)),
          mine.length > 4 && h('button', { type: 'button', class: 'tag', onclick: () => edit(k) }, `+${num(mine.length - 4)} more`))),
      h('div', { class: 'actions' },
        h('label', { class: 'switch' }, h('input', { type: 'checkbox', role: 'switch', checked: k.enabled, 'aria-label': `${k.name} works`, onchange: action(async (e) => {
          const enabled = e.target.checked;
          try {
            await change(k, { enabled });
            toast(`${k.name} is ${enabled ? 'on' : 'off'}`);
          } finally {
            await load();
          }
        }) }), h('span', null, k.enabled ? 'On' : 'Off')),
        button('Edit', () => edit(k)),
        button('New key text', action(async () => {
          if (!(await confirmBox(`New key text for ${k.name}?`, 'The present text stops working straight away, for all its APIs.', 'Make new text'))) return;
          const r = await post(`/keys/${k.id}/renew`);
          await showKeys([{ name: k.name, key: r.key }]);
          await load();
        })),
        button('Delete', action(async () => {
          const opens = open(k.id).filter((a) => k.apis.includes(a.id));
          if (!(await confirmBox(`Delete the key ${k.name}?`, `Whoever uses it can no longer call ${mine.length ? names(mine) : 'any API'}.${opens.length ? ` No key is left for ${names(opens)}, so the API key from the setup works there again.` : ''}`, 'Delete key'))) return;
          await api(`/keys/${k.id}`, { method: 'DELETE' });
          toast(`${k.name} deleted`);
          await load();
        }), 'danger-text')));
  }

  function draw() {
    const free = open();
    list.replaceChildren(keys.length
      ? h('ul', { class: 'keys' }, [...keys].sort((a, b) => a.name.localeCompare(b.name)).map(row))
      : emptyState('No keys yet', 'Give each app or person their own key, and choose the APIs it can call. One key can open one API or many.',
        h('button', { type: 'button', class: 'btn primary', onclick: () => edit() }, 'New key')));
    setup.replaceChildren(
      h('div', null, h('h2', null, 'API key from the setup'),
        h('p', { class: 'quiet' }, free.length ? `Works for ${count(free.length, 'API')} with no key of ${free.length === 1 ? 'its' : 'their'} own: ${names(free)}. It also opens these screens, so do not give it to others.`
          : 'Every API has its own keys, so this one only opens these screens.')),
      h('button', { type: 'button', class: 'btn', onclick: () => go('system') }, 'Change in System'));
  }
  await load();
}
