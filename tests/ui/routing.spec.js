import { test, expect } from '@playwright/test';

const movie = { id: '1', kind: 'movie', title: 'Test movie', year: 2025, genres: ['Drama'] };
const heading = (page, name) => page.getByRole('heading', { name, exact: true });
const nav = (page, name) => page.getByRole('navigation').getByRole('button', { name, exact: true });

async function open(page, path, { code = 'test-code', status = {}, onSave, details = () => ({ json: movie }), searches = [] } = {}) {
  if (code) await page.addInitScript(value => sessionStorage.setItem('couch-code', value), code);
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const endpoint = new URL(route.request().url()).pathname;
    let json = { items: [], warnings: [], matches: {} };
    if (endpoint === '/api/status') json = { name: 'PC', torrentEngineReady: true, canManageFolders: true, ...status };
    if (endpoint === '/api/details') return route.fulfill(details());
    if (endpoint === '/api/search') searches.push(Object.fromEntries(new URL(route.request().url()).searchParams));
    if (endpoint === '/api/search') json = { items: [movie], hasMore: false };
    if (endpoint === '/api/options') json = { downloadFolder: 'C:\\Downloads' };
    if (endpoint === '/api/integrations') json = { releaseProvider: 'auto' };
    if (endpoint === '/api/selections') await onSave;
    await route.fulfill({ json });
  });
  await page.goto(path);
}

for (const [path, name] of [['/inbox', 'Inbox'], ['/downloads', 'Your download queue is empty.'], ['/settings', 'Settings'], ['/settings/folders', 'Folder locations']]) {
  test(`${path} opens directly and survives a reload`, async ({ page }) => {
    await open(page, path);
    await expect(heading(page, name)).toBeVisible();
    await page.reload();
    await expect(heading(page, name)).toBeVisible();
    await expect(page).toHaveURL(path);
  });
}

test('Back and Forward move between views and settings screens', async ({ page }) => {
  await open(page, '/');
  await nav(page, 'Inbox').click();
  await expect(page).toHaveURL('/inbox');
  await expect(page).toHaveTitle('Inbox · Couch Cue');
  await expect(nav(page, 'Inbox')).toHaveAttribute('aria-current', 'page');
  await nav(page, 'Settings').click();
  await page.getByRole('button', { name: /^Folder locations/ }).click();
  await expect(page).toHaveURL('/settings/folders');
  await page.goBack();
  await expect(page).toHaveURL('/settings');
  await expect(heading(page, 'Folder locations')).toHaveCount(0);
  await page.goBack();
  await expect(heading(page, 'Inbox')).toBeVisible();
  await page.goBack();
  await expect(heading(page, 'Test movie')).toBeVisible();
  await page.goForward();
  await expect(heading(page, 'Inbox')).toBeVisible();
});

test('unknown paths and unavailable settings screens fall back', async ({ page }) => {
  await open(page, '/nowhere/');
  await expect(heading(page, 'Test movie')).toBeVisible();
  await expect(page).toHaveURL('/');
  await page.goto('/settings/access');
  await expect(page.getByText('Media sources', { exact: true })).toBeVisible();
});

test('a linked page opens after connecting', async ({ page }) => {
  await open(page, '/inbox', { code: '' });
  await page.getByRole('button', { name: 'Enter connection code' }).click();
  await page.getByLabel('Connection code', { exact: true }).fill('sample');
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await expect(heading(page, 'Inbox')).toBeVisible();
  await expect(page).toHaveURL('/inbox');
});

test('Back closes a title and closing it leaves no extra history', async ({ page }) => {
  await open(page, '/downloads');
  await nav(page, 'Discover').click();
  const dialog = page.getByRole('dialog', { name: 'Test movie' });
  await heading(page, 'Test movie').click();
  await expect(dialog).toBeVisible();
  await page.goBack();
  await expect(dialog).toHaveCount(0);
  await expect(page).toHaveURL('/');

  await heading(page, 'Test movie').click();
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => history.state)).toBeNull();
  await page.goBack();
  await expect(page).toHaveURL('/downloads');
});

test('navigating or reopening right after closing a title is not undone', async ({ page }) => {
  await open(page, '/');
  const dialog = page.getByRole('dialog', { name: 'Test movie' });
  await heading(page, 'Test movie').click();
  await expect(dialog).toBeVisible();
  await page.evaluate(async () => {
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await Promise.resolve();
    [...document.querySelectorAll('nav button')].find(button => button.textContent === 'Inbox').click();
  });
  await expect(heading(page, 'Inbox')).toBeVisible();
  await page.waitForTimeout(200);
  await expect(page).toHaveURL('/inbox');
  await expect(dialog).toHaveCount(0);
});

test('Back keeps a title open while it is saving', async ({ page }) => {
  let finish;
  await open(page, '/', { onSave: new Promise(resolve => { finish = resolve; }) });
  const dialog = page.getByRole('dialog', { name: 'Test movie' });
  await heading(page, 'Test movie').click();
  await dialog.getByRole('button', { name: 'Save to inbox' }).click();
  await expect(dialog.getByRole('button', { name: 'Saving…' })).toBeVisible();
  await page.evaluate(() => history.back());
  await page.waitForTimeout(200);
  await expect(dialog).toBeVisible();
  finish();
  await expect(dialog.getByRole('button', { name: 'Saved to inbox.' })).toBeVisible();
  await page.goBack();
  await expect(dialog).toHaveCount(0);
});

test('a Discover link restores the search, type, sort and filters', async ({ page }) => {
  const searches = [];
  const link = '/?q=space&kind=tv&sort=newest&genre=Drama&yearFrom=2000&minRating=7';
  await open(page, link, { searches });
  await expect(page.getByLabel('Search movies and TV shows')).toHaveValue('space');
  await expect(page.getByRole('button', { name: 'TV shows', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByLabel('Sort results')).toHaveValue('newest');
  await expect(page.getByRole('button', { name: 'Genre: Drama' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Year: From 2000' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Rating: ★ 7+' })).toBeVisible();
  expect(searches[0]).toEqual({ q: 'space', kind: 'tv', sort: 'newest', page: '1', genre: 'Drama', yearFrom: '2000', yearTo: '', minRating: '7' });
  await nav(page, 'Inbox').click();
  await expect(page).toHaveURL('/inbox');
  await nav(page, 'Discover').click();
  await expect(page).toHaveURL(link);
  await page.getByRole('button', { name: 'Clear all' }).click();
  await expect(page).toHaveURL('/?q=space&kind=tv&sort=newest');
});

test('Back undoes a search and a type change, and filters add no history', async ({ page }) => {
  const searches = [];
  await open(page, '/', { searches });
  const input = page.getByLabel('Search movies and TV shows');
  await input.fill('dune');
  await input.press('Enter');
  await expect(page).toHaveURL('/?q=dune');
  await page.getByLabel('Sort results').selectOption('rating');
  await expect(page).toHaveURL('/?q=dune&sort=rating');
  await page.getByRole('button', { name: 'TV shows', exact: true }).click();
  await expect(page).toHaveURL('/?q=dune&kind=tv&sort=rating');
  await page.goBack();
  await expect(page).toHaveURL('/?q=dune&sort=rating');
  await expect(page.getByRole('button', { name: 'Movies', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await page.goBack();
  await expect(page).toHaveURL('/');
  await expect(input).toHaveValue('');
  await page.goForward();
  await expect(input).toHaveValue('dune');
});

test('values the filters cannot show are dropped from a link', async ({ page }) => {
  await open(page, '/?kind=radio&genre=Nope&yearFrom=2020&yearTo=2010&minRating=99&title=bad&x=1');
  await expect(heading(page, 'Test movie')).toBeVisible();
  await expect(page).toHaveURL('/?yearFrom=2020');
});

test('a title has a link that survives reload, Back and Forward', async ({ page }) => {
  await open(page, '/?q=test');
  const dialog = page.getByRole('dialog', { name: 'Test movie' });
  await heading(page, 'Test movie').click();
  await expect(page).toHaveURL('/?q=test&title=movie-yts-1');
  await expect(page).toHaveTitle('Test movie · Couch Cue');
  await page.reload();
  await expect(dialog).toBeVisible();
  await page.goBack();
  await expect(dialog).toHaveCount(0);
  await expect(page).toHaveURL('/?q=test');
  await page.goForward();
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(page).toHaveURL('/?q=test');
  await page.waitForTimeout(200);
  await expect(dialog).toHaveCount(0);
});

test('closing a title opened from a link stays on its results', async ({ page }) => {
  await open(page, '/?q=test&title=movie-yts-1');
  const dialog = page.getByRole('dialog', { name: 'Test movie' });
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(page).toHaveURL('/?q=test');
  await page.waitForTimeout(200);
  await expect(dialog).toHaveCount(0);
});

test('a linked title that fails to load can be retried or dismissed', async ({ page }) => {
  let fail = true;
  await open(page, '/?title=movie-tmdb-1', { details: () => fail ? { status: 502, json: { error: 'TMDB is unavailable.' } } : { json: movie } });
  const alert = page.getByRole('alert');
  await expect(alert).toContainText('Couldn’t open the linked title. TMDB is unavailable.');
  await alert.getByRole('button', { name: 'Dismiss' }).click();
  await expect(alert).toHaveCount(0);
  await expect(page).toHaveURL('/');
  await page.goto('/?title=movie-tmdb-1');
  await expect(alert).toBeVisible();
  fail = false;
  await alert.getByRole('button', { name: 'Try again' }).click();
  await expect(page.getByRole('dialog', { name: 'Test movie' })).toBeVisible();
});

test('inbox titles stay out of the URL', async ({ page }) => {
  await open(page, '/');
  await page.route('**/api/inbox', route => route.fulfill({ json: { items: [{ ...movie, receiptId: 'r1' }] } }));
  await nav(page, 'Inbox').click();
  await heading(page, 'Test movie').click();
  await expect(page.getByRole('dialog', { name: 'Test movie' })).toBeVisible();
  await expect(page).toHaveURL('/inbox');
  await page.goBack();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page).toHaveURL('/inbox');
});
