/** Writes dist/update-mac.json, the list Mac computers read to find a new version. */
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { MANIFEST } = require('../tray/mac-updater');

const version = process.argv[2] || require('../package.json').version;
const dist = path.join(__dirname, '..', 'dist');
const files = {};
for (const arch of ['arm64', 'x64']) {
  const name = `RM-Server-${version}-${arch}.zip`;
  const data = fs.readFileSync(path.join(dist, name));
  files[arch] = { name, size: data.length, sha512: crypto.createHash('sha512').update(data).digest('base64') };
}
fs.writeFileSync(path.join(dist, MANIFEST), `${JSON.stringify({ version, files }, null, 2)}\n`);
console.log(`Ready: dist/${MANIFEST}`);
