import { h, api, post, icon, toast, confirmBox } from './js/lib.js';
import { hideTip } from './js/charts.js';
import overview from './js/overview.js';
import apis from './js/apis.js';
import keys from './js/keys.js';
import alerts from './js/alerts.js';
import requests from './js/requests.js';
import stores from './js/stores.js';
import system from './js/system.js';

const PAGES = {
  overview: ['Overview', overview],
  apis: ['APIs', apis],
  keys: ['Keys', keys],
  requests: ['Requests', requests],
  stores: ['Stores', stores],
  alerts: ['Alerts', alerts],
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
    if (!(await confirmBox('Leave without saving?', 'Your changes will be lost.', 'Leave'))) return;
    unsaved = null;
    history.replaceState(null, '', wanted);
  }
  render();
});
window.addEventListener('beforeunload', (e) => unsaved?.() && e.preventDefault());

/** Name of the person; empty for the admin */
let signedInAs = '';

/* Theme */
function drawFoot() {
  const dark = document.documentElement.dataset.theme === 'dark';
  $('btnTheme').replaceChildren(icon('theme'), h('span', { class: 'nav-text' }, dark ? 'Light colours' : 'Dark colours'));
  $('btnLogout').replaceChildren(icon('logout'), h('span', { class: 'nav-text' }, signedInAs ? `Sign out ${signedInAs}` : 'Sign out'));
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
    loginError(locked ? `Too many wrong tries. Try again in ${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}` : '');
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
  $('loginName').value = localStorage.getItem('rm-name') || '';
  $('loginKey').focus();
  api('/lock').then((l) => {
    $('loginNameField').hidden = !l.people;
    $('loginLabel').textContent = l.people ? 'Password' : l.passwordSet ? 'Admin password' : 'API key';
    $('loginHelp').textContent = l.people ? 'Use your own name and password. You stay signed in for 24 hours.' : l.passwordSet ? 'Use the admin password. You stay signed in for 24 hours.' : 'Use the API key set on this computer. You stay signed in for 24 hours.';
  }).catch(() => {});
}
function showApp() {
  gate.hidden = true;
  appEl.hidden = false;
  render();
  api('/session').then((s) => {
    signedInAs = s.admin ? '' : s.name;
    drawFoot();
  }).catch(() => {});
}
document.addEventListener('signed-out', () => {
  if (!appEl.hidden) {
    showLogin();
    loginError('Your sign-in ended. Please sign in again.');
  }
});
$('loginForm').addEventListener('submit', async (e) => {
  e.preventDefault();
  loginError('');
  $('btnLogin').disabled = true;
  try {
    const name = $('loginNameField').hidden ? '' : $('loginName').value.trim();
    await post('/login', { name, apiKey: $('loginKey').value.trim() });
    localStorage.setItem('rm-name', name);
    $('loginKey').value = '';
    showApp();
  } catch (err) {
    if (err.retryAfterSec) return lock(err.retryAfterSec);
    loginError(Number.isFinite(err.attemptsLeft) ? `That is not right. ${err.attemptsLeft} tries left.` : err.message);
  }
  $('btnLogin').disabled = false;
  return undefined;
});
$('btnLogout').onclick = async () => {
  if (unsaved?.() && !(await confirmBox('Sign out without saving?', 'Your changes will be lost.', 'Sign out'))) return;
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
