/** Small DOM and formatting helpers. Text always goes in as text, never as HTML. */
export function h(tag, props, ...children) {
  const svg = ['svg', 'path', 'g', 'rect', 'line', 'text', 'circle'].includes(tag);
  const el = svg ? document.createElementNS('http://www.w3.org/2000/svg', tag) : document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'value' || k === 'checked' || k === 'hidden') el[k] = v;
    else if (k === 'style') el.style.cssText = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  el.append(...children.flat(Infinity).filter((c) => c != null && c !== false));
  return el;
}

const ICONS = {
  overview: 'M4 20V10M10 20V4M16 20v-8M22 20v-5',
  apis: 'M8 6l-6 6 6 6M16 6l6 6-6 6',
  keys: 'M8 11a4 4 0 100 8 4 4 0 000-8zM10.8 12.2L20 3M16 7l3 3',
  requests: 'M4 6h16M4 12h16M4 18h10',
  stores: 'M3 10l2-6h14l2 6M4 10v10h16V10M9 20v-6h6v6',
  system: 'M12 9a3 3 0 100 6 3 3 0 000-6zM12 2v4M12 18v4M2 12h4M18 12h4M5 5l3 3M16 16l3 3M19 5l-3 3M8 16l-3 3',
  alerts: 'M6 17V11a6 6 0 1112 0v6l2 2H4zM10 22h4',
  theme: 'M21 13A9 9 0 1111 3a7 7 0 0010 10z',
  logout: 'M10 4H4v16h6M15 8l4 4-4 4M19 12H9',
  plus: 'M12 5v14M5 12h14',
  close: 'M6 6l12 12M18 6L6 18',
  up: 'M12 19V5M6 11l6-6 6 6',
  folder: 'M3 6h6l2 3h10v10H3z',
  folderPlus: 'M3 6h6l2 3h10v10H3zM12 11.5v5M9.5 14h5',
  copy: 'M9 9h11v11H9zM5 15H4V4h11v1',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5',
  edit: 'M4 20h4L19 9l-4-4L4 16v4z',
};
export const icon = (name) =>
  h('svg', { viewBox: '0 0 24 24', class: 'icon', 'aria-hidden': 'true' }, h('path', { d: ICONS[name] }));

export async function api(path, options = {}) {
  let res;
  try {
    res = await fetch(`/admin${path}`, {
      credentials: 'same-origin',
      ...options,
      headers: options.body != null ? { 'Content-Type': 'application/json' } : {},
    });
  } catch (err) {
    if (err.name === 'AbortError') throw err;
    throw new Error('RM Server is not answering. It may be restarting.');
  }
  const data = await res.json().catch(() => ({}));
  if (res.status === 401 && path !== '/login') document.dispatchEvent(new Event('signed-out'));
  if (!res.ok) {
    throw Object.assign(new Error(data.message || `Server answered ${res.status}`), { status: res.status, ...data });
  }
  return data;
}
export const post = (path, body, options) => api(path, { method: 'POST', body: JSON.stringify(body || {}), ...options });

let toastTimer;
export function toast(message, bad = false) {
  const el = document.getElementById('toast');
  el.textContent = message;
  el.classList.toggle('bad', bad);
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.hidden = true), bad ? 6000 : 2600);
}
/** Run an async action from a button; show its error, block double clicks. */
export function action(fn) {
  return async (e) => {
    const btn = e?.currentTarget;
    if (btn) btn.disabled = true;
    try {
      await fn(e);
    } catch (err) {
      if (err.name !== 'AbortError') toast(err.message, true);
    } finally {
      if (btn) btn.disabled = false;
    }
  };
}

export async function copy(text, what = 'Copied') {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Clipboard API needs HTTPS or localhost; this works over the LAN too.
    const t = h('textarea', { style: 'position:fixed;opacity:0' });
    t.value = text;
    document.body.append(t);
    t.select();
    document.execCommand('copy');
    t.remove();
  }
  toast(what);
}

export function download(name, text, type = 'text/csv') {
  const url = URL.createObjectURL(new Blob([type === 'text/csv' ? '\ufeff' : '', text], { type }));
  h('a', { href: url, download: name }).click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
export function toCsv(rows) {
  if (!rows.length) return '';
  const cols = [...new Set(rows.flatMap(Object.keys))];
  const cell = (v) => {
    let s = v == null ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v);
    // Excel would run text starting with these as a formula.
    if (typeof v === 'string' && /^[=+\-@]/.test(s) && Number.isNaN(Number(s))) s = `'${s}`;
    return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  return [cols.map(cell), ...rows.map((r) => cols.map((c) => cell(r[c])))].map((r) => r.join(',')).join('\r\n');
}

export const num = (n) => Number(n || 0).toLocaleString('en-IN');
export const ms = (n) => (n == null ? '–' : n < 1000 ? `${Math.round(n)} ms` : `${(n / 1000).toFixed(n < 10000 ? 1 : 0)} s`);
export const bytes = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(0)} KB` : n < 1073741824 ? `${(n / 1048576).toFixed(1)} MB` : `${(n / 1073741824).toFixed(1)} GB`);
export const pct = (a, b) => (b ? `${((a / b) * 100).toFixed(a / b < 0.1 && a ? 1 : 0)}%` : '0%');
export const clock = (t, seconds = true) =>
  new Date(t).toLocaleTimeString('en-IN', { hour: '2-digit', minute: '2-digit', second: seconds ? '2-digit' : undefined, hour12: false });
export const dateTime = (t) => new Date(t).toLocaleString('en-IN', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false });
export function duration(sec) {
  if (sec < 60) return `${Math.max(0, Math.round(sec))} sec`;
  if (sec < 3600) return `${Math.floor(sec / 60)} min`;
  if (sec < 86400) return `${Math.floor(sec / 3600)} h ${Math.floor((sec % 3600) / 60)} min`;
  const days = Math.floor(sec / 86400);
  return `${days} ${days === 1 ? 'day' : 'days'} ${Math.floor((sec % 86400) / 3600)} h`;
}
export const ago = (t) => (t ? (Date.now() - t < 5000 ? 'just now' : `${duration((Date.now() - t) / 1000)} ago`) : 'never');

export const OUTCOMES = {
  ok: 'Data returned',
  empty: 'No data found',
  rejected: 'Wrong request',
  failed: 'Failed',
};
export function outcomeOf(r) {
  if (r.status < 400) return 'ok';
  if (r.code === 'NO_DATA') return 'empty';
  return r.status >= 500 ? 'failed' : 'rejected';
}
export const badge = (kind, text) => h('span', { class: `badge ${kind}` }, h('i', { 'aria-hidden': 'true' }), text || OUTCOMES[kind]);

export function pageHead(title, ...actions) {
  return h('header', { class: 'page-head' }, h('h1', null, title), h('div', { class: 'actions' }, actions));
}
/** The part of a page that stays in place while the rest scrolls. */
export const pageTop = (...content) => h('div', { class: 'page-top' }, content);
export function segmented(options, value, onpick, label) {
  const el = h('div', { class: 'segmented', role: 'group', 'aria-label': label });
  const draw = (now) =>
    el.replaceChildren(
      ...options.map(([v, text]) =>
        h('button', { type: 'button', 'aria-pressed': String(v === now), onclick: () => { draw(v); onpick(v); } }, text)
      )
    );
  draw(value);
  return el;
}
export const emptyState = (title, text, ...extra) =>
  h('div', { class: 'blank' }, h('h3', null, title), h('p', null, text), extra);

export function drawer(title, ...content) {
  const dlg = h('dialog', { class: 'drawer', 'aria-label': title });
  dlg.append(
    h('header', null, h('h2', null, title),
      h('button', { type: 'button', class: 'btn icon-only', 'aria-label': 'Close', onclick: () => dlg.close() }, icon('close'))),
    h('div', { class: 'drawer-body' }, content)
  );
  dlg.addEventListener('click', (e) => e.target === dlg && dlg.close());
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
  return dlg;
}
export function confirmBox(title, text, yes, danger = true) {
  return new Promise((resolve) => {
    let answer = false;
    const dlg = h('dialog', { class: 'confirm' },
      h('h2', null, title), h('p', null, text),
      h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'),
        h('button', { type: 'button', class: `btn ${danger ? 'danger' : 'primary'}`, onclick: () => { answer = true; dlg.close(); } }, yes)));
    dlg.addEventListener('close', () => { dlg.remove(); resolve(answer); });
    document.body.append(dlg);
    dlg.showModal();
  });
}

/** Ask for one line of text. Resolves to null when cancelled. */
export function promptBox(title, text, value, yes) {
  return new Promise((resolve) => {
    let answer = null;
    const input = h('input', { value, 'aria-label': title });
    const dlg = h('dialog', { class: 'confirm' },
      h('form', { onsubmit: (e) => { e.preventDefault(); answer = input.value.trim(); dlg.close(); } },
        h('h2', null, title), h('p', null, text), input,
        h('div', { class: 'actions' },
          h('button', { type: 'button', class: 'btn', onclick: () => dlg.close() }, 'Cancel'),
          h('button', { type: 'submit', class: 'btn primary' }, yes))));
    dlg.addEventListener('close', () => { dlg.remove(); resolve(answer); });
    document.body.append(dlg);
    dlg.showModal();
    input.select();
  });
}

/** Repeat while the page is open and visible; never overlaps itself. */
export function poll(fn, every, signal) {
  let timer;
  const tick = async () => {
    if (!document.hidden) await fn().catch(() => {});
    if (!signal.aborted) timer = setTimeout(tick, every);
  };
  timer = setTimeout(tick, every);
  signal.addEventListener('abort', () => clearTimeout(timer));
}
