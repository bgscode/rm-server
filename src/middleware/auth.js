const crypto = require('crypto');
const { ApiError } = require('../errors');
const { sendError } = require('../dynamic-runner');
const { clientIp } = require('./admin-auth');

/** Note a rejected caller at most once per IP every 10 seconds, so a bot cannot flood the log. */
const lastNoted = new Map();
const NOTE_EVERY_MS = 10000;

function reject(req, res, err) {
  const ip = clientIp(req);
  const now = Date.now();
  if (now - (lastNoted.get(ip) || 0) >= NOTE_EVERY_MS) {
    if (lastNoted.size > 5000) lastNoted.clear();
    lastNoted.set(ip, now);
    return sendError(req, res, err);
  }
  return res.status(err.status).json({
    success: false,
    error: 'Unauthorized',
    code: err.code,
    message: err.message,
    hint: err.hint,
    requestId: req.rm.id,
  });
}

/**
 * Require X-API-Key (or Authorization: Bearer / ApiKey) matching RM_API_KEY.
 */
function requireApiKey(req, res, next) {
  const expected = (process.env.RM_API_KEY || '').trim();
  if (!expected) {
    return sendError(
      req,
      res,
      new ApiError(503, 'AUTH_NOT_CONFIGURED', 'API key auth is not configured', {
        hint: 'Set RM_API_KEY in the .env file and restart RM Server.',
      })
    );
  }

  let provided = (req.headers['x-api-key'] || '').toString().trim();
  if (!provided) {
    const match = (req.headers.authorization || '').toString().trim().match(/^(?:Bearer|ApiKey)\s+(.+)$/i);
    if (match) provided = match[1].trim();
  }

  if (!provided) {
    return reject(
      req,
      res,
      new ApiError(401, 'API_KEY_MISSING', 'Missing X-API-Key header', {
        hint: 'Send the API key in the X-API-Key header.',
      })
    );
  }

  const a = Buffer.from(provided);
  const b = Buffer.from(expected);
  if (a.length !== b.length || !crypto.timingSafeEqual(a, b)) {
    return reject(
      req,
      res,
      new ApiError(401, 'API_KEY_INVALID', 'Invalid API key', {
        hint: 'The key does not match RM_API_KEY on this server.',
      })
    );
  }
  return next();
}

module.exports = { requireApiKey };
