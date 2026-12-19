'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { app, BrowserWindow, Menu, ipcMain, nativeTheme, shell } = require('electron');
const {
  parseAllowedOrigin,
  buildWebPreferences,
  isNavigationAllowed,
  classifyWindowOpen,
  clampUnreadCount,
  sanitizeWindowBounds,
} = require('./security');

const DEFAULT_COMMONS_URL = 'http://127.0.0.1:4290/web';

function resolveRawUrl(argv, env) {
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg.startsWith('--url=')) {
      return arg.slice('--url='.length);
    }
    if (arg === '--url') {
      return i + 1 < argv.length ? argv[i + 1] : '';
    }
  }
  if (env && typeof env.COMMONS_URL === 'string' && env.COMMONS_URL.trim()) {
    return env.COMMONS_URL;
  }
  return DEFAULT_COMMONS_URL;
}

function isTrustedIpcSender(event, allowedOrigin) {
  const frameUrl = event && event.senderFrame && event.senderFrame.url;
  if (typeof frameUrl === 'string' && frameUrl.length > 0) {
    return isNavigationAllowed(frameUrl, allowedOrigin);
  }
  if (event && event.sender && typeof event.sender.getURL === 'function') {
    return isNavigationAllowed(event.sender.getURL(), allowedOrigin);
  }
  return false;
}

function windowStatePath() {
  return path.join(app.getPath('userData'), 'window-state.json');
}

function loadWindowBounds() {
  try {
    const raw = JSON.parse(fs.readFileSync(windowStatePath(), 'utf8'));
    return sanitizeWindowBounds(raw);
  } catch {
    return sanitizeWindowBounds(null);
  }
}

function saveWindowBounds(win) {
  if (!win || win.isDestroyed() || win.isMinimized()) {
    return;
  }
  try {
    const bounds = sanitizeWindowBounds(win.getBounds());
    fs.writeFileSync(windowStatePath(), JSON.stringify(bounds), { mode: 0o600 });
  } catch {
    // Ignore non-fatal persistence errors.
  }
}

function installMinimalMenu(getWindow) {
  const template = [
    {
      label: 'Commons',
      submenu: [
        {
          label: 'Quick Switcher & Search',
          accelerator: 'CmdOrCtrl+K',
          click: () => {
            const win = getWindow();
            if (!win || win.isDestroyed()) return;
            win.webContents.sendInputEvent({
              type: 'keyDown',
              keyCode: 'K',
              modifiers: [process.platform === 'darwin' ? 'meta' : 'control'],
            });
          },
        },
        { type: 'separator' },
        { role: 'reload' },
        { role: 'resetZoom' },
        { role: 'zoomIn' },
        { role: 'zoomOut' },
        { type: 'separator' },
        { role: 'quit' },
      ],
    },
    {
      label: 'Edit',
      submenu: [
        { role: 'undo' },
        { role: 'redo' },
        { type: 'separator' },
        { role: 'cut' },
        { role: 'copy' },
        { role: 'paste' },
        { role: 'selectAll' },
      ],
    },
  ];
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

function createCommonsWindow(target) {
  const bounds = loadWindowBounds();
  const win = new BrowserWindow({
    ...bounds,
    minWidth: 900,
    minHeight: 600,
    show: false,
    autoHideMenuBar: true,
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#19171d' : '#ffffff',
    title: 'Sage Commons',
    webPreferences: buildWebPreferences(path.join(__dirname, 'preload.js')),
  });

  win.once('ready-to-show', () => {
    win.show();
  });

  let saveTimer = null;
  const scheduleSave = () => {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      saveWindowBounds(win);
    }, 250);
  };
  win.on('resize', scheduleSave);
  win.on('move', scheduleSave);
  win.on('close', () => saveWindowBounds(win));

  win.webContents.on('will-navigate', (event, targetUrl) => {
    if (!isNavigationAllowed(targetUrl, target.origin)) {
      event.preventDefault();
    }
  });

  win.webContents.on('will-redirect', (event, targetUrl) => {
    if (!isNavigationAllowed(targetUrl, target.origin)) {
      event.preventDefault();
    }
  });

  win.webContents.setWindowOpenHandler(({ url }) => {
    const decision = classifyWindowOpen(url);
    if (decision.openExternal) {
      shell.openExternal(url);
    }
    return { action: decision.action };
  });

  win.loadURL(target.startUrl);
  return win;
}

let mainWindow = null;

function focusMainWindow() {
  if (!mainWindow || mainWindow.isDestroyed()) {
    return;
  }
  if (mainWindow.isMinimized()) {
    mainWindow.restore();
  }
  mainWindow.show();
  mainWindow.focus();
}

const gotSingleLock = app.requestSingleInstanceLock();
if (!gotSingleLock) {
  app.quit();
} else {
  app.on('second-instance', () => {
    focusMainWindow();
  });

  app.whenReady().then(() => {
    let target;
    try {
      target = parseAllowedOrigin(resolveRawUrl(process.argv.slice(2), process.env));
    } catch (err) {
      console.error(`Refusing to start Commons desktop shell: ${err.message}`);
      app.exit(1);
      return;
    }

    installMinimalMenu(() => mainWindow);

    ipcMain.on('commons:set-unread-count', (event, rawCount) => {
      if (!isTrustedIpcSender(event, target.origin)) {
        return;
      }
      if (typeof app.setBadgeCount === 'function') {
        app.setBadgeCount(clampUnreadCount(rawCount));
      }
    });

    ipcMain.on('commons:focus-window', (event) => {
      if (!isTrustedIpcSender(event, target.origin)) {
        return;
      }
      focusMainWindow();
    });

    mainWindow = createCommonsWindow(target);
    mainWindow.on('closed', () => {
      mainWindow = null;
    });

    app.on('activate', () => {
      if (BrowserWindow.getAllWindows().length === 0) {
        mainWindow = createCommonsWindow(target);
        mainWindow.on('closed', () => {
          mainWindow = null;
        });
      }
    });
  });

  app.on('window-all-closed', () => {
    if (process.platform !== 'darwin') {
      app.quit();
    }
  });
}
