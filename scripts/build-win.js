/**
 * npm run dist:win: test, build the Windows installer, and make sure no key is inside it.
 * Publishing happens on GitHub: see .github/workflows/release.yml
 */
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const dotenv = require('dotenv');
const pkg = require('../package.json');

const root = path.join(__dirname, '..');
const repo = (pkg.updates?.repo || '').trim();
const installer = `RM-Server-Setup-${pkg.version}.exe`;
const dist = path.join(root, 'dist');

function fail(message) {
  console.error(`\n${message}\n`);
  process.exit(1);
}
const run = (cmd, args) => execFileSync(cmd, args, { cwd: root, stdio: 'inherit' });

run(process.execPath, ['--test', 'test/core.test.js', 'test/tray.test.js']);

const builder = path.join(root, 'node_modules', 'electron-builder', 'cli.js');
const args = [builder, '--win', 'nsis', '--x64', '--publish', 'never'];
if (repo) {
  args.push('-c.publish.provider=generic', `-c.publish.url=https://github.com/${repo}/releases/latest/download`);
}
run(process.execPath, args);

/** The installer is public: refuse to go on if any real key from .env ended up in the app. */
const envFile = path.join(root, '.env');
const secrets = Object.entries(fs.existsSync(envFile) ? dotenv.parse(fs.readFileSync(envFile)) : {})
  .filter(([k, v]) => /KEY|PASSWORD|SECRET|TOKEN/.test(k) && v.trim().length >= 6);
const packed = path.join(dist, 'win-unpacked', 'resources');
for (const name of fs.readdirSync(packed, { recursive: true })) {
  const file = path.join(packed, name);
  if (!fs.statSync(file).isFile()) continue;
  if (path.basename(file) === '.env') fail(`A .env file is inside the app: ${file}`);
  const data = fs.readFileSync(file);
  for (const [key, value] of secrets) {
    if (data.includes(value.trim())) fail(`${key} from .env was found inside ${file}. Nothing was published.`);
  }
}
console.log('Checked: no keys inside the installer.');

if (!repo) console.log('Automatic updates are off in this build: "updates.repo" in package.json is empty.');
console.log(`Ready: dist/${installer}`);
