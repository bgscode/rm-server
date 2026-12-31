const crypto = require('crypto');
const bus = require('../bus');

const COOKIE = 'rm_admin';
const SESSION_MS = 24 * 60 * 60 * 1000;
const FAIL_LIMIT = 5;
const BLOCK_MS = 30 * 60 * 1000;
const lockouts = new Map();

function expectedKey() {
  return (process.env.RM_API_KEY || '').trim();
}

function sessionSecret() {
  const key = expectedKey() || 'rm-admin-unconfigured';
  return crypto.createHash('sha256').update(key).digest();
}

function setLockout(ip, row) {
  if (row) lockouts.set(ip, row);
  else lockouts.delete(ip);
}
bus.subscribe('lockout', ({ ip, row }) => setLockout(ip, row));

function clientIp(req) {
  let ip = '';
  if (process.env.TRUST_PROXY === '1') {
    const xf = req.headers['x-forwarded-for'];
    if (xf) ip = String(xf).split(',')[0].trim();
  }
  if (!ip) ip = (req.socket && req.socket.remoteAddress) || req.ip || 'unknown';
  if (ip.startsWith('::ffff:')) ip = ip.slice(7);
  return ip;
}

function lockState(ip) {
  const now = Date.now();
  let row = lockouts.get(ip);
  if (!row) {
    if (lockouts.size > 10000) lockouts.clear();
    row = { fails: 0, blockedUntil: 0 };
    lockouts.set(ip, row);
  }
  if (row.blockedUntil && row.blockedUntil <= now) {
    row.fails = 0;
    row.blockedUntil = 0;
  }
  return row;
}

function isBlocked(ip) {
  const row = lockState(ip);
  if (row.blockedUntil > Date.now()) {
    return {
      blocked: true,
      retryAfterSec: Math.ceil((row.blockedUntil - Date.now()) / 1000),
    };
  }
  return { blocked: false, retryAfterSec: 0 };
}

function recordFailure(ip) {
  const row = lockState(ip);
  row.fails += 1;
  if (row.fails >= FAIL_LIMIT) {
    row.blockedUntil = Date.now() + BLOCK_MS;
    row.fails = 0;
  }
  bus.publish('lockout', { ip, row });
  return isBlocked(ip);
}

function recordSuccess(ip) {
  if (lockouts.delete(ip)) bus.publish('lockout', { ip, row: null });
}

function parseCookies(req) {
  const header = req.headers.cookie || '';
  const out = {};
  for (const part of header.split(';')) {
    const idx = part.indexOf('=');
    if (idx < 0) continue;
    const name = part.slice(0, idx).trim();
    const value = part.slice(idx + 1).trim();
    try {
      out[name] = decodeURIComponent(value);
    } catch {
      out[name] = value;
    }
  }
  return out;
}

function sign(payload) {
  return crypto.createHmac('sha256', sessionSecret()).update(payload).digest('hex');
}

function makeSessionToken() {
  const exp = Date.now() + SESSION_MS;
  const nonce = crypto.randomBytes(12).toString('hex');
  const payload = `${exp}.${nonce}`;
  return { token: `${payload}.${sign(payload)}`, exp };
}

function readSession(req) {
  const token = parseCookies(req)[COOKIE];
  if (!token) return null;
  const parts = token.split('.');
  if (parts.length !== 3) return null;
  const [expRaw, nonce, sig] = parts;
  const payload = `${expRaw}.${nonce}`;
  const expected = sign(payload);
  const a = Buffer.from(sig);
  const b = Buffer.from(expected);
  if (a.length !== b.length || !crypto.timingSafeEqual(a, b)) return null;
  const exp = Number(expRaw);
  if (!Number.isFinite(exp) || exp <= Date.now()) return null;
  return { exp };
}

function cookieOptions(req, maxAgeSec) {
  const proto = (req.headers['x-forwarded-proto'] || '').toString().split(',')[0].trim();
  const secure = req.secure || proto === 'https';
  const parts = [
    `${COOKIE}=`,
    'Path=/admin',
    'HttpOnly',
    'SameSite=Lax',
    `Max-Age=${maxAgeSec}`,
  ];
  if (secure) parts.push('Secure');
  return parts;
}

function setSessionCookie(req, res, token) {
  const parts = cookieOptions(req, Math.floor(SESSION_MS / 1000));
  parts[0] = `${COOKIE}=${encodeURIComponent(token)}`;
  res.setHeader('Set-Cookie', parts.join('; '));
}

function clearSessionCookie(req, res) {
  const parts = cookieOptions(req, 0);
  parts[0] = `${COOKIE}=`;
  res.setHeader('Set-Cookie', parts.join('; '));
}

function keysMatch(provided) {
  const expected = expectedKey();
  if (!expected) return false;
  const a = Buffer.from(String(provided || ''));
  const b = Buffer.from(expected);
  return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function providedApiKey(req) {
  const headerKey = (req.headers['x-api-key'] || '').toString().trim();
  if (headerKey) return headerKey;
  const auth = (req.headers.authorization || '').toString().trim();
  const match = auth.match(/^(?:Bearer|ApiKey)\s+(.+)$/i);
  return match ? match[1].trim() : '';
}

function formatClock(sec) {
  const s = Math.max(0, Math.ceil(Number(sec) || 0));
  const m = Math.floor(s / 60);
  const r = s % 60;
  return `${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`;
}

function blockResponse(res, retryAfterSec) {
  res.setHeader('Retry-After', String(retryAfterSec));
  return res.status(429).json({
    error: 'Too Many Requests',
    message: `Blocked. Try again in ${formatClock(retryAfterSec)}`,
    retryAfterSec,
  });
}

function requireAdmin(req, res, next) {
  if (!expectedKey()) {
    return res.status(503).json({
      error: 'Service Unavailable',
      message: 'API key auth is not configured',
    });
  }

  const ip = clientIp(req);
  const blocked = isBlocked(ip);
  if (blocked.blocked) return blockResponse(res, blocked.retryAfterSec);

  if (readSession(req)) return next();

  const key = providedApiKey(req);
  if (key && keysMatch(key)) {
    recordSuccess(ip);
    return next();
  }
  if (key) {
    const after = recordFailure(ip);
    if (after.blocked) return blockResponse(res, after.retryAfterSec);
  }

  return res.status(401).json({
    error: 'Unauthorized',
    message: 'Sign in required',
  });
}

function loginHandler(req, res) {
  if (!expectedKey()) {
    return res.status(503).json({
      error: 'Service Unavailable',
      message: 'API key auth is not configured',
    });
  }

  const ip = clientIp(req);
  const blocked = isBlocked(ip);
  if (blocked.blocked) return blockResponse(res, blocked.retryAfterSec);

  const key = String((req.body && req.body.apiKey) || providedApiKey(req) || '').trim();
  if (!key || !keysMatch(key)) {
    const after = recordFailure(ip);
    if (after.blocked) return blockResponse(res, after.retryAfterSec);
    const left = Math.max(0, FAIL_LIMIT - lockState(ip).fails);
    return res.status(401).json({
      error: 'Unauthorized',
      message: `Wrong key · ${left} left`,
      attemptsLeft: left,
    });
  }

  recordSuccess(ip);
  const { token, exp } = makeSessionToken();
  setSessionCookie(req, res, token);
  return res.json({
    message: 'Signed in',
    expiresAt: new Date(exp).toISOString(),
  });
}

function logoutHandler(req, res) {
  clearSessionCookie(req, res);
  return res.json({ message: 'Signed out' });
}

function sessionHandler(req, res) {
  const session = readSession(req);
  if (!session) {
    return res.status(401).json({
      error: 'Unauthorized',
      message: 'Sign in required',
    });
  }
  return res.json({
    ok: true,
    expiresAt: new Date(session.exp).toISOString(),
  });
}

function lockStatusHandler(req, res) {
  const ip = clientIp(req);
  const blocked = isBlocked(ip);
  const row = lockState(ip);
  return res.json({
    blocked: blocked.blocked,
    retryAfterSec: blocked.retryAfterSec,
    attemptsLeft: blocked.blocked ? 0 : Math.max(0, FAIL_LIMIT - row.fails),
  });
}

module.exports = {
  requireAdmin,
  loginHandler,
  logoutHandler,
  sessionHandler,
  lockStatusHandler,
  clientIp,
};
