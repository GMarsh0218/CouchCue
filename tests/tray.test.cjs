const { test } = require('node:test');
const assert = require('node:assert/strict');
const { mkdtemp, cp, writeFile, rm, readFile } = require('node:fs/promises');
const { tmpdir } = require('node:os');
const { join, resolve } = require('node:path');
const { _electron: electron } = require('@playwright/test');

test('React tray connects, saves settings, hides, reopens, and shuts down its backend', { timeout: 60000 }, async () => {
  const root = resolve(__dirname, '..');
  const fixture = await mkdtemp(join(tmpdir(), 'couch-cue-tray-test-'));
  let desktop;
  try {
    await cp(join(root, 'desktop'), join(fixture, 'desktop'), { recursive: true });
    await cp(join(root, 'dist'), join(fixture, 'dist'), { recursive: true });
    await cp(join(root, 'scripts'), join(fixture, 'scripts'), { recursive: true });
    await writeFile(join(fixture, 'package.json'), JSON.stringify({ name: `couch-cue-test-${Date.now()}`, version: '1.0.0', main: 'desktop/main.cjs' }));
    await writeFile(join(fixture, 'scripts/tray_server.py'), `
import json, sys, threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
options = dict(downloadFolder='C:\\Downloads', moviesFolder='', tvFolder='', downloadLimitKiB=0, uploadLimitKiB=0, maxDownloads=3, seedingMode='ratio', seedRatio=1)
integrations = dict(releaseProvider='auto', effectiveReleaseProvider='yts', prowlarrUrl='http://localhost:9696', prowlarrIndexerIds=[], prowlarrRedirectHosts=[], environmentControlled=['prowlarrUrl'], prowlarrConfigured=False, tmdbConfigured=False, prowlarrApiKeySet=False, tmdbReadAccessTokenSet=False)
events = []
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        assert self.headers.get('X-Pairing-Code') == '123456'
        self.send_response(200); self.end_headers()
        self.wfile.write(json.dumps(integrations if self.path == '/api/integrations' else options).encode())
    def do_POST(self):
        values = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        if self.path.startswith('/api/integrations'):
            events.append(dict(path=self.path, values=values))
            Path('integration-events.json').write_text(json.dumps(events))
            if self.path == '/api/integrations/test':
                self.send_response(200); self.end_headers()
                self.wfile.write(json.dumps(dict(version='2.0', indexers=[dict(id=4, name='Test indexer')], warnings=[])).encode())
                return
            for key, value in values.items():
                if key in ('prowlarrApiKey', 'tmdbReadAccessToken'):
                    if value['action'] != 'keep': integrations[key + 'Set'] = value['action'] == 'replace'
                else: integrations[key] = value
        else: options.update(values)
        self.do_GET()
    def log_message(self, *args): pass
server = HTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
print('Pairing code: 123456', flush=True)
print(f'Desktop link: http://127.0.0.1:{server.server_port}', flush=True)
print('Phone link: http://192.0.2.10:8000/', flush=True)
print('Phone QR: ' + '1' * 441, flush=True)
for line in sys.stdin:
    if line.strip() == 'shutdown': break
server.shutdown()
Path('stopped.txt').write_text('graceful')
`);
    const env = { ...process.env, COUCH_PYTHON: process.env.COUCH_PYTHON || join(root, '.venv/Scripts/python.exe') };
    delete env.ELECTRON_RUN_AS_NODE;
    desktop = await electron.launch({ args: [fixture], env });
    const page = await desktop.firstWindow();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.waitForFunction(() => document.getElementById('connect-code')?.value === '123456');
    await page.screenshot({ path: join(root, 'test-results/tray-connect.png'), fullPage: true });
    assert.equal(await page.getByRole('img', { name: 'Scan to open Couch Cue on your phone' }).count(), 1);
    assert.equal(await page.getByRole('button', { name: 'Copy code', exact: true }).count(), 0);
    assert.equal(await page.getByText('YOUR NEXT MOVIE NIGHT STARTS HERE').count(), 0);
    for (const [width, height] of [[660, 780], [520, 560]]) {
      await desktop.evaluate(({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0].setContentSize(...size), [width, height]);
      const layout = await page.evaluate(() => {
        const main = document.querySelector('main');
        return { overflow: main.scrollHeight > main.clientHeight, height: main.clientHeight, content: main.scrollHeight, viewport: innerHeight, scrollbar: getComputedStyle(main).scrollbarWidth, documentOverflow: document.documentElement.scrollHeight > innerHeight };
      });
      assert.equal(layout.overflow, false, `connection screen fits ${width} x ${height}: ${JSON.stringify(layout)}`);
      assert.equal(layout.documentOverflow, false);
      assert.equal(layout.scrollbar, 'none');
    }
    await desktop.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(660, 780));
    await page.getByRole('button', { name: 'http://192.0.2.10:8000/', exact: true }).click();
    assert.equal(await desktop.evaluate(({ clipboard }) => clipboard.readText()), 'http://192.0.2.10:8000/');
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await page.getByLabel('Release source').waitFor();
    assert.equal(await page.getByLabel(/Prowlarr URL/).isDisabled(), true);
    await page.getByLabel('Release source').selectOption('prowlarr');
    await page.getByLabel(/^Prowlarr API key/).selectOption('replace');
    await page.getByLabel('New Prowlarr API key').fill('fixture-key');
    await page.getByLabel('Indexer IDs (optional)').fill('4');
    await page.getByRole('button', { name: 'Test Prowlarr', exact: true }).click();
    await page.getByRole('status').filter({ hasText: 'Prowlarr connection succeeded' }).waitFor();
    assert.equal(await page.locator('input[type=password]').count(), 0, 'saved credentials are cleared from the form');
    assert.equal(await page.getByLabel('Release source').inputValue(), 'prowlarr');
    await page.getByText('Available: Test indexer (4)').waitFor();
    const integrationEvents = JSON.parse(await readFile(join(fixture, 'integration-events.json'), 'utf8'));
    assert.deepEqual(integrationEvents, [
      { path: '/api/integrations', values: { releaseProvider: 'prowlarr', prowlarrIndexerIds: [4], prowlarrRedirectHosts: [], prowlarrApiKey: { action: 'replace', value: 'fixture-key' }, tmdbReadAccessToken: { action: 'keep' } } },
      { path: '/api/integrations/test', values: { provider: 'prowlarr' } },
    ]);
    await desktop.evaluate(({ dialog }) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: ['C:\\Chosen'] }); });
    await page.getByRole('tab', { name: 'Folders', exact: true }).click();
    await page.locator('.folder-setting').filter({ has: page.locator('#downloadFolder') }).getByRole('button', { name: 'Browse PC', exact: true }).click();
    await page.waitForFunction(() => document.getElementById('downloadFolder').value === 'C:\\Chosen');
    await page.getByRole('tab', { name: 'Downloads', exact: true }).click();
    await page.getByLabel('Simultaneous downloads', { exact: true }).fill('7');
    await page.getByRole('button', { name: 'Save settings', exact: true }).click();
    await page.getByRole('status').filter({ hasText: 'Settings saved on your computer.' }).waitFor();
    assert.equal(await page.getByLabel('Simultaneous downloads', { exact: true }).inputValue(), '7');
    await page.screenshot({ path: join(root, 'test-results/tray-settings.png'), fullPage: true });
    const rejected = await page.evaluate(async () => {
      const invalid = [['/downloads/remove', 'POST'], ['/media-libraries', 'POST'], ['/integrations/test', 'GET'], ['/integrations', 'DELETE'], ['/integrations?other=1', 'GET']];
      return Promise.all(invalid.map(async ([path, method]) => {
        try { await window.couchTray.request(path, { method }); return false; }
        catch { return true; }
      }));
    });
    assert.deepEqual(rejected, [true, true, true, true, true], 'bridge rejects endpoints and methods outside desktop settings');
    await desktop.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].close());
    assert.equal(await desktop.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].isVisible()), false);
    await desktop.evaluate(({ app }) => app.emit('second-instance'));
    assert.equal(await desktop.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].isVisible()), true);
    const position = await desktop.evaluate(({ BrowserWindow, screen }) => {
      const bounds = BrowserWindow.getAllWindows()[0].getBounds();
      return { bounds, area: screen.getDisplayMatching(bounds).workArea };
    });
    assert.equal(position.bounds.x, Math.max(position.area.x, position.area.x + position.area.width - position.bounds.width - 12));
    assert.equal(position.bounds.y, Math.max(position.area.y, position.area.y + position.area.height - position.bounds.height - 12));
    await page.getByRole('button', { name: 'Connect phone', exact: true }).waitFor();
    assert.deepEqual(errors, []);
    await desktop.close(); desktop = null;
    assert.equal(await readFile(join(fixture, 'stopped.txt'), 'utf8'), 'graceful');
  } finally {
    if (desktop) await desktop.close();
    await rm(fixture, { recursive: true, force: true });
  }
});
