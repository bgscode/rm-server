const { execFileSync } = require('child_process');
const path = require('path');

/**
 * Without a paid Apple certificate, give the Mac app a local (ad-hoc) signature.
 * Otherwise macOS calls the downloaded app "damaged" and offers no way to open it.
 */
exports.default = async function signMac(context) {
  if (context.electronPlatformName !== 'darwin') return;
  const app = path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.app`);
  execFileSync('codesign', ['--force', '--deep', '--sign', '-', app], { stdio: 'inherit' });
};
