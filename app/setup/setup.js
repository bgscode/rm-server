const { invoke } = window.__TAURI__.core;
const form = document.getElementById('form');
const error = document.getElementById('error');
let suggested = '';

invoke('setup_defaults').then((d) => {
  form.yonolightUrl.value = d.yonolightUrl;
  form.port.value = d.port;
  suggested = d.newKey;
});
/** On success the window closes by itself. */
const attempt = async (command, args) => {
  error.textContent = '';
  try {
    await invoke(command, args);
  } catch (message) {
    error.textContent = message;
  }
};
document.getElementById('generate').onclick = () => (form.apiKey.value = suggested);
document.getElementById('pick').onclick = () => attempt('setup_pick');
form.onsubmit = (e) => {
  e.preventDefault();
  attempt('setup_save', { form: Object.fromEntries(new FormData(form)) });
};
