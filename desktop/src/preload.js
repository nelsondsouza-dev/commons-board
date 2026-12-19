'use strict';

// Keep preload self-contained: Electron's sandboxed preload runner cannot require local relative files.
function normalizeUnreadCount(value) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) {
    return 0;
  }
  return Math.min(999, Math.trunc(value));
}

/**
 * Build the frozen renderer bridge exposed at window.commonsRune.
 */
function createCommonsRuneApi(ipcRenderer) {
  if (!ipcRenderer || typeof ipcRenderer.send !== 'function') {
    throw new Error('ipcRenderer.send is required');
  }
  return Object.freeze({
    setUnreadCount(count) {
      ipcRenderer.send('commons:set-unread-count', normalizeUnreadCount(count));
    },
    focusWindow() {
      ipcRenderer.send('commons:focus-window');
    },
  });
}

/**
 * Expose the minimal Commons desktop bridge via Electron's contextBridge.
 */
function registerPreload(electronApi) {
  if (!electronApi || !electronApi.contextBridge || !electronApi.ipcRenderer) {
    throw new Error('contextBridge and ipcRenderer are required');
  }
  const api = createCommonsRuneApi(electronApi.ipcRenderer);
  electronApi.contextBridge.exposeInMainWorld('commonsRune', api);
  return api;
}

let electronModule = null;
try {
  electronModule = require('electron');
} catch (err) {
  if (!err || err.code !== 'MODULE_NOT_FOUND') {
    throw err;
  }
}

if (electronModule && electronModule.contextBridge && electronModule.ipcRenderer) {
  registerPreload(electronModule);
}

if (typeof module !== 'undefined' && module.exports) {
  module.exports = {
    createCommonsRuneApi,
    registerPreload,
  };
}
