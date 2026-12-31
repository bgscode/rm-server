import { h, api, post, icon, num, ms, bytes, toast, action, confirmBox, promptBox, copy, download, toCsv, emptyState, drawer, dateTime, segmented } from './lib.js';
import { pickStores } from './store-picker.js';
import { yearOf, isLive } from './store-filter.js';

let list = [];
let types = [];
let tokens = [];
let methods = [];
let folders = [];
let storeCodes = null;
/** Connection id → how to show it */
let storeNames = new Map();
/** Kept between visits, so saving does not throw you back to the first tab. */
let openTab = 'query';

const TYPE_LABEL = { store: 'Store', fiscalYear: 'Fiscal year', string: 'Text', nvarchar: 'Text (Hindi etc.)', int: 'Whole number', bigint: 'Big number', decimal: 'Decimal', date: 'Date', datetime: 'Date and time', bool: 'Yes / no' };
const TOKEN_LABEL = { __TODAY__: 'today', __YESTERDAY__: 'yesterday', __MONTH_START__: '1st of this month', __YEAR__: 'this year', __FY_START__: '1 April of this financial year', __FY_CODE__: 'financial year, like 26' };
const BLANK = { name: '', description: '', sql: '', enabled: true, params: [{ name: 'store', type: 'store', required: true, aliases: ['storeId', 'store_id', 'connection'] }] };

/** In place of a list of stores: every store in Yonolight, new ones too. The server knows this mark. */
const ALL_STORES = '*';
const onAll = (ids) => ids?.[0] === ALL_STORES;

const splitFolder = (path) => String(path || '').split('/').map((s) => s.trim()).filter(Boolean);
/** Without a chosen folder, matka/customer-info sits in "matka". The server follows the same rule. */
const nameFolder = (name) => splitFolder(name).slice(0, -1).join('/');
/** The group "/" keeps an API outside every folder, whatever its name says. */
const folderOf = (a) => (String(a.group || '').trim() ? splitFolder(a.group).join('/') : nameFolder(a.name));
const inFolder = (path, folder) => path === folder || path.startsWith(`${folder}/`);
const leafName = (a) => (folderOf(a) === nameFolder(a.name) ? splitFolder(a.name).pop() : a.name);
const methodTag = (list) => {
  const [first, ...more] = list || [];
  return h('b', { class: `method ${(first || 'any').toLowerCase()}`, title: first ? list.join(', ') : 'GET and POST' }, first ? `${first === 'DELETE' ? 'DEL' : first}${more.length ? '+' : ''}` : 'ANY');
};

const rowButton = (name, label, onclick) => h('button', { type: 'button', class: 'btn icon-only', title: label, 'aria-label': label, onclick }, icon(name));

/** Ask, then delete. True when it is gone. */
async function deleteApi(item) {
  if (!(await confirmBox(`Delete ${item.name}?`, 'Apps that call it will get an error straight away. You can bring it back from the System page.', 'Delete'))) return false;
  await api(`/apis/${item.id}`, { method: 'DELETE' });
  toast(`${item.name} deleted`);
  return true;
}

/** An unsaved copy under a name that is still free. */
function copyOf({ stores, name, description, group, methods: allowed, enabled, sql, params, cacheSeconds, timeoutMs }) {
  let free = `${name}-copy`;
  for (let n = 2; list.some((a) => a.name === free); n += 1) free = `${name}-copy-${n}`;
  return { stores, name: free, description, group, methods: allowed, enabled, sql, params, cacheSeconds, timeoutMs };
}

export default async function apis(view, { signal, param, query: address, go, guard }) {
  view.classList.add('two-pane');
  const listEl = h('div', { class: 'api-list' });
  const editor = h('div', { class: 'editor' });
  let query = '';
  const pane = h('section', { class: 'pane' },
      h('header', { class: 'page-head' }, h('h1', null, 'APIs'), h('div', { class: 'actions' },
        h('button', { class: 'btn icon-only', title: 'New folder', 'aria-label': 'New folder', onclick: action(() => newFolder('')) }, icon('folderPlus')),
        h('button', { class: 'btn primary', onclick: () => go('apis/new') }, icon('plus'), 'New API'))),
      h('input', { type: 'search', placeholder: 'Search name or SQL', 'aria-label': 'Search APIs', oninput: (e) => { query = e.target.value.trim().toLowerCase(); drawList(); } }),
      listEl);
  view.append(pane, editor);

  const closed = new Set(JSON.parse(localStorage.getItem('rm-folders-closed') || '[]'));
  const saveClosed = () => localStorage.setItem('rm-folders-closed', JSON.stringify([...closed]));
  /** Open a folder and the ones around it, so what was just put there can be seen. */
  function openTo(path) {
    splitFolder(path).forEach((_, i, all) => closed.delete(all.slice(0, i + 1).join('/')));
    saveClosed();
  }
  const apiLink = (a) => h('div', { class: 'api-row' }, h('a', { href: `#/apis/${a.id}`, class: 'api-item', draggable: 'true', 'data-api': a.id, title: [a.name, a.description].filter(Boolean).join('\n'), 'aria-current': a.id === param ? 'true' : null },
    methodTag(a.methods), h('span', null, leafName(a)), a.stores?.length > 0 && h('em', { class: 'many' }, onAll(a.stores) ? 'All stores' : `${num(a.stores.length)} stores`), a.enabled === false && h('em', null, 'Off')),
    h('div', { class: 'row-actions' },
      rowButton('copy', `Duplicate ${a.name}`, () => go(`apis/new?copy=${a.id}`)),
      rowButton('trash', `Delete ${a.name}`, action(async () => {
        if (!(await deleteApi(a))) return;
        if (a.id === param) {
          guard(null);
          go('apis');
        } else await reload();
      }))));

  async function reload() {
    const d = await api('/apis', { signal });
    ({ data: list, folders = [] } = d);
    drawList();
  }

  function drawFolder(node, parentByName) {
    // New APIs here get the folder in their address when the ones around them do.
    const byName = node.count ? node.fromNames : parentByName && /^[a-z0-9][a-z0-9/_-]*$/.test(node.path);
    const details = h('details', { open: Boolean(query) || !closed.has(node.path) },
      h('summary', { title: node.path, draggable: query ? null : 'true' }, icon('folder'), h('span', null, node.name), h('small', null, num(node.count))),
      h('div', { class: 'folder-body' }, node.count || node.folders.size ? drawNode(node, byName) : h('p', { class: 'folder-empty' }, 'No APIs yet')));
    details.addEventListener('toggle', () => {
      if (query) return;
      if (details.open) closed.delete(node.path);
      else closed.add(node.path);
      saveClosed();
    });
    return h('div', { class: 'folder', 'data-path': node.path }, details, h('div', { class: 'row-actions' },
      rowButton('plus', `New API in ${node.path}`, () => go(`apis/new?${byName ? 'name' : 'folder'}=${encodeURIComponent(node.path)}`)),
      rowButton('folderPlus', `New folder in ${node.path}`, action(() => newFolder(node.path))),
      rowButton('edit', `Rename folder ${node.path}`, action(() => renameFolder(node))),
      !node.count && !node.folders.size && rowButton('trash', `Delete folder ${node.path}`, action(() => deleteFolder(node.path)))));
  }
  const drawNode = (node, byName = false) => [
    ...[...node.folders.values()].sort((a, b) => a.name.localeCompare(b.name)).map((folder) => drawFolder(folder, byName)),
    ...node.items.map(apiLink),
  ];

  function drawList() {
    const rows = list.filter((a) => !query || `${a.name} ${a.description} ${a.group || ''} ${(a.methods || []).join(' ')} ${a.sql}`.toLowerCase().includes(query));
    const root = { path: '', folders: new Map(), items: [], count: 0 };
    const nodeAt = (path, visit) => splitFolder(path).reduce((parent, name) => {
      if (!parent.folders.has(name)) parent.folders.set(name, { name, path: parent.path ? `${parent.path}/${name}` : name, folders: new Map(), items: [], count: 0, fromNames: true });
      const node = parent.folders.get(name);
      visit?.(node);
      return node;
    }, root);
    if (!query) folders.forEach((path) => nodeAt(path));
    for (const a of rows.sort((x, y) => x.name.localeCompare(y.name))) {
      nodeAt(folderOf(a), (node) => {
        node.count += 1;
        if (splitFolder(a.group).length) node.fromNames = false;
      }).items.push(a);
    }
    listEl.replaceChildren(...(rows.length || root.folders.size ? drawNode(root)
      : [emptyState(list.length ? 'No match' : 'No APIs yet', list.length ? 'Try another word.' : 'Create one to turn a SQL query into a web address.')]));
  }

  async function newFolder(parent) {
    const name = await promptBox(parent ? `New folder in ${parent}` : 'New folder', 'Give it a short name, like Bills.', '', 'Create folder');
    if (!name) return;
    const { folder } = await post('/folders', { name: parent ? `${parent}/${name}` : name });
    openTo(folder);
    await reload();
    toast(`${folder} created`);
  }

  async function deleteFolder(path) {
    if (!(await confirmBox(`Delete folder ${path}?`, 'It is empty, so no API is affected.', 'Delete folder'))) return;
    await post('/folders/delete', { name: path });
    toast(`${path} deleted`);
    await reload();
  }

  async function renameFolder({ path: from, fromNames, count }) {
    const to = await promptBox('Rename folder', `Use / to put it inside another folder, like Sales/Bills. API addresses do not change.${fromNames || !count ? '' : ' Leave it empty to remove the folder and keep its APIs.'}`, from, 'Rename');
    if (!to && (fromNames || !count)) return;
    if (to == null || to === from) return;
    const moved = await putFolder(from, to);
    if (moved == null) return;
    toast(to ? `Folder is now ${to}` : `${num(moved)} ${moved === 1 ? 'API' : 'APIs'} moved out of ${from}`);
  }

  async function putFolder(from, to) {
    const { moved } = await post('/folders/rename', { from, to });
    if (signal.aborted) return null;
    for (const path of [...closed]) if (inFolder(path, from)) { closed.delete(path); closed.add(splitFolder(to + path.slice(from.length)).join('/')); }
    openTo(splitFolder(to).slice(0, -1).join('/'));
    await reload();
    document.dispatchEvent(new CustomEvent('folder-renamed', { detail: { from, to } }));
    return moved;
  }

  async function moveTo(item, folder) {
    const where = folder ? `moved to ${folder}` : 'moved out of all folders';
    if (item.api) {
      const { data } = await post(`/apis/${item.api}/move`, { folder });
      if (signal.aborted) return;
      openTo(folder);
      await reload();
      document.dispatchEvent(new CustomEvent('api-moved', { detail: data }));
      toast(`${data.name} ${where}`);
      return;
    }
    const name = item.path.split('/').pop();
    const to = folder ? `${folder}/${name}` : name;
    const taken = [...folders, ...list.map(folderOf)].some((path) => inFolder(path, to));
    if (taken && !(await confirmBox(`Join the two “${name}” folders?`, `${folder || 'The top level'} already has a folder with this name. Everything will be together in one folder.`, 'Join folders', false))) return;
    if ((await putFolder(item.path, to)) != null) toast(`${name} ${where}`);
  }

  /** Drag an API or a folder onto a folder, or onto the space around the list to take it out. */
  function setUpDragging() {
    let item = null; // { api | path, from }
    let over = null; // the lit-up folder, or the list itself for the top level
    let hovered = null;
    let opening;
    const light = (el) => {
      if (el === over) return;
      over?.classList.remove('drop');
      over = el;
      el?.classList.add('drop');
    };
    const allowed = (path) => path !== item.from && !(item.path && inFolder(path, item.path));
    const stop = () => {
      light(null);
      clearTimeout(opening);
      pane.querySelector('.dragging')?.classList.remove('dragging');
      item = hovered = null;
    };
    pane.addEventListener('dragstart', (e) => {
      const link = e.target.closest?.('[data-api]');
      const folder = !link && e.target.closest?.('summary')?.closest('.folder');
      if (!link && !folder) return;
      const row = link || folder;
      const path = folder ? folder.dataset.path : '';
      item = link ? { api: link.dataset.api, from: folderOf(list.find((a) => a.id === link.dataset.api)) } : { path, from: path.split('/').slice(0, -1).join('/') };
      // Not as a link or text, or it could be dropped into the SQL.
      e.dataTransfer.clearData();
      e.dataTransfer.setData('application/x-rm-item', item.api || path);
      e.dataTransfer.effectAllowed = 'move';
      setTimeout(() => item && row.classList.add('dragging'));
    });
    pane.addEventListener('dragover', (e) => {
      if (!item) return;
      const folder = e.target.closest('.folder');
      if (folder !== hovered) {
        hovered = folder;
        light(null);
        clearTimeout(opening);
        const details = folder?.querySelector('details');
        if (details && !details.open && folder.dataset.path !== item.path) opening = setTimeout(() => (details.open = true), 700);
      }
      if (!allowed(folder?.dataset.path || '')) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'move';
      light(folder || listEl);
    });
    pane.addEventListener('dragleave', (e) => {
      if (pane.contains(e.relatedTarget)) return;
      light(null);
      clearTimeout(opening);
      hovered = null;
    });
    pane.addEventListener('drop', (e) => {
      const path = e.target.closest('.folder')?.dataset.path || '';
      if (!item || !allowed(path)) return;
      e.preventDefault();
      const moving = item;
      stop();
      action(() => moveTo(moving, path))();
    });
    pane.addEventListener('dragend', stop);
  }
  setUpDragging();

  try {
    const d = await api('/apis', { signal });
    ({ data: list, types, tokens, methods = [], folders = [] } = d);
  } catch (err) {
    if (!signal.aborted) editor.replaceChildren(emptyState('Could not load APIs', err.message));
    return;
  }
  if (!storeCodes) {
    api('/stores').then((d) => {
      storeNames = new Map(d.data.map((s) => [s.id, isLive(s) ? s.label : `${s.label} ${yearOf(s)}`]));
      document.dispatchEvent(new Event('stores-loaded'));
      storeCodes = [...new Set(d.data.map((s) => s.label).filter(Boolean))].sort();
      document.getElementById('store-codes')?.replaceChildren(...storeCodes.map((c) => h('option', { value: c })));
    }).catch(() => {});
  }
  drawList();
  if (!param) {
    editor.replaceChildren(emptyState('Pick an API', 'Edit its SQL, test it on a store, and copy the code to call it.', h('button', { class: 'btn primary', onclick: () => go('apis/new') }, 'New API')));
    return;
  }
  const source = list.find((a) => a.id === address.get('copy'));
  const draft = sessionStorage.getItem('rm-copy');
  sessionStorage.removeItem('rm-copy');
  const current = param === 'new' ? { ...BLANK, group: address.get('folder') || '', name: address.get('name') ? `${address.get('name')}/` : '', ...(source ? copyOf(source) : {}), ...(draft ? JSON.parse(draft) : {}) } : list.find((a) => a.id === param);
  if (!current) {
    editor.replaceChildren(emptyState('This API no longer exists', 'It may have been deleted. Old versions are on the System page.'));
    return;
  }
  drawEditor(editor, current, { signal, go, guard });
}

function field(label, input, help) {
  return h('label', { class: 'field' }, h('span', null, label), input, help && h('small', null, help));
}

function paramRow(p, onchange) {
  const original = { ...p };
  const el = {
    name: h('input', { value: p.name || '', placeholder: 'billNo', 'aria-label': 'Name' }),
    type: h('select', { 'aria-label': 'Type' }, types.map((t) => h('option', { value: t, selected: t.toLowerCase() === String(p.type || 'string').toLowerCase() }, TYPE_LABEL[t] || t))),
    aliases: h('input', { value: (p.aliases || []).join(', '), placeholder: 'bill, invoice', 'aria-label': 'Other names' }),
    def: h('input', { value: p.default ?? '', placeholder: 'none', list: 'default-tokens', 'aria-label': 'If not sent' }),
    required: h('input', { type: 'checkbox', checked: Boolean(p.required), 'aria-label': 'Required' }),
    like: h('input', { type: 'checkbox', checked: p.transform === 'likeWrap', 'aria-label': 'Match part of the text' }),
  };
  const row = h('tr', null, h('td', null, el.name), h('td', null, el.type), h('td', null, el.aliases), h('td', null, el.def),
    h('td', { class: 'c' }, el.required), h('td', { class: 'c' }, el.like),
    h('td', null, h('button', { type: 'button', class: 'btn icon-only', 'aria-label': 'Remove parameter', onclick: () => { row.remove(); onchange(); } }, icon('close'))));
  /** The chosen stores decide these two, so an API on several stores does not ask for them. */
  row.hideFor = (many) => { row.hidden = many && ['store', 'fiscalYear'].includes(el.type.value); };
  row.read = () => {
    const out = { ...original, name: el.name.value.trim().replace(/^@/, ''), type: el.type.value, required: el.required.checked,
      aliases: el.aliases.value.split(',').map((x) => x.trim()).filter(Boolean) };
    delete out.default;
    delete out.transform;
    if (el.def.value.trim() !== '') out.default = el.def.value.trim();
    if (el.like.checked) out.transform = 'likeWrap';
    return out;
  };
  return row;
}

const ANSWER = `{
  "message": "Answered by 1 of 2 stores",
  "summary": { "stores": 2, "ok": 1, "failed": 1, "rows": 1 },
  "data": [
    {
      "store": "BV2", "connection": "BV2 LIVE", "fiscalYear": "Live",
      "ok": true, "rows": 1,
      "data": [{ "ITM_CODE": "1001" }]
    },
    {
      "store": "ME", "connection": "ME LIVE", "fiscalYear": "Live",
      "ok": false, "rows": 0,
      "error": { "code": "STORE_UNREACHABLE", "message": "…" },
      "data": []
    }
  ]
}`;

function samples(name, params, method, many) {
  const sent = params.filter((p) => (p.type === 'store' ? !many : p.required && !(many && p.type === 'fiscalYear'))).map((p) => [p.name, p.type === 'store' ? 'STORE_CODE' : 'VALUE']);
  const address = `${location.origin}/api/${name}/`;
  const link = `${address}${sent.length ? `?${sent.map((pair) => pair.join('=')).join('&')}` : ''}`;
  // GET carries its values in the address; the other request types send them as JSON.
  const get = method === 'GET';
  const url = get ? link : address;
  const json = JSON.stringify(Object.fromEntries(sent));
  const js = many ? '  for (const part of body.data) {\n    if (part.ok) console.log(part.store, part.data);\n    else console.error(part.store, part.error.message);\n  }' : '  console.log(body.data);';
  const python = many ? '    for part in body["data"]:\n        print(part["store"], part["data"] if part["ok"] else part["error"]["message"])' : '    print(body["data"])';
  return {
    Link: link,
    cURL: get ? `curl -H "X-API-Key: YOUR_API_KEY" "${url}"`
      : `curl -X ${method} -H "X-API-Key: YOUR_API_KEY" -H "Content-Type: application/json" -d '${json}' "${url}"`,
    JavaScript: `const res = await fetch("${url}", {\n${get ? '  headers: { "X-API-Key": "YOUR_API_KEY" },' : `  method: "${method}",\n  headers: { "X-API-Key": "YOUR_API_KEY", "Content-Type": "application/json" },\n  body: JSON.stringify(${json}),`}\n});\nconst body = await res.json();\n\nif (res.ok) {\n${js}\n} else if (body.code) {\n  // code, message, detail, hint and requestId say what went wrong\n  console.error(body.code, body.message, body.hint, body.requestId);\n} else {\n  console.log("No data found");\n}`,
    Python: `import requests\n\nres = requests.${method.toLowerCase()}("${url}", headers={"X-API-Key": "YOUR_API_KEY"}${get ? '' : `, json=${json}`})\nbody = res.json()\nif res.ok:\n${python}\nelif "code" in body:\n    print(body["code"], body["message"], body.get("hint"), body["requestId"])\nelse:\n    print("No data found")`,
  };
}

/** Keys are shown once: only their hashes are kept. */
function showKeys(keys) {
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

function drawEditor(root, item, { signal, go, guard }) {
  const isNew = !item.id;
  /** Connections it runs on together, or only ALL_STORES. Empty: one store, named by the caller. */
  let stores = item.stores || [];
  const f = {
    name: h('input', { value: item.name, required: true, placeholder: 'matka/customer-info', spellcheck: 'false', 'aria-label': 'API name' }),
    description: h('input', { value: item.description || '', placeholder: 'What this API returns' }),
    group: h('input', { value: item.group || '', list: 'groups' }),
    // One choice, like Postman. A mix set through import stays available as its own choice.
    method: h('select', { 'aria-label': 'Request type' }, [...new Set(['', ...methods, (item.methods || []).join(',')])].map((m) =>
      h('option', { value: m, selected: m === (item.methods || []).join(',') }, m ? m.replaceAll(',', ' + ') : 'ANY'))),
    enabled: h('input', { type: 'checkbox', checked: item.enabled !== false, role: 'switch' }),
    sql: h('textarea', { spellcheck: 'false', 'aria-label': 'SQL', value: item.sql, placeholder: 'SELECT ITM_CODE, ITM_NAME\nFROM ITEM\nWHERE ITM_CODE = @code' }),
    cache: h('input', { type: 'number', min: 0, max: 86400, value: item.cacheSeconds || '', placeholder: '0' }),
    timeout: h('input', { type: 'number', min: 1, max: 600, value: item.timeoutMs ? item.timeoutMs / 1000 : '', placeholder: 'Default' }),
  };
  const methodHelp = h('small', { class: 'quiet' });
  const lines = h('div', { class: 'lines', 'aria-hidden': 'true' });
  const check = h('div', { class: 'check', role: 'status' });
  const params = h('tbody');
  const title = h('h2', null);
  const dirty = h('span', { class: 'quiet' });
  const testBox = h('div', { class: 'test-fields' });
  const output = h('div', { class: 'output' });
  const codeBox = h('div');
  const cacheField = field('Keep answer for (seconds)', f.cache, 'Same request again within this time skips SQL. 0 is off.');

  const readParams = () => [...params.children].map((r) => r.read()).filter((p) => p.name);
  /** Without store and fiscal year when the chosen stores decide them */
  const askedParams = () => readParams().filter((p) => !stores.length || !['store', 'fiscalYear'].includes(p.type));
  const read = () => ({
    name: f.name.value.trim(), description: f.description.value.trim(), group: f.group.value.trim(), methods: f.method.value ? f.method.value.split(',') : [], enabled: f.enabled.checked,
    ...(isNew && { keys: keysToMake() }), stores, sql: f.sql.value, params: readParams(), cacheSeconds: Number(f.cache.value) || 0, timeoutMs: (Number(f.timeout.value) || 0) * 1000,
  });

  function markError(line) {
    [...lines.children].forEach((el, i) => el.classList.toggle('bad', i + 1 === line));
  }
  function drawLines() {
    const n = f.sql.value.split('\n').length;
    if (lines.childElementCount !== n) lines.replaceChildren(...Array.from({ length: n }, (_, i) => h('span', null, String(i + 1))));
    f.sql.style.height = 'auto';
    f.sql.style.height = `${Math.max(240, f.sql.scrollHeight)}px`;
  }

  const runsOn = h('div', { class: 'runs-on' });
  const paramNote = h('p', { class: 'quiet param-note' }, 'Store and fiscal year are not needed here: they come from the stores you chose.');
  const storeList = (ids) => {
    const names = ids.slice(0, 6).map((id) => storeNames.get(id)).filter(Boolean);
    const rest = ids.length - names.length;
    return names.length ? `${names.join(', ')}${rest ? ` and ${num(rest)} more` : ''}` : '';
  };
  async function chooseStores() {
    const picked = await pickStores(onAll(stores) ? [] : stores);
    if (picked) setStores(picked);
    else drawRunsOn();
  }
  function setStores(next) {
    stores = next;
    testStores = onAll(stores) ? testStores : testStores.filter((id) => stores.includes(id));
    drawRunsOn();
    changed();
  }
  function drawRunsOn() {
    const many = stores.length > 0;
    for (const row of params.children) row.hideFor(many);
    paramNote.hidden = ![...params.children].some((row) => row.hidden);
    drawTestStores();
    runsOn.replaceChildren(h('strong', null, 'Runs on'),
      segmented([['one', 'One store'], ['many', 'Several stores'], ['all', 'All stores']], onAll(stores) ? 'all' : many ? 'many' : 'one', (v) => (v === 'many' ? chooseStores() : setStores(v === 'all' ? [ALL_STORES] : [])), 'Runs on'),
      onAll(stores) ? h('span', { class: 'quiet' }, 'Every store in Yonolight. A new store joins by itself, a removed one leaves.') : many ? h('span', null, h('b', null, `${num(stores.length)} ${stores.length === 1 ? 'store' : 'stores'}`), h('span', { class: 'quiet' }, ` ${storeList(stores)}`))
        : h('span', { class: 'quiet' }, 'The caller says which one, like store=BV2.'),
      many && !onAll(stores) ? h('button', { type: 'button', class: 'btn small', onclick: chooseStores }, 'Change stores') : '');
  }
  document.addEventListener('stores-loaded', drawRunsOn, { signal });

  /** Which of the chosen stores the test runs on. Empty: all of them. */
  let testStores = [];
  const testOn = h('div', { class: 'runs-on test-on' });
  function drawTestStores() {
    const few = testStores.length > 0;
    testOn.hidden = !stores.length;
    if (!stores.length) return;
    const total = onAll(stores) ? 'All stores' : stores.length === 1 ? 'The 1 chosen store' : `All ${num(stores.length)} stores`;
    testOn.replaceChildren(h('strong', null, 'Test on'),
      stores.length > 1 || onAll(stores) ? segmented([['all', total], ['few', few ? `Only ${num(testStores.length)}` : 'Only some']], few ? 'few' : 'all', async (v) => {
        if (v === 'few') return pickTestStores();
        testStores = [];
        return drawTestStores();
      }, 'Test on') : h('span', null, total),
      few ? h('span', { class: 'quiet' }, storeList(testStores)) : '',
      few ? h('button', { type: 'button', class: 'btn small', onclick: pickTestStores }, 'Change') : '');
  }
  async function pickTestStores() {
    const picked = await pickStores(testStores, { from: onAll(stores) ? undefined : stores, title: 'Test on these stores' });
    if (picked) testStores = !onAll(stores) && picked.length === stores.length ? [] : picked;
    drawTestStores();
  }
  const testValues = new Map();
  let testKey = '';
  function drawTestFields() {
    const many = stores.length > 0;
    const wanted = askedParams();
    const key = JSON.stringify([wanted.map((p) => [p.name, p.type, p.default, p.required])]);
    if (key === testKey) return;
    testKey = key;
    testBox.replaceChildren(...wanted.map((p) => {
      if (p.type === 'store' && !testValues.has(p.name)) testValues.set(p.name, localStorage.getItem('rm-store') || '');
      const fallback = p.default != null ? `uses ${TOKEN_LABEL[p.default] || p.default}` : p.required ? 'required' : 'optional';
      return field(p.name, h('input', { value: testValues.get(p.name) || '', placeholder: fallback, list: p.type === 'store' ? 'store-codes' : null,
        oninput: (e) => testValues.set(p.name, e.target.value.trim()), onkeydown: (e) => e.key === 'Enter' && !e.ctrlKey && !e.metaKey && run() }));
    }));
  }

  /** Names of keys that are made together with a new API */
  const pending = [];
  let keyCount = 0;
  const keyName = h('input', { maxlength: 60, placeholder: 'Who will use it, like Billing app', 'aria-label': 'Name of the new key', autocomplete: 'off',
    onkeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); addKey(); } } });
  /** With a name that was typed but not added yet */
  const keysToMake = () => [...pending, keyName.value.trim()].filter(Boolean);

  let codeTab = 'Link';
  function drawCode() {
    const name = f.name.value.trim().replace(/^\/+|\/+$/g, '');
    if (!name) return codeBox.replaceChildren(h('p', { class: 'quiet' }, 'Give the API a name to see how to call it.'));
    const all = samples(name, readParams(), f.method.value.split(',')[0] || 'GET', stores.length > 0);
    return codeBox.replaceChildren(
      h('div', { class: 'code-head' },
        h('div', { class: 'segmented', role: 'group', 'aria-label': 'Language' }, Object.keys(all).map((k) => h('button', { type: 'button', 'aria-pressed': String(k === codeTab), onclick: () => { codeTab = k; drawCode(); } }, k))),
        h('button', { type: 'button', class: 'btn small', onclick: () => copy(all[codeTab], `${codeTab} copied`) }, 'Copy')),
      h('pre', { class: 'code' }, all[codeTab]),
      ...(stores.length ? [h('section', { class: 'answer' }, h('h3', null, 'What comes back'),
        h('p', { class: 'quiet' }, 'Each store has its own part in data. If a store is offline, its part says why and the others still answer. Send store=BV2,ME to ask only some of them.'),
        h('pre', { class: 'code' }, ANSWER))] : []));
  }

  let checkTimer;
  const checkNow = async () => {
    const sql = f.sql.value;
    if (!sql.trim()) return check.replaceChildren();
    const r = await post('/check', { sql }, { signal }).catch(() => null);
    if (!r || sql !== f.sql.value) return undefined;
    const known = new Map(readParams().map((p) => [p.name.toLowerCase(), p]));
    const missing = r.used.filter((n) => !known.has(n.toLowerCase()));
    const used = new Set(r.used.map((n) => n.toLowerCase()));
    const unused = [...known.values()].filter((p) => !['store', 'fiscalYear'].includes(p.type) && !used.has(p.name.toLowerCase()));
    f.cache.disabled = !r.readOnly;
    return check.replaceChildren(
      ...missing.map((n) => h('p', { class: 'warn' }, `@${n} is not in the parameter list. `, h('button', { type: 'button', class: 'link', onclick: () => { addParam({ name: n, type: 'string', required: true }); changed(); } }, `Add ${n}`))),
      ...unused.map((p) => h('p', { class: 'quiet' }, `${p.name} is in the list but the SQL does not use it.`)),
      ...(!r.readOnly && stores.length ? [h('p', { class: 'form-error' }, 'This SQL can change data, so it can only run on one store. Switch “Runs on” to One store.')] : []),
      ...(r.readOnly || stores.length ? [] : [h('p', { class: 'warn' }, 'This SQL can change data. It is never cached or repeated automatically.')]));
  };

  let saved = '';
  const isDirty = () => JSON.stringify(read()) !== saved;
  function changed() {
    const name = f.name.value.trim();
    title.textContent = name || 'New API';
    f.method.className = `method ${(f.method.value.split(',')[0] || 'any').toLowerCase()}`;
    methodHelp.textContent = f.method.value ? `Only ${f.method.value.replaceAll(',', ' and ')} requests can call this API.` : 'ANY: GET and POST requests both work. Pick one to allow only that.';
    f.group.placeholder = nameFolder(name) ? `${nameFolder(name)} (from the name)` : 'No folder';
    dirty.textContent = isDirty() && !isNew ? 'Not saved yet' : '';
    drawLines();
    drawTestFields();
    drawCode();
    clearTimeout(checkTimer);
    checkTimer = setTimeout(checkNow, 350);
  }
  const addParam = (p) => params.append(paramRow(p, changed));

  async function save() {
    const body = read();
    const r = isNew ? await post('/apis', body) : await api(`/apis/${item.id}`, { method: 'PUT', body: JSON.stringify(body) });
    saved = JSON.stringify(read());
    guard(null);
    if (r.keys?.length) await showKeys(r.keys);
    toast(isNew ? `${r.data.name} is ${r.data.enabled ? 'live' : 'saved, but off'}` : 'Saved');
    go(`apis/${r.data.id}`, true);
  }

  const panes = { query: h('div', { class: 'tab-pane' }), settings: h('div', { class: 'tab-pane' }), keys: h('div', { class: 'tab-pane' }), call: h('div', { class: 'tab-pane' }) };
  const tabs = h('div', { class: 'tabs', role: 'group', 'aria-label': 'Parts of this API' });
  function showTab(name) {
    openTab = name;
    tabs.replaceChildren(...[['query', 'SQL and test'], ['settings', 'Settings'], ['keys', keyCount ? `API keys (${num(keyCount)})` : 'API keys'], ['call', 'How to call it']].map(([k, label]) =>
      h('button', { type: 'button', 'aria-pressed': String(k === name), onclick: () => { showTab(k); tabs.querySelector('[aria-pressed="true"]').focus(); } }, label)));
    for (const [k, el] of Object.entries(panes)) el.hidden = k !== name;
    if (name === 'query') drawLines(); // its height cannot be measured while hidden
  }

  let running = null;
  const runBtn = h('button', { type: 'button', class: 'btn primary', onclick: () => (running ? running.abort() : run()) }, 'Run test');
  async function run(confirmWrite = false) {
    if (running) return;
    showTab('query');
    const store = readParams().find((p) => p.type === 'store');
    if (store && !stores.length && testValues.get(store.name)) localStorage.setItem('rm-store', testValues.get(store.name));
    running = new AbortController();
    runBtn.textContent = 'Stop';
    markError(0);
    output.replaceChildren(h('p', { class: 'quiet', role: 'status' }, stores.length ? `Running on ${onAll(stores) && !testStores.length ? 'all' : num(testStores.length || stores.length)} stores…` : 'Running on the store…'));
    testSection.scrollIntoView({ block: 'start' });
    let askWrite = false;
    try {
      const body = read();
      const r = await post('/run', { ...body, stores: testStores.length ? testStores : stores, values: Object.fromEntries(askedParams().map((p) => [p.name, testValues.get(p.name) || ''])), confirmWrite }, { signal: running.signal });
      showResult(r);
    } catch (err) {
      if (err.code === 'CONFIRM_WRITE') askWrite = true;
      else output.replaceChildren(h('div', { class: err.name === 'AbortError' ? 'callout empty' : 'callout failed' }, h('strong', null, err.name === 'AbortError' ? 'Stopped' : err.message)));
    } finally {
      running = null;
      runBtn.textContent = 'Run test';
    }
    if (askWrite) {
      output.replaceChildren();
      if (await confirmBox('Run SQL that can change data?', 'This query is not a plain SELECT. Running it changes the real database of the store you picked.', 'Run it')) run(true);
    }
  }
  function showResult(r) {
    if (!r.ok) {
      const e = r.error;
      markError(e.sql?.line);
      output.replaceChildren(h('div', { class: 'callout failed' }, h('strong', null, e.message),
        e.sql?.line && h('p', null, `Line ${e.sql.line}, SQL error ${e.sql.number}`),
        e.detail && !e.message.includes(e.detail) && h('pre', null, e.detail), e.hint && h('p', null, e.hint)));
      return;
    }
    if (r.several) return showSeveral(r);
    const cols = r.data.length ? Object.keys(r.data[0]) : [];
    return showRows(r, cols);
  }
  const cell = (v) => (v == null ? h('span', { class: 'quiet' }, 'null') : typeof v === 'object' ? JSON.stringify(v) : /^\d{4}-\d\d-\d\dT00:00:00\.000Z$/.test(v) ? v.slice(0, 10) : String(v));
  function showRows(r, cols) {
    output.replaceChildren(
      h('div', { class: 'output-head' }, h('p', null, h('strong', null, `${num(r.rows)} ${r.rows === 1 ? 'row' : 'rows'}`), ` in ${ms(r.ms)}, ${bytes(r.bytes)}${r.rows > r.data.length ? `. Showing the first ${r.data.length}` : ''}`),
        r.data.length > 0 && h('button', { type: 'button', class: 'btn small', onclick: () => download(`${f.name.value || 'test'}.csv`, toCsv(r.data)) }, r.rows > r.data.length ? `Download first ${r.data.length}` : 'Download CSV')),
      r.data.length ? h('div', { class: 'scroll result' }, h('table', null, h('thead', null, h('tr', null, cols.map((c) => h('th', { class: typeof r.data[0][c] === 'number' ? 'n' : null }, c)))),
        h('tbody', null, r.data.map((row) => h('tr', null, cols.map((c) => h('td', { class: typeof row[c] === 'number' ? 'n' : null }, cell(row[c]))))))))
        : emptyState('The query ran and found nothing', 'Callers get status 404 with “Data not found”. Check the values above.'));
  }

  function showSeveral(r) {
    const bad = r.data.filter((s) => !s.ok);
    const none = r.data.filter((s) => s.ok && !s.rows);
    const flat = r.data.flatMap((s) => s.data.map((row) => [s, row]));
    const cols = [...new Set(flat.flatMap(([, row]) => Object.keys(row)))];
    const numeric = (c) => typeof flat.find(([, row]) => row[c] != null)?.[1][c] === 'number';
    const storeCol = cols.includes('Store') ? 'RM store' : 'Store';
    const label = (s) => (s.fiscalYear && s.fiscalYear.toLowerCase() !== 'live' ? `${s.store} ${s.fiscalYear}` : s.store);
    markError(bad.find((s) => s.error.sql?.line)?.error.sql.line);
    output.replaceChildren(
      h('div', { class: 'output-head' }, h('p', null, h('strong', null, `${num(r.rows)} ${r.rows === 1 ? 'row' : 'rows'}`), ` from ${num(r.data.length - bad.length)} of ${num(r.data.length)} stores in ${ms(r.ms)}${r.rows > flat.length ? `. Showing the first ${num(Math.max(...r.data.map((s) => s.data.length)))} of each store` : ''}`),
        flat.length > 0 && h('button', { type: 'button', class: 'btn small', onclick: () => download(`${f.name.value || 'test'}.csv`, toCsv(flat.map(([s, row]) => ({ [storeCol]: label(s), ...row })))) }, r.rows > flat.length ? `Download these ${num(flat.length)}` : 'Download CSV')),
      ...(bad.length ? [h('div', { class: 'callout failed store-errors' }, h('strong', null, `${num(bad.length)} ${bad.length === 1 ? 'store' : 'stores'} failed`),
        h('ul', null, bad.map((s) => h('li', null, h('b', null, label(s)), ` ${s.error.message}`))))] : []),
      none.length > 0 && flat.length > 0 ? h('p', { class: 'quiet no-rows' }, `${num(none.length)} ${none.length === 1 ? 'store has' : 'stores have'} no rows: ${none.map(label).join(', ')}`) : '',
      flat.length ? h('div', { class: 'scroll result' }, h('table', null, h('thead', null, h('tr', null, h('th', null, 'Store'), cols.map((c) => h('th', { class: numeric(c) ? 'n' : null }, c)))),
        h('tbody', null, flat.map(([s, row]) => h('tr', null, h('td', null, h('strong', null, label(s))), cols.map((c) => h('td', { class: numeric(c) ? 'n' : null }, cell(row[c]))))))))
        : bad.length < r.data.length ? emptyState('The query ran and found nothing', 'Check the values above.') : '');
  }

  async function versions() {
    const { data } = await api(`/history?api=${encodeURIComponent(item.id)}`);
    drawer(`Old versions of ${item.name}`, data.length ? data.map((v) => h('section', { class: 'version' },
      h('div', { class: 'panel-head' }, h('div', null, h('strong', null, `Replaced ${dateTime(v.at)}`), v.by && h('span', { class: 'quiet' }, ` by ${v.by}`)), h('button', { class: 'btn small', onclick: action(async () => {
        await post(`/history/${v.id}/restore`);
        guard(null);
        document.querySelector('dialog.drawer')?.close();
        toast('Old version is live again');
        go(`apis/${item.id}`, true);
      }) }, 'Bring back')), h('pre', { class: 'code' }, v.api.sql))) : emptyState('No old versions', 'Each time you save, the previous version is kept here. The last 3 stay.'));
  }

  (item.params || []).forEach(addParam);
  f.sql.addEventListener('keydown', (e) => {
    if (e.key === 'Tab' && !e.shiftKey && f.sql.value) {
      e.preventDefault();
      f.sql.setRangeText('  ', f.sql.selectionStart, f.sql.selectionEnd, 'end');
      changed();
    }
  });

  const testSection = h('section', { class: 'test-panel' }, h('div', { class: 'panel-head' }, h('h3', null, 'Test'), h('span', { class: 'quiet' }, 'Runs what is on screen, even before saving. Ctrl + Enter')),
    testOn, testBox, h('div', { class: 'actions' }, runBtn), output);
  panes.query.append(
    h('section', null, h('h3', null, 'SQL'), h('div', { class: 'sql' }, lines, f.sql), check),
    h('section', null, h('div', { class: 'panel-head' }, h('h3', null, 'Parameters'), h('button', { type: 'button', class: 'btn small', onclick: () => { addParam({ type: 'string' }); params.lastChild.querySelector('input').focus(); changed(); } }, icon('plus'), 'Add parameter')),
      h('div', { class: 'scroll' }, h('table', { class: 'params' }, h('thead', null, h('tr', null, ['Name', 'Type', 'Other names', 'If not sent', 'Required', 'Match part', ''].map((t) => h('th', null, t)))), params)), paramNote),
    testSection);
  panes.settings.append(
    h('section', null, h('h3', null, 'About'), h('div', { class: 'field-row' }, field('Description', f.description), field('Folder', f.group, 'Left empty, the folder comes from the name: matka/test goes in matka. Write / to keep it outside every folder.'))),
    h('section', null, h('h3', null, 'Speed'), h('div', { class: 'field-row' }, cacheField, field('Time limit (seconds)', f.timeout, 'A query still running after this is stopped.'))));
  const access = h('section', { class: 'stack' });
  const setKeyCount = (n) => {
    if (n === keyCount) return;
    keyCount = n;
    showTab(openTab);
  };
  const keyRow = (name, note, off, ...buttons) => h('li', { class: off ? 'off' : null }, h('div', null, h('strong', null, name), h('span', { class: 'quiet' }, note)), h('div', { class: 'actions' }, buttons));
  const small = (label, name, onclick, more = '') => h('button', { type: 'button', class: `btn small ${more}`, 'aria-label': `${label}: ${name}`, onclick }, label);

  function drawKeys(rows, open) {
    access.replaceChildren(
      h('div', null, h('h3', null, 'Who can call this API'),
        h('p', { class: 'quiet' }, open ? 'Now: the API key from the setup. Create keys here to give each person or app their own; then only those work for this API.'
          : 'Only the keys below. The API key from the setup does not work for this API.')),
      h('div', { class: 'key-add' }, keyName, h('button', { type: 'button', class: 'btn', onclick: () => addKey() }, icon('plus'), isNew ? 'Add key' : 'Create key')),
      rows.length ? h('ul', { class: 'copy-list key-list' }, rows) : '');
    setKeyCount(rows.length);
  }
  function drawPending() {
    drawKeys(pending.map((name, i) => keyRow(name, 'Made when you create the API', false, small('Remove', name, () => { pending.splice(i, 1); drawPending(); }))), !pending.length);
  }
  async function loadKeys() {
    const { data } = await api('/keys', { signal });
    const mine = data.filter((k) => k.apis.includes(item.id));
    const change = (k, body) => api(`/keys/${k.id}`, { method: 'PUT', body: JSON.stringify(body) });
    drawKeys(mine.map((k) => keyRow(k.name, `Ends in ${k.tail}, made ${dateTime(k.createdAt)}${k.enabled ? '' : '. Switched off'}`, !k.enabled,
      h('label', { class: 'switch' }, h('input', { type: 'checkbox', role: 'switch', checked: k.enabled, 'aria-label': `${k.name} works`, onchange: action(async (e) => {
        const enabled = e.target.checked;
        try {
          await change(k, { enabled });
          toast(`${k.name} is ${enabled ? 'on' : 'off'}`);
        } finally {
          await loadKeys();
        }
      }) })),
      small('New key text', k.name, action(async () => {
        if (!(await confirmBox(`New key text for ${k.name}?`, 'The present text stops working straight away.', 'Make new text'))) return;
        const r = await post(`/keys/${k.id}/renew`);
        await showKeys([{ name: k.name, key: r.key }]);
        await loadKeys();
      })),
      small('Delete', k.name, action(async () => {
        const last = mine.length === 1;
        if (!(await confirmBox(`Delete the key ${k.name}?`, `Whoever uses it can no longer call this API.${last ? ' It is the last key, so the API key from the setup works for this API again.' : ''}`, 'Delete key'))) return;
        const others = k.apis.filter((id) => id !== item.id);
        // A key can also belong to other APIs; it stays there.
        if (others.length) await change(k, { apis: others });
        else await api(`/keys/${k.id}`, { method: 'DELETE' });
        toast(`${k.name} deleted`);
        await loadKeys();
      }), 'danger-text'))), !mine.length);
  }
  const addKey = action(async () => {
    const name = keyName.value.trim();
    if (!name) {
      keyName.focus();
      return;
    }
    if (isNew) {
      if (pending.some((n) => n.toLowerCase() === name.toLowerCase())) throw new Error(`There is already a key named ${name}`);
      pending.push(name);
      keyName.value = '';
      drawPending();
      keyName.focus();
      return;
    }
    if (!keyCount && !(await confirmBox('Give this API its own key?', 'From now on only its own keys work here. Apps that call this API with the API key from the setup stop until they get the new key.', 'Create key', false))) return;
    const r = await post('/keys', { name, apis: [item.id] });
    keyName.value = '';
    await showKeys([{ name: r.data.name, key: r.key }]);
    await loadKeys();
  });
  if (isNew) drawPending();
  else loadKeys().catch((err) => signal.aborted || access.replaceChildren(h('p', { class: 'form-error' }, err.message)));
  panes.keys.append(access);
  panes.call.append(h('section', null, codeBox));

  const form = h('form', { onsubmit: (e) => { e.preventDefault(); action(save)(); }, oninput: (e) => testBox.contains(e.target) || access.contains(e.target) || changed(), onchange: (e) => testBox.contains(e.target) || access.contains(e.target) || changed() },
    h('header', { class: 'editor-head' }, h('div', null, title, dirty),
      h('div', { class: 'actions' },
        h('label', { class: 'switch' }, f.enabled, h('span', null, 'Live')),
        !isNew && h('button', { type: 'button', class: 'btn quiet-btn', onclick: action(versions) }, 'Old versions'),
        !isNew && h('button', { type: 'button', class: 'btn quiet-btn', onclick: () => { sessionStorage.setItem('rm-copy', JSON.stringify({ ...read(), name: `${f.name.value.trim()}-copy` })); go('apis/new'); } }, 'Duplicate'),
        !isNew && h('button', { type: 'button', class: 'btn quiet-btn danger-text', onclick: action(async () => {
          if (!(await deleteApi(item))) return;
          guard(null);
          go('apis');
        }) }, 'Delete'),
        h('button', { type: 'button', class: 'btn', onclick: () => run() }, 'Run test'),
        h('button', { type: 'submit', class: 'btn primary' }, isNew ? 'Create API' : 'Save'))),
    h('div', { class: 'request' },
      h('div', { class: 'request-bar' }, f.method, h('span', { class: 'request-host' }, `${location.origin}/api/`), f.name,
        h('button', { type: 'button', class: 'btn small', onclick: () => copy(samples(f.name.value.trim().replace(/^\/+|\/+$/g, ''), readParams(), 'GET').Link, 'Link copied') }, 'Copy link')),
      methodHelp),
    runsOn,
    tabs, Object.values(panes),
    h('datalist', { id: 'store-codes' }, (storeCodes || []).map((c) => h('option', { value: c }))),
    h('datalist', { id: 'groups' }, [...new Set([...folders, ...list.map(folderOf)].flatMap((path) => splitFolder(path).map((_, i, all) => all.slice(0, i + 1).join('/'))))].sort().map((g) => h('option', { value: g }))),
    h('datalist', { id: 'default-tokens' }, tokens.map((t) => h('option', { value: t }, TOKEN_LABEL[t] || t))));

  // The browser cannot point at a wrong value inside a closed tab, so open that tab first.
  form.addEventListener('invalid', (e) => {
    const name = Object.keys(panes).find((k) => panes[k].contains(e.target));
    if (name && panes[name].hidden) showTab(name);
  }, true);
  root.replaceChildren(form);
  drawRunsOn();
  showTab(isNew ? 'query' : openTab);
  // Keep the open API in step, so saving it does not bring the old folder back.
  document.addEventListener('folder-renamed', ({ detail: { from, to } }) => {
    const now = folderOf({ group: f.group.value, name: f.name.value });
    if (now !== from && !now.startsWith(`${from}/`)) return;
    const wasDirty = isDirty();
    f.group.value = splitFolder(to + now.slice(from.length)).join('/');
    if (!wasDirty) saved = JSON.stringify(read());
    changed();
  }, { signal });
  document.addEventListener('api-moved', ({ detail }) => {
    if (detail.id !== item.id) return;
    f.group.value = detail.group || '';
    // Other unsaved edits stay unsaved.
    saved = JSON.stringify({ ...JSON.parse(saved), group: f.group.value });
    changed();
  }, { signal });
  saved = JSON.stringify(read());
  guard(isDirty);
  changed();
  if (isNew) {
    f.name.focus();
    f.name.setSelectionRange(f.name.value.length, f.name.value.length);
  }
  document.addEventListener('keydown', (e) => {
    if (!(e.ctrlKey || e.metaKey) || document.querySelector('dialog[open]')) return;
    if (e.key === 's') { e.preventDefault(); form.requestSubmit(); }
    if (e.key === 'Enter') { e.preventDefault(); run(); }
  }, { signal });
}
