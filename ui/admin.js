import { h, api, post, icon, toast, confirmBox } from './js/lib.js';
import { hideTip } from './js/charts.js';
import overview from './js/overview.js';
import apis from './js/apis.js';
import requests from './js/requests.js';
import stores from './js/stores.js';
import system from './js/system.js';

const PAGES = {
  overview: ['Overview', overview],
  apis: ['APIs', apis],
  requests: ['Requests', requests],
  stores: ['Stores', stores],
  system: ['System', system],
};
const $ = (id) => document.getElementById(id);
const gate = $('gate');
const appEl = $('app');

let page = null;
let unsaved = null;
let shownHash = '';

function go(path, force = false) {
  const hash = `#/${path}`;
  if (location.hash === hash) {
    if (force) render();
  } else location.hash = hash;
}

function render() {
  page?.abort();
  page = new AbortController();
  unsaved = null;
  hideTip();
  shownHash = location.hash;
  const [path, search] = location.hash.replace(/^#\/?/, '').split('?');
  const [name, param] = path.split('/');
  const key = PAGES[name] ? name : 'overview';
  $('nav').replaceChildren(...Object.entries(PAGES).map(([k, [label]]) =>
    h('a', { href: `#/${k}`, class: 'nav-link', 'aria-current': k === key ? 'page' : null, title: label }, icon(k), h('span', { class: 'nav-text' }, label))));
  document.title = `${PAGES[key][0]} – RM Server`;
  // A fresh element per visit, so a slow answer for the last page cannot land here.
  const view = h('main', { id: 'view', class: 'view', tabindex: -1 });
  $('view').replaceWith(view);
  PAGES[key][1](view, {
    signal: page.signal,
    param: param && decodeURIComponent(param),
    query: new URLSearchParams(search),
    go,
    guard: (fn) => (unsaved = fn),
  }).catch((err) => page.signal.aborted || toast(err.message, true));
}

window.addEventListener('hashchange', async () => {
  if (appEl.hidden || location.hash === shownHash) return;
  if (unsaved?.()) {
    const wanted = location.hash;
    history.replaceState(null, '', shownHash);
    if (!(await confirmBox('Leave without saving?', 'Your changes to this API will be lost.', 'Leave'))) return;
    unsaved = null;
    history.replaceState(null, '', wanted);
  }
  render();
});
window.addEventListener('beforeunload', (e) => unsaved?.() && e.preventDefault());

/* Theme */
function drawFoot() {
  const dark = document.documentElement.dataset.theme === 'dark';
  $('btnTheme').replaceChildren(icon('theme'), h('span', { class: 'nav-text' }, dark ? 'Light colours' : 'Dark colours'));
  $('btnLogout').replaceChildren(icon('logout'), h('span', { class: 'nav-text' }, 'Sign out'));
}
$('btnTheme').onclick = () => {
  const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
  document.documentElement.dataset.theme = next;
  localStorage.setItem('rm-theme', next);
  drawFoot();
};
drawFoot();

/* Sign in */
let lockTimer;
function loginError(text) {
  $('loginError').textContent = text || '';
  $('loginError').hidden = !text;
}
function lock(sec) {
  const until = Date.now() + sec * 1000;
  clearInterval(lockTimer);
  const tick = () => {
    const left = Math.ceil((until - Date.now()) / 1000);
    const locked = left > 0;
    $('btnLogin').disabled = locked;
    $('loginKey').disabled = locked;
    loginError(locked ? `Too many wrong keys. Try again in ${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}` : '');
    if (!locked) clearInterval(lockTimer);
  };
  tick();
  lockTimer = setInterval(tick, 1000);
}
function showLogin() {
  page?.abort();
  unsaved = null;
  document.querySelectorAll('dialog').forEach((d) => d.close());
  appEl.hidden = true;
  gate.hidden = false;
  $('loginKey').focus();
}
function showApp() {
  gate.hidden = true;
  appEl.hidden = false;
  render();
}
document.addEventListener('signed-out', () => {
  if (!appEl.hidden) {
    showLogin();
    loginError('Your sign-in ended. Enter the API key again.');
  }
});
$('loginForm').addEventListener('submit', async (e) => {
  e.preventDefault();
  loginError('');
  $('btnLogin').disabled = true;
  try {
    await post('/login', { apiKey: $('loginKey').value.trim() });
    $('loginKey').value = '';
    showApp();
  } catch (err) {
    if (err.retryAfterSec) return lock(err.retryAfterSec);
    loginError(Number.isFinite(err.attemptsLeft) ? `Wrong key. ${err.attemptsLeft} tries left.` : err.message);
  }
  $('btnLogin').disabled = false;
  return undefined;
});
$('btnLogout').onclick = async () => {
  if (unsaved?.() && !(await confirmBox('Sign out without saving?', 'Your changes to this API will be lost.', 'Sign out'))) return;
  await post('/logout').catch(() => {});
  showLogin();
};

try {
  await api('/session');
  showApp();
} catch {
  showLogin();
  const state = await api('/lock').catch(() => ({}));
  if (state.retryAfterSec > 0) lock(state.retryAfterSec);
}
