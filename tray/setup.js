/* global setup */
const form = document.getElementById('form');
const error = document.getElementById('error');
let suggested = '';

setup.defaults().then((d) => {
  form.yonolightUrl.value = d.yonolightUrl;
  form.port.value = d.port;
  suggested = d.newKey;
});
document.getElementById('generate').onclick = () => (form.apiKey.value = suggested);
const show = (result) => (error.textContent = result?.error || '');
document.getElementById('pick').onclick = async () => show(await setup.pickFile());
form.onsubmit = async (e) => {
  e.preventDefault();
  show(await setup.save(Object.fromEntries(new FormData(form))));
};
