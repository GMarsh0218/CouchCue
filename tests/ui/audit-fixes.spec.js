import { test, expect } from '@playwright/test';

const movie = (id, title, rating = 8, year = 2025) => ({
  id: String(id), kind: 'movie', title, rating, year,
  genres: ['Drama'], summary: 'A test selection.', poster: null,
});
const firstMovie = movie(1, 'First movie');
const folder = path => ({ path, parent: 'C:\\', items: [] });
const reply = (body, status = 200) => ({ body, status });

async function start(page, respond = () => undefined) {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    let result = await respond(url, request);
    if (!result) {
      if (url.pathname === '/api/status') result = reply({ name: 'Test PC', delugeConfigured: true, torrentMoveEnabled: true });
      else if (url.pathname === '/api/search') result = reply({ items: [firstMovie], hasMore: false, pageComplete: true, warnings: [] });
      else if (url.pathname === '/api/options') result = reply({ tvFolder: '', moviesFolder: 'C:\\Media' });
      else if (url.pathname === '/api/folders') result = reply(folder(url.searchParams.get('path')));
      else if (url.pathname === '/api/selections') result = reply({ receiptId: 'test-receipt', handlerStatus: 'succeeded' });
      else if (['/api/inbox', '/api/torrents', '/api/seasons'].includes(url.pathname)) result = reply({ items: [] });
      else result = reply({ error: `Unexpected test endpoint: ${url.pathname}` }, 500);
    }
    await route.fulfill({ status: result.status, contentType: 'application/json', body: JSON.stringify(result.body) });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'First movie', exact: true })).toBeVisible();
}

async function openFolders(page) {
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Options', exact: true }).click();
  await page.getByRole('button', { name: 'Browse PC', exact: true }).nth(1).click();
}

test('focus stays in the modal while Save disables and after it succeeds', async ({ page }) => {
  let release;
  const pending = new Promise(resolve => { release = resolve; });
  await start(page, async url => {
    if (url.pathname === '/api/selections') {
      await pending;
      return reply({ receiptId: 'saved', handlerStatus: 'succeeded' });
    }
  });
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'First movie', exact: true });
  try {
    await page.getByRole('button', { name: 'Save to inbox', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Saving…', exact: true })).toBeDisabled();
    expect(await page.locator('#root').evaluate(el => el.inert)).toBe(true);
    for (const key of ['Tab', 'Shift+Tab', 'Tab', 'Tab', 'Shift+Tab']) {
      await page.keyboard.press(key);
      expect(await dialog.evaluate(el => el.contains(document.activeElement))).toBe(true);
    }
  } finally { release(); }
  await expect(page.getByRole('button', { name: 'Saved to inbox.', exact: true })).toBeVisible();
  await page.keyboard.press('Tab');
  expect(await dialog.evaluate(el => el.contains(document.activeElement))).toBe(true);
  await page.getByRole('button', { name: 'Close dialog', exact: true }).click();
  expect(await page.locator('#root').evaluate(el => el.inert)).toBe(false);
  await expect(page.locator('.card').first()).toBeFocused();
});

test('an expired pairing code replaces the title modal with pairing', async ({ page }) => {
  await start(page, url => url.pathname === '/api/selections' ? reply({ error: 'Enter the pairing code.' }, 401) : undefined);
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await page.getByRole('button', { name: 'Save to inbox', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(1);
  await expect(page.getByRole('dialog', { name: 'Connect your computer' })).toBeVisible();
  await page.getByLabel('Pairing code', { exact: true }).fill('replacement');
});

test('editing or failing a folder lookup cannot select the old folder', async ({ page }) => {
  await start(page, url => url.pathname === '/api/folders' && url.searchParams.get('path') === 'C:\\Missing'
    ? reply({ error: 'Folder does not exist.' }, 400) : undefined);
  await openFolders(page);
  const useFolder = page.getByRole('button', { name: 'Use this folder', exact: true });
  await expect(useFolder).toBeEnabled();
  const input = page.getByLabel('PC folder path', { exact: true });
  await input.fill('C:\\Missing');
  await expect(useFolder).toBeDisabled();
  await page.getByRole('button', { name: 'Open', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('Folder does not exist.');
  await expect(useFolder).toBeDisabled();
  await input.fill('C:\\New');
  await page.getByRole('button', { name: 'Open', exact: true }).click();
  await expect(useFolder).toBeEnabled();
  await useFolder.click();
  await expect(page.getByLabel('Movies folder', { exact: true })).toHaveValue('C:\\New');
});

test('a superseded folder response cannot replace the newly selected path', async ({ page }) => {
  let releaseOld;
  let oldStarted;
  const pending = new Promise(resolve => { releaseOld = resolve; });
  const started = new Promise(resolve => { oldStarted = resolve; });
  await start(page, async url => {
    if (url.pathname === '/api/folders' && url.searchParams.get('path') === 'C:\\Media') {
      oldStarted();
      await pending;
      return reply(folder('C:\\Media'));
    }
  });
  await openFolders(page);
  await started;
  try {
    await page.getByLabel('PC folder path', { exact: true }).fill('C:\\New');
    await page.getByRole('button', { name: 'Open', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Use this folder', exact: true })).toBeEnabled();
    releaseOld();
    await page.getByRole('button', { name: 'Use this folder', exact: true }).click();
    await expect(page.getByLabel('Movies folder', { exact: true })).toHaveValue('C:\\New');
  } finally { releaseOld(); }
});

for (const [sort, label, highRating, highYear] of [['rating', 'Top rated', 10, 2024], ['newest', 'Newest release', 7, 2026]]) {
  test(`${label} stays ordered after appending another catalog page`, async ({ page }) => {
    await start(page, url => {
      if (url.pathname !== '/api/search') return;
      const next = url.searchParams.get('page') === '2';
      return reply({
        items: next ? [movie(2, 'Later page winner', highRating, highYear)] : [firstMovie],
        hasMore: !next, pageComplete: true, warnings: [],
      });
    });
    await page.getByRole('combobox', { name: 'Sort results' }).selectOption(sort);
    await expect(page.getByRole('button', { name: /Explore more/ })).toBeEnabled();
    await page.getByRole('button', { name: /Explore more/ }).click();
    await expect(page.locator('.card h3')).toHaveText(['Later page winner', 'First movie']);
    await expect(page.getByText('TV sorting compares loaded titles.', { exact: false })).toBeVisible();
  });
}

test('partial catalog pages must be retried and retain healthy provider results', async ({ page }) => {
  let attempts = 0;
  const requested = [];
  await start(page, url => {
    if (url.pathname !== '/api/search') return;
    const pageNumber = Number(url.searchParams.get('page'));
    requested.push(pageNumber);
    if (pageNumber === 1) return reply({ items: [firstMovie], hasMore: true, pageComplete: true, warnings: [] });
    attempts += 1;
    return reply(attempts === 1
      ? { items: [movie(2, 'Healthy provider')], hasMore: true, pageComplete: false, warnings: ['Movie catalog is unavailable. Try again shortly.'] }
      : { items: [movie(3, 'Recovered provider')], hasMore: false, pageComplete: true, warnings: [] });
  });
  await page.getByRole('button', { name: /Explore more/ }).click();
  await expect(page.getByText('Movie catalog is unavailable.', { exact: false })).toBeVisible();
  await expect(page.getByRole('button', { name: /Explore more/ })).toBeDisabled();
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.locator('.card h3')).toHaveText(['First movie', 'Healthy provider', 'Recovered provider']);
  expect(requested).toEqual([1, 2, 2]);
});

test('remote move restrictions are explained without allowing a move request', async ({ page }) => {
  let moves = 0;
  await start(page, url => {
    if (url.pathname === '/api/status') return reply({ name: 'Test PC', delugeConfigured: true, torrentMoveEnabled: false });
    if (url.pathname === '/api/deluge/torrents') return reply({
      items: [{ torrent_id: 'ab'.repeat(20), name: 'Test download', progress: 100, state: 'Seeding', is_finished: true }], total: 1,
    });
    if (url.pathname === '/api/deluge/move') { moves += 1; return reply({ message: 'Unexpected move' }); }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Torrents', exact: true }).click();
  await page.getByRole('button', { name: 'Move download', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Move torrent download' });
  await expect(dialog.getByText('Folder moves are unavailable.', { exact: false })).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'Move download', exact: true })).toHaveCount(0);
  expect(moves).toBe(0);
});

test('resubmitting a completed first page replaces stale titles', async ({ page }) => {
  let searches = 0;
  await start(page, url => {
    if (url.pathname !== '/api/search') return;
    searches += 1;
    return reply({ items: searches === 1 ? [firstMovie] : [movie(2, 'Replacement movie')], hasMore: false, pageComplete: true, warnings: [] });
  });
  await page.getByRole('button', { name: 'Search', exact: true }).click();
  await expect(page.locator('.card h3')).toHaveText(['Replacement movie']);
});

test('persisted hook warnings remain visible in inbox and selected details', async ({ page }) => {
  const warning = 'Saved on your computer, but the custom Python handler failed.';
  await start(page, url => url.pathname === '/api/inbox' ? reply({ items: [{
    ...firstMovie, receiptId: 'saved', receivedAt: '2026-10-24T12:00:00Z', handlerStatus: 'failed', handlerWarning: warning,
  }] }) : undefined);
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Sent to computer', exact: true }).click();
  await expect(page.locator('.card')).toContainText(warning);
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'First movie', exact: true })).toContainText(warning);
});

test('TV sorting scope is visible at phone widths', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await start(page);
  await page.getByRole('combobox', { name: 'Sort results' }).selectOption('rating');
  await expect(page.getByText('TV sorting compares loaded titles.', { exact: true })).toBeVisible();
});
