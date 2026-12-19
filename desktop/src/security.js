'use strict';

/**
 * Parse and validate the configured Commons base URL.
 * Allows only loopback HTTP (127.0.0.1 or localhost) or HTTPS without embedded credentials or hashes.
 */
function parseAllowedOrigin(rawUrl) {
  if (typeof rawUrl !== 'string') {
    throw new Error('Commons URL must be a string');
  }
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    throw new Error('Commons URL must not be empty');
  }
  if (trimmed.includes('#')) {
    throw new Error('Commons URL must not include a URL hash');
  }

  let parsed;
  try {
    parsed = new URL(trimmed);
  } catch (err) {
    throw new Error(`Invalid Commons URL: ${err.message}`);
  }

  if (parsed.username || parsed.password) {
    throw new Error('Commons URL must not contain embedded credentials');
  }
  if (parsed.hash) {
    throw new Error('Commons URL must not include a URL hash');
  }

  if (parsed.protocol === 'http:') {
    if (parsed.hostname !== '127.0.0.1' && parsed.hostname !== 'localhost') {
      throw new Error('Plain HTTP is permitted only for 127.0.0.1 or localhost');
    }
  } else if (parsed.protocol === 'https:') {
    if (!parsed.hostname) {
      throw new Error('HTTPS Commons URL must specify a host');
    }
  } else {
    throw new Error(`Unsupported Commons URL protocol: ${parsed.protocol}`);
  }

  if (!parsed.origin || parsed.origin === 'null') {
    throw new Error('Commons URL must resolve to a concrete origin');
  }

  return {
    origin: parsed.origin,
    startUrl: parsed.href,
  };
}

/**
 * Return fail-closed BrowserWindow webPreferences for the Commons shell.
 */
function buildWebPreferences(preloadPath) {
  if (typeof preloadPath !== 'string' || !preloadPath.trim()) {
    throw new Error('preloadPath must be a non-empty string');
  }
  return {
    contextIsolation: true,
    nodeIntegration: false,
    sandbox: true,
    webSecurity: true,
    allowRunningInsecureContent: false,
    preload: preloadPath,
  };
}

/**
 * Check whether an in-window navigation stays strictly on the allowed Commons origin.
 */
function isNavigationAllowed(targetUrl, allowedOrigin) {
  if (typeof targetUrl !== 'string' || typeof allowedOrigin !== 'string' || !allowedOrigin) {
    return false;
  }
  try {
    const parsed = new URL(targetUrl);
    if (parsed.username || parsed.password) {
      return false;
    }
    if (!parsed.origin || parsed.origin === 'null') {
      return false;
    }
    return parsed.origin === allowedOrigin;
  } catch {
    return false;
  }
}

/**
 * Decide how window.open / new-window requests are handled.
 * Always denies in-app popups; delegates to the OS browser only for credential-free HTTPS links.
 */
function classifyWindowOpen(targetUrl) {
  if (typeof targetUrl !== 'string' || !targetUrl.trim()) {
    return { action: 'deny', openExternal: false };
  }
  try {
    const parsed = new URL(targetUrl);
    if (
      parsed.protocol === 'https:' &&
      !parsed.username &&
      !parsed.password &&
      parsed.hostname.length > 0
    ) {
      return { action: 'deny', openExternal: true };
    }
    return { action: 'deny', openExternal: false };
  } catch {
    return { action: 'deny', openExternal: false };
  }
}

/**
 * Clamp desktop unread badge counts to a finite integer in [0, 999].
 */
function clampUnreadCount(value) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) {
    return 0;
  }
  return Math.min(999, Math.trunc(value));
}

/**
 * Sanitize persisted window bounds, falling back to safe defaults on corrupt or extreme input.
 */
function sanitizeWindowBounds(raw) {
  const defaults = { width: 1280, height: 860 };
  if (!raw || typeof raw !== 'object') {
    return defaults;
  }
  const width =
    typeof raw.width === 'number' && Number.isFinite(raw.width)
      ? Math.max(900, Math.min(3840, Math.trunc(raw.width)))
      : defaults.width;
  const height =
    typeof raw.height === 'number' && Number.isFinite(raw.height)
      ? Math.max(600, Math.min(2160, Math.trunc(raw.height)))
      : defaults.height;
  const out = { width, height };
  if (
    typeof raw.x === 'number' &&
    Number.isFinite(raw.x) &&
    typeof raw.y === 'number' &&
    Number.isFinite(raw.y) &&
    Math.abs(raw.x) <= 16384 &&
    Math.abs(raw.y) <= 16384
  ) {
    out.x = Math.trunc(raw.x);
    out.y = Math.trunc(raw.y);
  }
  return out;
}

module.exports = {
  parseAllowedOrigin,
  buildWebPreferences,
  isNavigationAllowed,
  classifyWindowOpen,
  clampUnreadCount,
  sanitizeWindowBounds,
};
