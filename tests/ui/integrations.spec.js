import { test, expect } from '@playwright/test';

const snapshot = extra => ({ prowlarrConfigured: true, tmdbConfigured: true, prowlarrApiKeySet: true, tmdbReadAccessTokenSet: true,
  effectiveReleaseProvider: 'prowlarr', releaseProvider: 'auto',
  environmentControlled: [], prowlarrUrl: 'http://localhost:9696', prowlarrIndexerIds: [], prowlarrRedirectHosts: [], ...extra });
const options = { tvFolder: '', moviesFolder: '', downloadFolder: 'C:\\Downloads', downloadLimitKiB: 0, uploadLimitKiB: 0, maxDownloads: 3, seedingMode: 'ratio', seedRatio: 1 };

async function openSettings(page, { local = true, controlled = [], onRequest = () => {} } = {}) {
  let current = snapshot({ environmentControlled: controlled });
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const request = route.request(), url = new URL(request.url());
    const override = await onRequest(url, request);
    if (override) { await route.fulfill({ status: override.status || 200, json: override.body }); return; }
    let body;
    switch (url.pathname) {
      case '/api/status': body = { name: 'PC', online: true, torrentEngineReady: true, canManageFolders: local }; break;
      case '/api/search': body = { items: [], hasMore: false, pageComplete: true, warnings: [] }; break;
      case '/api/options': body = options; break;
      case '/api/integrations':
        if (request.method() === 'POST') {
          const payload = request.postDataJSON();
          current = { ...current, ...Object.fromEntries(Object.entries(payload).filter(([field]) => !['prowlarrApiKey', 'tmdbReadAccessToken'].includes(field))) };
        }
        body = local ? current : { prowlarrConfigured: current.prowlarrConfigured, tmdbConfigured: current.tmdbConfigured, effectiveReleaseProvider: current.effectiveReleaseProvider, releaseProvider: current.releaseProvider, prowlarrApiKeySet: true, tmdbReadAccessTokenSet: true, environmentControlled: controlled };
        break;
      case '/api/integrations/test': body = { version: '2.0', indexers: [{ id: 4, name: 'Indexer' }], warnings: [] }; break;
      default: body = { items: [] };
    }
    await route.fulfill({ json: body });
  });
  await page.goto('/');
  const settings = page.viewportSize().width <= 700
    ? page.locator('.mobile-nav').getByRole('button', { name: 'Settings', exact: true })
    : page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true });
  await settings.click();
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Settings overview' })).toBeVisible();
}

test('settings overview persists and dims in sub-screens while preserving drafts across sections', async ({ page }) => {
  const posts = [];
  await openSettings(page, { onRequest(url, request) {
    if (request.method() === 'POST') posts.push({ path: url.pathname, body: request.postDataJSON() });
  } });
  const overview = page.getByRole('region', { name: 'Settings overview' });
  await expect(overview).not.toHaveClass(/is-recessed/);

  // Open Prowlarr sub-screen, start replacing key
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await expect(overview).toHaveClass(/is-recessed/);
  await page.getByRole('button', { name: 'Replace', exact: true }).click();
  await page.getByLabel('New Prowlarr API key').fill('unsaved-key');

  // Jump directly via overview tile to Library folders
  await overview.getByRole('button', { name: /Library folders/ }).click();
  await page.getByLabel('Movies folder', { exact: true }).fill('D:\\Movies');

  // Return to root and open Credits
  await page.getByRole('button', { name: '← All settings' }).click();
  await expect(overview).not.toHaveClass(/is-recessed/);
  await page.getByRole('button', { name: /Credits/ }).click();
  await expect(page.getByText('This product uses the TMDB API but is not endorsed or certified by TMDB.')).toBeVisible();
  await expect(page.getByRole('link', { name: 'TVmaze', exact: true })).toHaveAttribute('href', 'https://www.tvmaze.com');
  await expect(page.locator('footer')).not.toContainText('Movie data');

  // Check draft preservation in Prowlarr and Folders
  await overview.getByRole('button', { name: /Release source/ }).click();
  await expect(page.getByLabel('New Prowlarr API key')).toHaveValue('unsaved-key');

  await page.getByRole('button', { name: '← All settings' }).click();
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  await page.getByLabel('Simultaneous downloads', { exact: true }).fill('7');
  expect(posts).toHaveLength(0);
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  await expect(page.getByText('Settings saved on your computer.', { exact: false })).toBeVisible();
  expect(posts).toEqual([{ path: '/api/options', body: { ...options, moviesFolder: 'D:\\Movies', maxDownloads: 7 } }]);
});

test('validation opens the section containing an invalid field', async ({ page }) => {
  await openSettings(page);
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  await page.getByLabel('Simultaneous downloads', { exact: true }).fill('0');
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('Enter whole numbers');

  await page.getByLabel('Simultaneous downloads', { exact: true }).fill('3');
  await page.getByRole('region', { name: 'Settings overview' }).getByRole('button', { name: /Library folders/ }).click();
  await page.getByLabel('Download folder', { exact: true }).fill('');
  await page.getByRole('button', { name: 'Save folders', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Choose a download folder.');
});

test('saved credentials stay masked and keep sends no credential value', async ({ page }) => {
  const posts = [];
  await openSettings(page, { onRequest(url, request) {
    if (url.pathname === '/api/integrations' && request.method() === 'POST') posts.push(request.postDataJSON());
  } });
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await expect(page.locator('input[type=password]')).toHaveCount(0);
  await page.getByRole('button', { name: 'Save Prowlarr' }).click();
  await expect(page.getByText('Connection settings saved.')).toBeVisible();
  expect(posts).toHaveLength(1);
  expect(posts[0].prowlarrApiKey).toEqual({ action: 'keep' });
  expect(posts[0].tmdbReadAccessToken).toEqual({ action: 'keep' });
  expect(JSON.stringify(posts[0])).not.toContain('secret');
});

test('release source defaults to automatic and saves an explicit YTS selection immediately', async ({ page }) => {
  const posts = [];
  await openSettings(page, { onRequest(url, request) {
    if (url.pathname === '/api/integrations' && request.method() === 'POST') posts.push(request.postDataJSON());
  } });
  await expect(page.getByLabel('Release source')).toHaveValue('auto');
  await page.getByLabel('Release source').selectOption('yts');
  await expect(page.getByText('Connection settings saved.')).toBeVisible();
  expect(posts[0].releaseProvider).toBe('yts');
  await expect(page.getByLabel('Release source')).toHaveValue('yts');
});

test('TMDB API key is saved before testing and masked afterward', async ({ page }) => {
  const events = [];
  await openSettings(page, { onRequest(url, request) {
    if (url.pathname === '/api/integrations' && request.method() === 'POST') events.push(['save', request.postDataJSON()]);
    if (url.pathname === '/api/integrations/test') events.push(['test', request.postDataJSON()]);
  } });
  await page.getByRole('button', { name: /TMDB catalog/ }).click();
  await page.getByRole('button', { name: 'Replace', exact: true }).click();
  await page.getByLabel('New TMDB API key or Read Access Token').fill('ab'.repeat(16));
  await page.getByRole('button', { name: 'Test TMDB' }).click();
  await expect(page.getByText('TMDB connection succeeded.')).toBeVisible();
  expect(events.map(e => e[0])).toEqual(['save', 'test']);
  expect(events[0][1].tmdbReadAccessToken).toEqual({ action: 'replace', value: 'ab'.repeat(16) });
  expect(events[1][1]).toEqual({ provider: 'tmdb' });
  await expect(page.locator('input[type=password]')).toHaveCount(0);
});

test('environment-controlled settings are disabled and omitted from saves', async ({ page }) => {
  const posts = [];
  await openSettings(page, { controlled: ['prowlarrUrl', 'prowlarrApiKey', 'tmdbReadAccessToken'], onRequest(url, request) {
    if (url.pathname === '/api/integrations' && request.method() === 'POST') posts.push(request.postDataJSON());
  } });
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await expect(page.getByLabel(/Prowlarr URL/)).toBeDisabled();
  await expect(page.getByLabel(/Prowlarr API key/)).toBeDisabled();
  await page.locator('.settings-advanced summary').click();
  await page.getByLabel(/Indexer IDs/).fill('4, 5');
  await page.getByRole('button', { name: 'Save Prowlarr' }).click();
  await expect(page.getByText('Connection settings saved.')).toBeVisible();
  expect(posts[0]).toEqual({ prowlarrIndexerIds: [4, 5], prowlarrRedirectHosts: [], releaseProvider: 'auto' });
});

test('phone shows readiness and cannot mutate connection settings', async ({ page }) => {
  let mutations = 0;
  await openSettings(page, { local: false, onRequest(url, request) {
    if (url.pathname.startsWith('/api/integrations') && request.method() === 'POST') mutations++;
  } });
  await expect(page.getByLabel('Release source')).toBeDisabled();
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await expect(page.getByText('Set up connections in Settings on the computer running Couch Cue.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Save Prowlarr' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Test Prowlarr' })).toHaveCount(0);
  await expect(page.getByLabel(/Prowlarr URL/)).toHaveCount(0);
  expect(mutations).toBe(0);
});

test('connection controls fit a narrow screen', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 360, height: 780 });
  await openSettings(page);
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await page.getByRole('button', { name: 'Replace', exact: true }).click();
  await expect(page.getByLabel('New Prowlarr API key')).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360);
  await page.screenshot({ path: testInfo.outputPath('connections-mobile.png'), fullPage: true });
});

test('testing saves first, displays bad credentials, and recovers after replacement', async ({ page }) => {
  const events = [];
  let fail = true;
  await openSettings(page, { onRequest(url, request) {
    if (url.pathname === '/api/integrations' && request.method() === 'POST') events.push(['save', request.postDataJSON()]);
    if (url.pathname === '/api/integrations/test') {
      events.push(['test', request.postDataJSON()]);
      if (fail) return { status: 502, body: { error: 'Prowlarr rejected its API key.', code: 'invalid_credentials' } };
    }
  } });
  await page.getByRole('button', { name: /Prowlarr/ }).first().click();
  await page.getByRole('button', { name: 'Test Prowlarr' }).click();
  await expect(page.getByRole('alert')).toContainText('Prowlarr rejected its API key.');
  expect(events.map(e => e[0])).toEqual(['save', 'test']);
  await page.getByRole('button', { name: 'Replace', exact: true }).click();
  await page.getByLabel('New Prowlarr API key').fill('new-key');
  fail = false;
  await page.getByRole('button', { name: 'Test Prowlarr' }).click();
  await expect(page.getByText('Prowlarr connection succeeded', { exact: false })).toBeVisible();
  expect(events.map(e => e[0])).toEqual(['save', 'test', 'save', 'test']);
  expect(events[2][1].prowlarrApiKey).toEqual({ action: 'replace', value: 'new-key' });
  await expect(page.locator('input[type=password]')).toHaveCount(0);
});
