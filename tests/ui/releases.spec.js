import { test, expect } from '@playwright/test';

const movie = { source: 'tmdb', kind: 'movie', id: '1', title: 'Movie', year: 2024 };
const show = { source: 'tvmaze', kind: 'tv', id: '2', title: 'Show' };
const legacy = { source: 'yts', kind: 'movie', id: '9', title: 'Old movie', receiptId: 'old-receipt', receivedAt: '2026-01-01T00:00:00Z' };
const release = { releaseId: 'opaque', title: 'Movie.2024.1080p', indexer: 'Tracker', sizeBytes: 1024, seeds: 5 };

async function setup(page, handler = () => null) {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'paired'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const req = route.request(), url = new URL(req.url());
    let response = await handler(url, req);
    if (!response) {
      if (url.pathname === '/api/status') response = { name: 'PC', torrentEngineReady: true };
      else if (url.pathname === '/api/search') response = { items: [movie, show], pageComplete: true, hasMore: false };
      else if (url.pathname === '/api/details') response = movie;
      else if (url.pathname === '/api/inbox') response = { items: [legacy] };
      else if (url.pathname === '/api/seasons') response = { items: [{ id: '20', number: 1 }, { id: '21', number: 2 }] };
      else if (url.pathname === '/api/releases') response = { items: [release], warnings: [] };
      else if (url.pathname === '/api/selections') response = { receiptId: 'saved' };
      else if (url.pathname === '/api/downloads') response = { torrentId: 'ab'.repeat(20), duplicate: false };
      else response = {};
    }
    try { await route.fulfill({ status: response.status || 200, contentType: 'application/json', body: JSON.stringify(response.body || response) }); } catch {};
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Movie', exact: true })).toBeVisible();
}

test('opening a movie searches once without downloading, and saving stays independent', async ({ page }) => {
  let searches = 0, saves = [], adds = [];
  await setup(page, (url, req) => {
    if (url.pathname === '/api/releases') searches++;
    if (url.pathname === '/api/selections') saves.push(req.postDataJSON());
    if (url.pathname === '/api/downloads' && req.method() === 'POST') adds.push(req.postDataJSON());
  });
  await page.getByRole('heading', { name: 'Movie', exact: true }).click();
  await page.getByRole('button', { name: 'Save to inbox', exact: true }).click();
  await expect(page.getByText('Saved to inbox.')).toBeVisible();
  await expect.poll(() => searches).toBe(1);
  expect(adds).toEqual([]);
  expect(saves[0]).toMatchObject({ source: 'tmdb', kind: 'movie', id: '1' });
  await expect(page.getByRole('combobox', { name: 'Release', exact: true })).toHaveValue('');
  await expect(page.getByRole('button', { name: 'Download', exact: true })).toBeDisabled();
  await page.getByRole('combobox', { name: 'Release', exact: true }).selectOption('opaque');
  await page.getByRole('button', { name: 'Download', exact: true }).click();
  await expect(page.getByText('Added to downloads.', { exact: true }).first()).toBeVisible();
  expect(adds).toEqual([{ source: 'tmdb', kind: 'movie', id: '1', releaseId: 'opaque' }]);
});

test('YTS catalog movies can be saved and downloaded without a legacy receipt', async ({ page }) => {
  let params, add, save;
  await setup(page, (url, req) => {
    if (url.pathname === '/api/search') return { items: [{ ...movie, source: 'yts' }], pageComplete: true, hasMore: false };
    if (url.pathname === '/api/releases') params = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/downloads' && req.method() === 'POST') add = req.postDataJSON();
    if (url.pathname === '/api/selections') save = req.postDataJSON();
  });
  await page.getByRole('heading', { name: 'Movie', exact: true }).click();
  await page.getByRole('button', { name: 'Save to inbox', exact: true }).click();
  await expect.poll(() => save?.source).toBe('yts');
  await page.getByRole('combobox', { name: 'Release', exact: true }).selectOption('opaque');
  await page.getByRole('button', { name: 'Download', exact: true }).click();
  await expect.poll(() => add).toEqual({ source: 'yts', kind: 'movie', id: '1', releaseId: 'opaque' });
  expect(params).toEqual({ source: 'yts', kind: 'movie', id: '1' });
});

test('refresh icon sits left of the accessible selector and clears stale choices', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 780 });
  let searches = 0;
  await setup(page, url => {
    if (url.pathname === '/api/releases') {
      searches++;
      if (searches > 1) expect(url.searchParams.get('refresh')).toBe('1');
      return { items: [{ ...release, releaseId: `choice-${searches}` }], warnings: [] };
    }
  });
  await page.getByRole('heading', { name: 'Movie', exact: true }).click();
  const selector = page.getByRole('combobox', { name: 'Release', exact: true });
  const refresh = page.getByRole('button', { name: 'Refresh releases', exact: true });
  await selector.selectOption('choice-1');
  await expect(refresh).toHaveText('');
  await expect(refresh.locator('svg')).toBeVisible();
  const buttonBox = await refresh.boundingBox();
  const selectBox = await selector.boundingBox();
  expect(buttonBox.x + buttonBox.width).toBeLessThanOrEqual(selectBox.x);
  expect(Math.abs(buttonBox.y - selectBox.y)).toBeLessThan(1);
  expect(selectBox.x + selectBox.width).toBeLessThanOrEqual(360);
  await expect(page.getByText('Choose a release', { exact: true })).toHaveCount(0);
  await expect(page.getByText('Review the full release name before choosing.', { exact: false })).toHaveCount(0);
  await expect(page.getByText('Uses your download and seeding preferences in Settings.', { exact: true })).toHaveCount(0);
  await refresh.click();
  await expect(selector.locator('option[value="choice-2"]')).toHaveCount(1);
  await expect(selector).toHaveValue('');
  await expect(page.getByRole('button', { name: 'Download', exact: true })).toBeDisabled();
});

test('season change discards pending releases and manual mode stays separate', async ({ page }) => {
  let releaseFirst, seen = [], adds = [];
  const pending = new Promise(resolve => { releaseFirst = resolve; });
  await setup(page, async (url, req) => {
    if (url.pathname === '/api/releases') {
      seen.push(url.searchParams.get('seasonId'));
      if (url.searchParams.get('seasonId') === '20') { await pending; return { items: [{ ...release, title: 'Stale season' }] }; }
      return { items: [release] };
    }
    if (url.pathname === '/api/downloads' && req.method() === 'POST') adds.push(req.postDataJSON());
  });
  await page.getByRole('heading', { name: 'Show', exact: true }).click();
  await expect(page.getByText('Choose a numbered season to find releases.', { exact: false })).toBeVisible();
  expect(seen).toEqual([]);
  await page.getByLabel('Choose a season').selectOption('20');
  await expect.poll(() => seen).toEqual(['20']);
  await page.getByLabel('Choose a season').selectOption('21');
  releaseFirst();
  await expect(page.getByRole('combobox', { name: 'Release', exact: true })).toContainText(release.title);
  await expect(page.getByRole('combobox', { name: 'Release', exact: true })).not.toContainText('Stale season');
  expect(seen).toEqual(['20', '21']);
  await page.getByLabel('Download method').selectOption('manual');
  expect(seen).toEqual(['20', '21']);
  await page.getByLabel('TV magnet link').fill('magnet:?xt=urn:btih:' + 'a'.repeat(40));
  await page.getByRole('button', { name: 'Download', exact: true }).click();
  await expect.poll(() => adds.length).toBe(1);
  expect(adds[0]).toEqual({ source: 'tvmaze', kind: 'tv', id: '2', seasonId: '21', magnetUri: 'magnet:?xt=urn:btih:' + 'a'.repeat(40) });
});

test('legacy receipt uses server-owned identity and cannot be re-saved', async ({ page }) => {
  let params, add;
  await setup(page, (url, req) => {
    if (url.pathname === '/api/releases') params = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/downloads' && req.method() === 'POST') add = req.postDataJSON();
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Inbox', exact: true }).click();
  await page.getByRole('heading', { name: 'Old movie', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Save to inbox' })).toBeDisabled();
  await expect(page.getByText('To save this movie again, find its current listing in Discover.')).toBeVisible();
  await page.getByRole('combobox', { name: 'Release', exact: true }).selectOption('opaque');
  await page.getByRole('button', { name: 'Download', exact: true }).click();
  await expect.poll(() => add).toEqual({ receiptId: 'old-receipt', releaseId: 'opaque' });
  expect(params).toEqual({ receiptId: 'old-receipt' });
});

test('setup and expired release errors allow refresh without starting automatically', async ({ page }) => {
  let searchCount = 0, addCount = 0;
  await setup(page, (url, req) => {
    if (url.pathname === '/api/releases') {
      searchCount++;
      if (searchCount === 1) return { status: 503, body: { error: 'Set up Prowlarr on your computer.', code: 'setup_required' } };
      expect(url.searchParams.get('refresh')).toBe('1');
      return { items: [release] };
    }
    if (url.pathname === '/api/downloads' && req.method() === 'POST') { addCount++; return { status: 409, body: { error: 'Release expired. Refresh releases.' } }; }
  });
  await page.getByRole('heading', { name: 'Movie', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('Set up Prowlarr on your computer.');
  await expect(page.getByRole('button', { name: 'Open settings' })).toBeVisible();
  await page.getByRole('button', { name: 'Refresh releases' }).click();
  await page.getByRole('combobox', { name: 'Release', exact: true }).selectOption('opaque');
  await page.getByRole('button', { name: 'Download', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Release expired. Refresh releases.');
  await expect(page.getByRole('button', { name: 'Download', exact: true })).toBeDisabled();
  expect(addCount).toBe(1);
});

test('movie search sorting explains that it applies to loaded results', async ({ page }) => {
  await setup(page);
  await page.getByRole('button', { name: 'Movies', exact: true }).click();
  const query = page.getByLabel('Search movies and TV shows');
  await query.fill('Movie');
  await query.press('Enter');
  const sort = page.getByRole('combobox', { name: 'Sort results' });
  await sort.selectOption('rating');
  await expect(sort).toHaveAccessibleDescription('Movie search results are sorted within the results loaded so far. Load more to compare more titles.');
});


test('catalog setup warnings link to settings and retry after returning', async ({ page }) => {
  let ready = false;
  await setup(page, url => {
    if (url.pathname === '/api/search' && !ready) return { items: [movie, show], warnings: ['Set up TMDB on the computer to browse movies.'], pageComplete: false, hasMore: false };
    if (url.pathname === '/api/integrations') return { prowlarrConfigured: false, tmdbConfigured: false, environmentControlled: [] };
  });
  await expect(page.getByText('Set up TMDB on the computer to browse movies.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Open settings' }).click();
  await expect(page.getByRole('heading', { name: 'Connections' })).toBeVisible();
  ready = true;
  await page.getByRole('navigation').getByRole('button', { name: 'Discover' }).click();
  await expect(page.getByRole('heading', { name: 'Movie', exact: true })).toBeVisible();
});
