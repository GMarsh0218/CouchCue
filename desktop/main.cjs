const { app, BrowserWindow, Tray, Menu, ipcMain, dialog, clipboard, shell, screen } = require('electron');
const { spawn } = require('node:child_process');
const { existsSync } = require('node:fs');
const { join, resolve, dirname } = require('node:path');
const { pathToFileURL } = require('node:url');
const { createInterface } = require('node:readline');
const { networkInterfaces } = require('node:os');

const root = app.isPackaged ? resolve(dirname(process.execPath), '../..') : resolve(__dirname, '..');
const page = pathToFileURL(join(app.getAppPath(), 'dist/tray.html')).href;
let window, tray, server, deadline, quitting = false, stopped = false, errors = '';
let state = { ready: false, code: '', phoneLink: '', qr: '', error: '', view: 'connect' };
let desktopLink = '';

function update(values) {
  state = { ...state, ...values };
  if (window && !window.isDestroyed()) window.webContents.send('tray:changed', state);
}
function show(view = 'connect') {
  update({ view });
  if (!window) return;
  if (window.isMinimized()) window.restore();
  if (window.isMaximized()) window.unmaximize();
  positionWindow();
  window.show(); window.focus();
}
function positionWindow() {
  // Anchor to the tray's display and stay inside its usable area above the taskbar.
  const area = (tray ? screen.getDisplayMatching(tray.getBounds()) : screen.getPrimaryDisplay()).workArea;
  const bounds = window.getBounds();
  const margin = 12;
  window.setPosition(
    Math.max(area.x, area.x + area.width - bounds.width - margin),
    Math.max(area.y, area.y + area.height - bounds.height - margin),
  );
}
function fail(message) {
  clearTimeout(deadline);
  update({ ready: false, error: message });
  tray?.setToolTip('Couch Cue - unavailable');
  show(state.view);
}
function phoneHost() {
  const adapters = Object.entries(networkInterfaces()).sort(([a], [b]) =>
    Number(/vpn|virtual|vethernet|wsl|docker/i.test(a)) - Number(/vpn|virtual|vethernet|wsl|docker/i.test(b)));
  return adapters.flatMap(([, addresses]) => addresses || []).find(a => a.family === 'IPv4' && !a.internal && !a.address.startsWith('169.254.'))?.address;
}
function startServer() {
  const python = process.env.COUCH_PYTHON || join(root, '.venv', process.platform === 'win32' ? 'Scripts/python.exe' : 'bin/python');
  if (!existsSync(join(root, 'dist/index.html'))) return fail('Build Couch Cue first with Build-Tray.ps1.');
  if (!process.env.COUCH_PYTHON && !existsSync(python)) return fail('Run Build-Tray.ps1 to set up the Python runtime.');
  const host = phoneHost();
  server = spawn(python, ['-u', 'scripts/tray_server.py'], {
    cwd: root, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, ...(host && !process.env.COUCH_PHONE_HOST ? { COUCH_PHONE_HOST: host } : {}) },
  });
  // Handle broken pipes if Python fails while shutdown is requested.
  server.stdin.on('error', () => {});
  createInterface({ input: server.stdout }).on('line', line => {
    if (line.startsWith('Desktop link: ')) {
      const url = new URL(line.slice(14));
      if (url.protocol === 'http:' && url.hostname === '127.0.0.1') desktopLink = url.origin;
    } else if (line.startsWith('Phone link: ')) update({ phoneLink: line.slice(12) });
    else if (line.startsWith('Phone QR: ')) update({ qr: line.slice(10) });
    else if (line.startsWith('Phone unavailable: ')) update({ phoneError: line.slice(19) });
    else if (line.startsWith('Pairing code: ')) update({ code: line.slice(14).trim() });
    if (desktopLink && state.code && !state.ready) {
      clearTimeout(deadline); update({ ready: true }); tray?.setToolTip('Couch Cue - running');
    }
  });
  server.stderr.on('data', chunk => { errors = (errors + chunk).slice(-6000); });
  server.on('error', error => { stopped = true; fail(`Could not start Python: ${error.message}`); });
  server.on('exit', () => {
    stopped = true;
    if (!quitting) fail(`Couch Cue stopped. ${errors.trim() || 'Check Python and your app settings.'}`);
  });
  deadline = setTimeout(() => {
    fail(`Couch Cue could not finish starting. ${errors.trim() || 'Check Python and your app settings, then quit and reopen.'}`);
    server.stdin.end('shutdown\n');
  }, 30000);
}
function handle(channel, action) {
  ipcMain.handle(channel, (event, ...args) => {
    if (event.sender !== window.webContents || event.senderFrame !== window.webContents.mainFrame || event.senderFrame.url !== page) throw new Error('Untrusted desktop request.');
    return action(...args);
  });
}

if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.on('second-instance', () => show());
  app.on('window-all-closed', () => {});
  app.on('before-quit', event => {
    if (quitting) return;
    event.preventDefault(); quitting = true; clearTimeout(deadline);
    update({ ready: false, shuttingDown: true });
    tray?.setToolTip('Couch Cue - stopping');
    if (!server || stopped) return app.quit();
    const force = setTimeout(() => { server.kill(); }, 30000);
    server.once('exit', () => { clearTimeout(force); app.quit(); });
    server.stdin.end('shutdown\n');
  });
  app.whenReady().then(() => {
    startServer();
    const icon = join(app.getAppPath(), 'dist/couch-cue.ico');
    window = new BrowserWindow({
      title: 'Couch Cue', width: 660, height: 820, minWidth: 520, minHeight: 600,
      backgroundColor: '#f6f5ef', icon, show: false, autoHideMenuBar: true,
      webPreferences: { preload: join(__dirname, 'preload.cjs'), contextIsolation: true, nodeIntegration: false, sandbox: true },
    });
    window.removeMenu();
    positionWindow();
    window.on('close', event => { if (!quitting) { event.preventDefault(); window.hide(); } });
    window.webContents.on('will-navigate', event => event.preventDefault());
    window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
    window.webContents.session.setPermissionRequestHandler((_wc, _permission, callback) => callback(false));
    tray = new Tray(icon);
    tray.setToolTip(state.ready ? 'Couch Cue - running' : state.error ? 'Couch Cue - unavailable' : 'Couch Cue - starting');
    tray.setContextMenu(Menu.buildFromTemplate([
      { label: 'Show connect code', click: () => show() },
      { label: 'Settings', click: () => show('settings') },
      { type: 'separator' }, { label: 'Quit Couch Cue', click: () => app.quit() },
    ]));
    tray.on('click', () => show());
    handle('tray:state', () => state);
    handle('tray:copy', text => {
      if (text !== state.code && text !== state.phoneLink) throw new Error('Invalid clipboard value.');
      clipboard.writeText(text);
    });
    handle('tray:open', () => { if (state.ready) return shell.openExternal(`${desktopLink}/`); });
    handle('tray:folder', async path => {
      const result = await dialog.showOpenDialog(window, {
        title: 'Choose a folder on this computer', defaultPath: typeof path === 'string' ? path : undefined,
        properties: ['openDirectory', 'createDirectory'],
      });
      return result.canceled ? null : result.filePaths[0];
    });
    handle('tray:request', async (path, options = {}) => {
      if (!state.ready || quitting) throw new Error('Couch Cue is not ready.');
      const method = options.method || 'GET';
      const methods = {
        '/options': ['GET', 'POST'],
        '/media-libraries': ['GET'],
        '/integrations': ['GET', 'POST'],
        '/integrations/test': ['POST'],
      };
      if (!Object.hasOwn(methods, path) || !methods[path].includes(method)) throw new Error('Unsupported desktop request.');
      const response = await fetch(`${desktopLink}/api${path}`, {
        method, redirect: 'error', signal: AbortSignal.timeout(path === '/integrations/test' ? 45000 : 15000),
        headers: { 'Content-Type': 'application/json', 'X-Pairing-Code': state.code },
        ...(method === 'POST' ? { body: options.body } : {}),
      });
      const data = await response.json();
      if (!response.ok) throw new Error(data.error || `Request failed (${response.status}).`);
      return data;
    });
    window.loadURL(page).catch(error => fail(error.message));
  }).catch(error => { dialog.showErrorBox('Couch Cue', error.message); app.quit(); });
}
