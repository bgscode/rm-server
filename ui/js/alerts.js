import { h, api, post, poll, pageHead, pageTop, num, ago, action, toast, emptyState } from './lib.js';
import { pickStores } from './store-picker.js';

const put = (path, body) => api(path, { method: 'PUT', body: JSON.stringify(body) });
const field = (label, input, help) => h('label', { class: 'field' }, h('span', null, label), input, help && h('small', null, help));
const toggle = (checked, label, onchange) => h('label', { class: 'switch' }, h('input', { type: 'checkbox', role: 'switch', checked, onchange }), h('span', null, label));

const TEMPLATE = 'Alert from RM Server: {{1}} Please check.';

export default async function alerts(view, { signal, guard }) {
  const body = h('div', { class: 'stack' });
  view.append(pageTop(pageHead('Alerts')), body);
  const d = await api('/settings', { signal });

  /* Store checks: saved at once */
  let checks = d.checks;
  let checkedAt = d.checkedAt;
  const checkBox = h('section', { class: 'panel' });
  const saveChecks = async (next) => {
    try {
      await put('/settings/checks', next);
      checks = next;
      toast('Saved');
    } finally {
      drawChecks();
    }
  };
  const choose = action(async () => {
    const stores = await pickStores(checks.stores, { title: 'Stores to check' });
    if (stores) await saveChecks({ ...checks, stores, enabled: true });
  });
  function drawChecks() {
    const minutes = h('select', { 'aria-label': 'How often', onchange: action(() => saveChecks({ ...checks, minutes: Number(minutes.value) })) },
      [...new Set([5, 10, 15, 30, 60, checks.minutes])].sort((a, b) => a - b).map((m) => h('option', { value: m, selected: m === checks.minutes }, `Every ${m} minutes`)));
    const n = checks.stores.length;
    checkBox.replaceChildren(
      h('div', { class: 'panel-head' }, h('h2', null, 'Automatic store checks'), n > 0 && toggle(checks.enabled, checks.enabled ? 'On' : 'Off', action((e) => saveChecks({ ...checks, enabled: e.target.checked })))),
      ...(n ? [
        h('p', { class: 'quiet' }, 'Only the stores you choose are checked and cause alerts. Leave out the ones that are always off.'),
        h('div', { class: 'actions spaced' }, h('strong', null, `${num(n)} ${n === 1 ? 'store' : 'stores'} chosen`), h('button', { type: 'button', class: 'btn small', onclick: choose }, 'Change stores'), minutes,
          h('span', { class: 'quiet' }, !checks.enabled ? 'Checks are off' : checkedAt ? `Last checked ${ago(checkedAt)}` : 'First check is running')),
      ] : [emptyState('No stores chosen', 'Choose the stores to check. Leave out the ones that are always off, so they never send an alert.', h('button', { type: 'button', class: 'btn primary', onclick: choose }, 'Choose stores'))]));
  }
  drawChecks();

  /* Messages: one form */
  let sent = d.sent;
  const a = d.alerts;
  const input = (value, props) => h('input', { value: value ?? '', spellcheck: 'false', autocomplete: 'off', ...props });
  const hours = (now, label) => h('select', { 'aria-label': label }, Array.from({ length: 24 }, (_, i) => h('option', { value: i, selected: i === now }, `${i % 12 || 12} ${i < 12 ? 'AM' : 'PM'}`)));
  const secret = (saved, hint) => input('', { type: 'password', autocomplete: 'new-password', placeholder: saved ? 'Saved. Leave empty to keep it' : hint });
  const f = {
    stores: h('input', { type: 'checkbox', checked: a.stores }), apis: h('input', { type: 'checkbox', checked: a.apis }),
    dayOnly: h('input', { type: 'checkbox', checked: a.dayOnly }), dayFrom: hours(a.dayFrom, 'Messages from'), dayTo: hours(a.dayTo, 'Messages until'),
    telegram: { token: secret(a.telegram.saved, '123456:ABC…'), chat: input(a.telegram.chat, { placeholder: '123456789' }) },
    whatsapp: { token: secret(a.whatsapp.saved, 'EAAG…'), phoneId: input(a.whatsapp.phoneId, { inputmode: 'numeric' }), to: input(a.whatsapp.to, { placeholder: '919876543210, 919812345678' }), template: input(a.whatsapp.template, { placeholder: 'rm_server_alert' }), language: input(a.whatsapp.language || 'en', { placeholder: 'en' }) },
    email: { host: input(a.email.host || 'smtp.gmail.com'), port: input(a.email.port || 587, { type: 'number', min: 1, max: 65535 }), user: input(a.email.user, { type: 'email', placeholder: 'you@gmail.com' }), password: secret(a.email.saved, 'App password'), to: input(a.email.to, { placeholder: 'owner@example.com, manager@example.com' }) },
  };
  const on = Object.fromEntries(['telegram', 'whatsapp', 'email'].map((k) => [k, h('input', { type: 'checkbox', role: 'switch', checked: a[k].enabled })]));
  const read = () => ({
    stores: f.stores.checked, apis: f.apis.checked, dayOnly: f.dayOnly.checked, dayFrom: Number(f.dayFrom.value), dayTo: Number(f.dayTo.value),
    ...Object.fromEntries(Object.keys(on).map((k) => [k, { enabled: on[k].checked, ...Object.fromEntries(Object.entries(f[k]).map(([n, el]) => [n, el.type === 'number' ? Number(el.value) || 0 : el.value.trim()])) }])),
  });
  let saved = JSON.stringify(read());
  const dirty = () => JSON.stringify(read()) !== saved;
  guard(dirty);
  async function save() {
    await put('/settings/alerts', read());
    for (const el of [f.telegram.token, f.whatsapp.token, f.email.password]) {
      if (el.value) el.placeholder = 'Saved. Leave empty to keep it';
      el.value = '';
    }
    saved = JSON.stringify(read());
  }

  const status = Object.fromEntries(Object.keys(on).map((k) => [k, h('p', { class: 'quiet', role: 'status' })]));
  function drawSent() {
    for (const [k, el] of Object.entries(status)) {
      const s = sent[k];
      el.className = s && !s.ok ? 'form-error' : 'quiet';
      el.textContent = !s ? '' : s.ok ? `Last message sent ${ago(s.at)}` : `Not sent, ${ago(s.at)}: ${s.error}`;
    }
  }
  drawSent();

  const chats = h('div', { class: 'actions' });
  const findChat = action(async () => {
    const { data } = await post('/settings/alerts/telegram-chats', { token: f.telegram.token.value.trim() });
    if (!data.length) throw new Error('No chat found. Open your bot in Telegram, send it any message, then press this again.');
    chats.replaceChildren(...data.map((c) => h('button', { type: 'button', class: 'btn small', onclick: () => { f.telegram.chat.value = c.id; chats.replaceChildren(); } }, c.name)));
  });
  const steps = (...list) => h('details', { class: 'how' }, h('summary', null, 'How to set it up'), h('ol', null, list.map((s) => h('li', null, s))));

  const channel = (key, title, help, ...fields) => {
    const details = h('div', { class: 'stack', hidden: !on[key].checked }, help, fields,
      h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn small', onclick: action(async () => {
        await save();
        try {
          await post('/settings/alerts/test', { channel: key });
          toast('Test message sent');
        } finally {
          ({ sent } = await api('/settings', { signal }));
          drawSent();
        }
      }) }, 'Save and send a test'), status[key]));
    on[key].addEventListener('change', () => { details.hidden = !on[key].checked; });
    return h('section', { class: 'panel' }, h('div', { class: 'panel-head flat' }, h('h2', null, title), h('label', { class: 'switch' }, on[key], h('span', null, 'Use'))), details);
  };

  const form = h('form', { class: 'stack', novalidate: true, onsubmit: (e) => { e.preventDefault(); action(async () => { await save(); toast('Saved'); })(); } },
    h('section', { class: 'panel' }, h('div', { class: 'panel-head' }, h('h2', null, 'Send a message when')),
      h('div', { class: 'ticks' },
        h('label', null, f.stores, h('span', null, 'a checked store goes offline, stays offline (every hour), or comes back')),
        h('label', null, f.apis, h('span', null, 'an API fails 5 times within 10 minutes'))),
      h('div', { class: 'day-only' }, h('label', null, f.dayOnly, h('span', null, 'Only in the day, from')), f.dayFrom, h('span', null, 'to'), f.dayTo,
        h('small', { class: 'quiet' }, 'At night nothing is sent. What is still wrong in the morning is told then.')),
      h('p', { class: 'quiet' }, 'You are always told when the daily backup fails. If the internet is down, the message waits and goes out when it is back.')),
    channel('telegram', 'Telegram', steps('In Telegram, open @BotFather and send /newbot. It gives you a bot token.', 'Paste the token here.', 'Open your new bot and send it any message. For a group, add the bot to the group first.', 'Press “Find chat” and pick your chat.'),
      h('div', { class: 'field-row' }, field('Bot token', f.telegram.token), field('Chat ID', f.telegram.chat)),
      h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn small', onclick: findChat }, 'Find chat'), chats)),
    channel('whatsapp', 'WhatsApp', steps('You need a WhatsApp Business account on developers.facebook.com. Meta may charge for each message.', 'In WhatsApp Manager, create a template of the type Utility with exactly this text, and wait for its approval:', h('code', { class: 'secret' }, TEMPLATE), 'Copy the phone number ID and a permanent access token from the app’s WhatsApp settings.', 'Write numbers with the country code, like 919876543210.'),
      h('div', { class: 'field-row' }, field('Access token', f.whatsapp.token), field('Phone number ID', f.whatsapp.phoneId, 'The ID that Meta shows, not the phone number.')),
      h('div', { class: 'field-row' }, field('Template name', f.whatsapp.template), field('Template language', f.whatsapp.language, 'As in WhatsApp Manager, like en or en_US.')),
      field('Send to', f.whatsapp.to, 'Several numbers with commas.')),
    channel('email', 'Email', steps('For Gmail, switch on 2-Step Verification in your Google account.', 'Create an app password at myaccount.google.com/apppasswords and paste it here. Your usual password does not work.', 'For another mail service, ask it for its SMTP server and port.'),
      h('div', { class: 'field-row' }, field('Sender address', f.email.user), field('Password', f.email.password)),
      h('div', { class: 'field-row' }, field('Mail server', f.email.host), field('Port', f.email.port)),
      field('Send to', f.email.to, 'Several addresses with commas.')),
    h('div', { class: 'actions' }, h('button', { type: 'submit', class: 'btn primary' }, 'Save alerts')));
  body.append(checkBox, form);

  poll(async () => {
    const now = await api('/settings', { signal });
    ({ sent, checkedAt } = now);
    drawSent();
    if (!checkBox.contains(document.activeElement)) drawChecks();
  }, 10000, signal);
}
