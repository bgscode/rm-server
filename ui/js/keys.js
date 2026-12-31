import { h, api, post, pageHead, pageTop, num, action, toast, copy, confirmBox, emptyState, dateTime, icon } from './lib.js';

const put = (path, body) => api(path, { method: 'PUT', body: JSON.stringify(body) });
const count = (n) => `${num(n)} ${n === 1 ? 'API' : 'APIs'}`;

/** A key is shown once: only its hash is kept. */
export function showKey(name, key) {
  return new Promise((resolve) => {
    const dlg = h('dialog', { class: 'confirm wide' },
      h('h2', null, `Key for ${name}`),
      h('p', null, 'Copy it now and put it in the app. For safety it is not shown again. If it gets lost, make a new one with “New key text”.'),
      h('code', { class: 'secret' }, key),
      h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Done'),
        h('button', { type: 'button', class: 'btn primary', onclick: () => copy(key, 'Key copied') }, 'Copy key')));
    dlg.addEventListener('cancel', (e) => e.preventDefault());
    dlg.addEventListener('close', () => { dlg.remove(); resolve(); });
    document.body.append(dlg);
    dlg.showModal();
  });
}

/** Name and APIs of a key. Without a name only the APIs are asked. Resolves to { name, apis }, or null. */
export function keyForm({ title, name, apis: chosenIds = [], yes = 'Save' }, list) {
  return new Promise((resolve) => {
    let answer = null;
    let q = '';
    const known = new Set(list.map((a) => a.id));
    const chosen = new Set(chosenIds.filter((id) => known.has(id)));
    const input = name == null ? null : h('input', { value: name, required: true, maxlength: 60, placeholder: 'Billing app' });
    const rows = h('div', { class: 'pick-list' });
    const all = h('input', { type: 'checkbox', onchange: () => { for (const a of shown()) all.checked ? chosen.add(a.id) : chosen.delete(a.id); draw(); } });
    const allText = h('span');
    const total = h('span', { class: 'quiet', role: 'status' });
    const shown = () => list.filter((a) => !q || `${a.name} ${a.description || ''} ${a.group || ''}`.toLowerCase().includes(q)).sort((a, b) => a.name.localeCompare(b.name));
    function tally() {
      const now = shown();
      const on = now.filter((a) => chosen.has(a.id)).length;
      all.checked = now.length > 0 && on === now.length;
      all.indeterminate = on > 0 && on < now.length;
      all.disabled = !now.length;
      allText.textContent = `Select all ${num(now.length)} shown`;
      total.textContent = `${count(chosen.size)} chosen`;
    }
    function draw() {
      const now = shown();
      rows.replaceChildren(...(now.length ? now.map((a) => h('label', { class: 'pick api-pick' },
        h('input', { type: 'checkbox', checked: chosen.has(a.id), onchange: (e) => { e.target.checked ? chosen.add(a.id) : chosen.delete(a.id); tally(); } }),
        h('strong', null, a.name), h('span', { class: 'quiet clip' }, a.description || ''), !a.readOnly && h('span', { class: 'warn' }, 'Changes data')))
        : [emptyState(list.length ? 'No API matches' : 'No APIs yet', list.length ? 'Try another word.' : 'Create an API first.')]));
      tally();
    }
    const dlg = h('dialog', { class: 'picker', 'aria-label': title },
      h('form', { onsubmit: (e) => { e.preventDefault(); answer = { name: input?.value.trim(), apis: [...chosen] }; dlg.close(); } },
        h('header', null, h('h2', null, title), h('button', { type: 'button', class: 'btn icon-only', 'aria-label': 'Close', onclick: () => dlg.close() }, icon('close'))),
        input && h('div', { class: 'picker-field' }, h('label', { class: 'field' }, h('span', null, 'Which app will use it?'), input)),
        h('div', { class: 'filters' }, h('input', { type: 'search', placeholder: 'Search APIs', 'aria-label': 'Search APIs', oninput: (e) => { q = e.target.value.trim().toLowerCase(); draw(); }, onkeydown: (e) => e.key === 'Enter' && e.preventDefault() })),
        h('div', { class: 'pick-bar' }, h('label', null, all, allText), total),
        rows,
        h('footer', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'), h('button', { type: 'submit', class: 'btn primary' }, yes))));
    dlg.addEventListener('close', () => { dlg.remove(); resolve(answer); });
    document.body.append(dlg);
    draw();
    dlg.showModal();
  });
}

/** Resolves to true when a key was made. */
export async function newKey(list, chosen = []) {
  const made = await keyForm({ title: 'New key', name: '', apis: chosen, yes: 'Create key' }, list);
  if (!made) return false;
  const r = await post('/keys', made);
  await showKey(r.data.name, r.key);
  return true;
}

/** Ask for a password, and for a name when `named`. Resolves to { name, password }, or null. */
function personForm({ title, text, named, yes }) {
  return new Promise((resolve) => {
    let answer = null;
    const field = (label, el, help) => h('label', { class: 'field' }, h('span', null, label), el, help && h('small', null, help));
    const name = h('input', { required: true, maxlength: 40, autocomplete: 'off' });
    // Shown while typing: it has to be told to the person.
    const password = h('input', { required: true, minlength: 8, autocomplete: 'off', spellcheck: 'false' });
    const dlg = h('dialog', { class: 'confirm', 'aria-label': title },
      h('form', { class: 'stack', onsubmit: (e) => { e.preventDefault(); answer = { name: name.value.trim(), password: password.value.trim() }; dlg.close(); } },
        h('h2', null, title), h('p', null, text),
        named && field('Name', name), field('Password', password, 'At least 8 letters or numbers. They can change it themselves on this page.'),
        h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'), h('button', { type: 'submit', class: 'btn primary' }, yes))));
    dlg.addEventListener('close', () => { dlg.remove(); resolve(answer); });
    document.body.append(dlg);
    dlg.showModal();
  });
}

function peoplePanel(people, passwordSet, done) {
  const add = action(async () => {
    const p = await personForm({ title: 'Add a person', text: 'They sign in with this name and password, and the history shows their name.', named: true, yes: 'Add' });
    if (!p) return;
    await post('/users', p);
    toast(`${p.name} can sign in now`);
    await done();
  });
  const row = (u) => h('li', null, h('div', null, h('strong', null, u.name), h('small', { class: 'quiet' }, `Added ${dateTime(u.createdAt)}`)),
    h('div', { class: 'actions' },
      h('button', { type: 'button', class: 'btn small', onclick: action(async () => {
        const p = await personForm({ title: `New password for ${u.name}`, text: 'The present one stops working, and they have to sign in again.', yes: 'Save' });
        if (!p) return;
        await put(`/users/${u.id}`, { password: p.password });
        toast('Password saved');
      }) }, 'New password'),
      h('button', { type: 'button', class: 'btn small danger-text', onclick: action(async () => {
        if (!(await confirmBox(`Remove ${u.name}?`, 'They are signed out straight away. Their name stays in the history.', 'Remove'))) return;
        await api(`/users/${u.id}`, { method: 'DELETE' });
        toast(`${u.name} removed`);
        await done();
      }) }, 'Remove')));
  return h('section', { class: 'panel' },
    h('div', { class: 'panel-head' }, h('h2', null, 'People'), passwordSet && h('button', { type: 'button', class: 'btn small', onclick: add }, icon('plus'), 'Add a person')),
    people.length ? h('ul', { class: 'copy-list key-list' }, people.map(row))
      : h('p', { class: 'quiet' }, passwordSet ? 'Give everyone who uses these screens their own name, so the history shows who changed or deleted an API. They can do everything here except add and remove people.'
        : 'Set the admin password first. After that you can give everyone their own name, and the history shows who changed an API.'));
}

function passwordPanel(isSet, done, name) {
  const input = (complete) => h('input', { type: 'password', required: true, autocomplete: complete });
  const current = input('current-password');
  const next = input('new-password');
  const again = input('new-password');
  const field = (label, el) => h('label', { class: 'field' }, h('span', null, label), el);
  return h('section', { class: 'panel' },
    h('div', { class: 'panel-head' }, h('h2', null, name ? 'Your password' : 'Admin password'), h('span', { class: `tag ${isSet ? '' : 'gone'}` }, isSet ? 'Set' : 'Not set')),
    h('p', { class: 'quiet' }, name ? `You are signed in as ${name}.` : isSet ? 'This password opens these screens. No API key does.'
      : 'Right now the main key opens these screens, so every app that has it could delete APIs. Set a password, and only the password will open them.'),
    h('form', { class: 'stack', onsubmit: (e) => {
      e.preventDefault();
      action(async () => {
        if (next.value.trim() !== again.value.trim()) throw new Error('The two new passwords are not the same');
        await post('/password', { current: current.value, password: next.value });
        toast('Password saved');
        await done();
      })();
    } },
      h('div', { class: 'field-row even' }, field(isSet ? 'Present password' : 'Main API key', current), field('New password', next), field('New password again', again)),
      h('div', { class: 'actions' }, h('button', { type: 'submit', class: 'btn primary' }, isSet ? 'Change password' : 'Set password'),
        h('span', { class: 'quiet' }, name ? 'Forgotten? The admin can give you a new one.' : 'Forgotten? Use “Reset admin password” in the tray menu of the server computer.'))));
}

export default async function keys(view, { signal }) {
  const body = h('div', { class: 'stack' });
  view.append(pageTop(pageHead('Keys', h('button', { class: 'btn primary', onclick: action(async () => { if (await newKey(list)) await load(); }) }, icon('plus'), 'New key'))), body);
  let list = [];

  const names = (ids) => {
    const found = list.filter((a) => ids.includes(a.id)).map((a) => a.name).sort();
    return found.length ? `${found.slice(0, 4).join(', ')}${found.length > 4 ? ` and ${num(found.length - 4)} more` : ''}` : 'No APIs: this key cannot call anything';
  };
  const alive = (ids) => list.filter((a) => ids.includes(a.id)).length;

  const row = (k) => h('li', { class: k.enabled ? null : 'off' },
    h('div', null, h('strong', null, k.name, ' ', h('code', { class: 'quiet' }, `…${k.tail}`)),
      h('span', null, `${count(alive(k.apis))}: ${names(k.apis)}`), h('small', { class: 'quiet' }, `Made ${dateTime(k.createdAt)}`)),
    h('div', { class: 'actions' },
      h('label', { class: 'switch' }, h('input', { type: 'checkbox', role: 'switch', checked: k.enabled, 'aria-label': `${k.name} works`, onchange: action(async (e) => {
        const on = e.target.checked;
        await put(`/keys/${k.id}`, { enabled: on }).catch((err) => { e.target.checked = !on; throw err; });
        toast(on ? `${k.name} works again` : `${k.name} is switched off`);
        await load();
      }) }), h('span', null, k.enabled ? 'On' : 'Off')),
      h('button', { type: 'button', class: 'btn small', onclick: action(async () => {
        const next = await keyForm({ title: `Edit ${k.name}`, name: k.name, apis: k.apis }, list);
        if (!next) return;
        await put(`/keys/${k.id}`, next);
        toast('Saved');
        await load();
      }) }, 'Edit'),
      h('button', { type: 'button', class: 'btn small', onclick: action(async () => {
        if (!(await confirmBox(`Make a new key text for ${k.name}?`, 'The present text stops working straight away. The app must get the new one.', 'Make new text'))) return;
        const r = await post(`/keys/${k.id}/renew`);
        await showKey(k.name, r.key);
        await load();
      }) }, 'New key text'),
      h('button', { type: 'button', class: 'btn small danger-text', onclick: action(async () => {
        if (!(await confirmBox(`Delete the key ${k.name}?`, 'The app that uses it stops working straight away. To stop it only for a while, switch it off instead.', 'Delete key'))) return;
        await api(`/keys/${k.id}`, { method: 'DELETE' });
        toast(`${k.name} deleted`);
        await load();
      }) }, 'Delete')));

  async function load() {
    const [d, all, people] = await Promise.all([api('/keys', { signal }), api('/apis', { signal }), api('/users', { signal })]);
    list = all.data;
    const noKey = list.filter((a) => !d.main.includes(a.id) && !d.data.some((k) => k.apis.includes(a.id)));
    body.replaceChildren(...[
      !d.passwordSet && passwordPanel(false, load),
      noKey.length > 0 && h('div', { class: 'callout rejected' }, h('strong', null, `${count(noKey.length)} cannot be called yet`), h('p', null, `No key has access to ${noKey.slice(0, 6).map((a) => a.name).join(', ')}${noKey.length > 6 ? ` and ${num(noKey.length - 6)} more` : ''}.`)),
      h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'App keys'), h('p', { class: 'quiet' }, 'One for each app. It calls only the APIs you choose.')),
        d.data.length ? h('ul', { class: 'copy-list key-list' }, d.data.map(row)) : emptyState('No app keys yet', 'Make one for each app. If one leaks, you switch off that one and the others go on working.')),
      h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Main key'), h('p', { class: 'quiet' }, 'The key your apps already use')),
        h('ul', { class: 'copy-list key-list' }, h('li', null,
          h('div', null, h('span', null, `${count(d.main.length)}: ${names(d.main)}`), h('small', { class: 'quiet' }, 'New APIs are not added to it. The key itself is changed on the System page.')),
          h('button', { type: 'button', class: 'btn small', onclick: action(async () => {
            const next = await keyForm({ title: 'APIs of the main key', apis: d.main }, list);
            if (!next) return;
            const lost = d.main.filter((id) => !next.apis.includes(id)).length;
            if (lost && !(await confirmBox(`Take ${count(lost)} away from the main key?`, 'Apps that call them with the main key get an error straight away.', 'Take away'))) return;
            await put('/keys/main', { apis: next.apis });
            toast('Saved');
            await load();
          }) }, 'Edit')))),
      people.admin && peoplePanel(people.data, d.passwordSet, load),
      d.passwordSet && passwordPanel(true, load, people.admin ? '' : people.name),
    ].filter(Boolean));
  }
  await load();
}
