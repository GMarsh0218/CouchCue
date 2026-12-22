import { test, expect } from '@playwright/test';

const movie = (id, title, rating = 8, year = 2025) => ({
  id: String(id), kind: 'movie', source: 'tmdb', title, rating, year,
  genres: ['Drama'], summary: 'A test selection.', poster: null,
});
const firstMovie = movie(1, 'First movie');
const reply = (body, status = 200) => ({ body, status });

async function start(page, respond = () => undefined) {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    let result = await respond(url, request);
    if (result?.abort) { await route.abort(); return; }
    if (!result) {
      if (url.pathname === '/api/status') result = reply({ name: 'Test PC', online: true, torrentEngineReady: true, torrentEngineError: null, torrentMoveEnabled: true, canManageFolders: true });
      else if (url.pathname === '/api/search') result = reply({ items: [firstMovie], hasMore: false, pageComplete: true, warnings: [] });
      else if (url.pathname === '/api/integrations') result = reply({ prowlarrConfigured: false, tmdbConfigured: false, environmentControlled: [] });
      else if (url.pathname === '/api/options') result = reply({ tvFolder: '', moviesFolder: 'C:\\Media', downloadFolder: 'C:\\Downloads\\CouchCue', downloadLimitKiB: 0, uploadLimitKiB: 0, maxDownloads: 3, seedingMode: 'ratio', seedRatio: 1 });
      else if (url.pathname === '/api/selections') result = reply({ receiptId: 'test-receipt', handlerStatus: 'succeeded' });
      else if (['/api/inbox', '/api/seasons'].includes(url.pathname)) result = reply({ items: [] });
      else result = reply({ error: `Unexpected test endpoint: ${url.pathname}` }, 500);
    }
    await route.fulfill({ status: result.status, contentType: 'application/json', body: JSON.stringify(result.body) });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'First movie', exact: true })).toBeVisible();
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

for (const failure of ['network', 'server']) {
  test(`a ${failure} status failure preserves TV details and magnet through recovery`, async ({ page }) => {
    await page.clock.install();
    let offline = false;
    await start(page, url => {
      if (url.pathname === '/api/status' && offline) return failure === 'network' ? { abort: true } : reply({ error: 'Temporarily unavailable' }, 503);
      if (url.pathname === '/api/search') return reply({ items: [firstMovie, { ...movie(2, 'Test series'), kind: 'tv', source: 'tvmaze' }], hasMore: false });
    });
    await page.getByRole('heading', { name: 'Test series', exact: true }).click();
    await page.getByLabel('Download method').selectOption('manual');
    const magnet = page.getByLabel('TV magnet link', { exact: true });
    await magnet.fill('magnet:?xt=urn:btih:unsaved');
    offline = true;
    await page.clock.fastForward(10000);
    await expect(page.getByRole('dialog', { name: 'Test series', exact: true }).getByRole('status')).toContainText('Reconnecting…');
    await expect(magnet).toHaveValue('magnet:?xt=urn:btih:unsaved');
    await expect(page.getByRole('dialog', { name: 'Connect your computer' })).toHaveCount(0);
    await page.clock.fastForward(10000);
    await expect(magnet).toHaveValue('magnet:?xt=urn:btih:unsaved');
    offline = false;
    await page.clock.fastForward(10000);
    await expect(page.getByText('Reconnecting…', { exact: false })).toHaveCount(0);
    await expect(magnet).toHaveValue('magnet:?xt=urn:btih:unsaved');
  });
}

test('reconnecting preserves unsaved settings without reloading or saving them', async ({ page }) => {
  await page.clock.install();
  let offline = false, reads = 0, saves = 0;
  await start(page, (url, request) => {
    if (url.pathname === '/api/status' && offline) return { abort: true };
    if (url.pathname === '/api/options') { if (request.method() === 'POST') saves++; else reads++; }
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  const limit = page.getByLabel('Simultaneous downloads', { exact: true });
  await expect(limit).toHaveValue('3');
  await limit.fill('7');
  offline = true;
  await page.clock.fastForward(10000);
  await expect(page.getByRole('status')).toContainText('Reconnecting…');
  await expect(limit).toHaveValue('7');
  offline = false;
  await page.clock.fastForward(10000);
  await expect(page.getByText('Reconnecting…', { exact: false })).toHaveCount(0);
  await expect(limit).toHaveValue('7');
  expect(reads).toBe(1);
  expect(saves).toBe(0);
});

test('an invalid status code opens pairing and stops retrying the rejected code', async ({ page }) => {
  await page.clock.install();
  let invalid = false, checks = 0;
  await start(page, url => {
    if (url.pathname === '/api/status') {
      checks++;
      if (invalid) return reply({ error: 'Invalid pairing code' }, 401);
    }
  });
  invalid = true;
  await page.clock.fastForward(10000);
  await expect(page.getByRole('dialog', { name: 'Connect your computer' })).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('couch-code'))).toBeNull();
  await page.clock.fastForward(20000);
  expect(checks).toBe(2);
});

test('explicit disconnect clears pairing and returns to the connect screen', async ({ page }) => {
  await start(page);
  await page.getByRole('button', { name: 'Computer connected', exact: true }).click();
  await page.getByRole('button', { name: 'Disconnect this browser' }).click();
  await expect(page.getByRole('button', { name: 'Enter connection code', exact: true })).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('couch-code'))).toBeNull();
});

test('an invalid code from another API request also opens pairing', async ({ page }) => {
  await start(page, url => url.pathname === '/api/inbox' ? reply({ error: 'Invalid pairing code' }, 401) : undefined);
  await page.getByRole('navigation').getByRole('button', { name: 'Inbox', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Connect your computer' })).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('couch-code'))).toBeNull();
});

test('an expired pairing code replaces the title modal with pairing', async ({ page }) => {
  await start(page, url => url.pathname === '/api/selections' ? reply({ error: 'Enter the pairing code.' }, 401) : undefined);
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await page.getByRole('button', { name: 'Save to inbox', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(1);
  await expect(page.getByRole('dialog', { name: 'Connect your computer' })).toBeVisible();
  await page.getByLabel('Connection code', { exact: true }).fill('replacement');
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
    await expect(page.getByRole('combobox', { name: 'Sort results' })).toHaveAccessibleDescription('');
    await expect(page.locator('#catalog-sort-scope')).toHaveCount(0);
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

test('Downloads keeps actions beside the filter and refreshes completed items', async ({ page }) => {
  let polls = 0;
  await start(page, url => {
    if (url.pathname === '/api/downloads') {
      polls++;
      return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Test download', state: 'Paused', is_finished: true, pause_reason: 'seeding_stopped', download_location: 'C:\\Media' }], total: 1 });
    }
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Downloads' }).click();
  await expect(page.getByRole('heading', { name: 'Test download' })).toBeVisible();
  await expect(page.getByText(/Saved in |Sharing stopped by your preference|Refreshes every/)).toHaveCount(0);
  await expect.poll(() => polls, { timeout: 3500 }).toBeGreaterThan(1);
  const filter = page.getByLabel('Filter torrents');
  const refresh = page.getByRole('button', { name: 'Refresh', exact: true });
  await expect(page.getByRole('button', { name: 'Open download folder' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Open', exact: true })).toHaveCount(0);
  for (const colorScheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme });
    for (const width of [1280, 700, 370]) {
      await page.setViewportSize({ width, height: 800 });
      const box = await filter.boundingBox();
      const action = await refresh.boundingBox();
      const svg = await refresh.locator('svg').boundingBox();
      expect(Math.abs(action.y - box.y)).toBeLessThan(10);
      expect(action.x + action.width).toBeLessThanOrEqual(width);
      expect(Math.abs((svg.x + svg.width / 2) - (action.x + action.width / 2))).toBeLessThanOrEqual(1);
      expect(Math.abs((svg.y + svg.height / 2) - (action.y + action.height / 2))).toBeLessThanOrEqual(1);
    }
  }
  await filter.focus();
  await page.keyboard.press('Tab');
  await expect(refresh).toBeFocused();
});

test('remote devices cannot open folder moves', async ({ page }) => {
  let moves = 0;
  await start(page, url => {
    if (url.pathname === '/api/status') return reply({ name: 'Test PC', online: true, torrentEngineReady: true, torrentEngineError: null, torrentMoveEnabled: false, canManageFolders: false });
    if (url.pathname === '/api/downloads') return reply({
      items: [{ torrent_id: 'ab'.repeat(20), name: 'Test download', progress: 100, state: 'Seeding', is_finished: true, download_location: 'C:\\Media' }], total: 1,
    });
    if (url.pathname === '/api/downloads/move') { moves += 1; return reply({ message: 'Unexpected move' }); }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Test download', exact: true })).toBeVisible();
  await page.getByRole('button', { name: /More actions for/ }).click();
  await expect(page.getByRole('button', { name: 'Open download folder' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Open', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Move download', exact: true })).toHaveCount(0);
  await expect(page.getByRole('dialog', { name: 'Move torrent download' })).toHaveCount(0);
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Folder locations/ }).click();
  await expect(page.getByText('Folder locations are read-only here.', { exact: false })).toBeVisible();
  expect(moves).toBe(0);
});

test('local devices explain unavailable moves without allowing a move request', async ({ page }) => {
  let moves = 0;
  await start(page, url => {
    if (url.pathname === '/api/status') return reply({ name: 'Test PC', online: true, torrentEngineReady: true, torrentEngineError: null, torrentMoveEnabled: false, canManageFolders: true });
    if (url.pathname === '/api/downloads') return reply({
      items: [{ torrent_id: 'ab'.repeat(20), name: 'Test download', progress: 100, state: 'Seeding', is_finished: true }], total: 1,
    });
    if (url.pathname === '/api/downloads/move') { moves += 1; return reply({ message: 'Unexpected move' }); }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await page.getByRole('button', { name: /More actions for/ }).click();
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
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Inbox', exact: true }).click();
  await expect(page.locator('.card')).toContainText(warning);
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'First movie', exact: true })).toContainText(warning);
});

test('TV sorting scope is visible at phone widths', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await start(page);
  const sort = page.getByRole('combobox', { name: 'Sort results' });
  await expect(page.getByRole('button', { name: 'Everything', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Movies', exact: true })).toHaveAttribute('aria-pressed', 'true');
  for (const kind of ['TV shows']) {
    await page.getByRole('button', { name: kind, exact: true }).click();
    await expect(sort.locator('option[value="rating"]')).toHaveText('Rating (loaded)');
    await expect(sort.locator('option[value="newest"]')).toHaveText('Year (loaded)');
    for (const value of ['rating', 'newest']) {
      await sort.selectOption(value);
      await expect(page.locator('#catalog-sort-scope')).toBeVisible();
      await expect(sort).toHaveAccessibleDescription('TV titles are sorted within the results loaded so far. Load more to compare more titles.');
    }
  }
  await page.getByRole('button', { name: 'Movies', exact: true }).click();
  await expect(sort.locator('option[value="rating"]')).toHaveText('Top rated');
  await expect(sort.locator('option[value="newest"]')).toHaveText('Newest release');
  await expect(page.locator('#catalog-sort-scope')).toHaveCount(0);
  await page.getByRole('button', { name: 'TV shows', exact: true }).click();
  await sort.selectOption('popular');
  await expect(page.locator('#catalog-sort-scope')).toHaveCount(0);
});


test('remove torrent keeps files, prevents duplicate requests and refreshes the list', async ({ page }) => {
  let removed = false, calls = 0, release;
  const pending = new Promise(resolve => { release = resolve; });
  await start(page, async (url, request) => {
    if (url.pathname === '/api/downloads') return reply({
      items: removed ? [] : [{ torrent_id: 'ab'.repeat(20), name: 'Keep this movie', state: 'Seeding', progress: 100 }], total: removed ? 0 : 1,
    });
    if (url.pathname === '/api/downloads/remove') {
      calls += 1;
      expect(request.method()).toBe('POST');
      expect(request.postDataJSON()).toEqual({ torrentId: 'ab'.repeat(20) });
      await pending;
      removed = true;
      return reply({ message: 'Torrent removed. Downloaded files were kept.' });
    }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await page.getByRole('button', { name: 'More actions for Keep this movie', exact: true }).click();
  page.once('dialog', dialog => dialog.accept());
  await page.getByRole('button', { name: 'Remove from Downloads', exact: true }).click();
  try { await expect(page.getByRole('button', { name: 'Removing…', exact: true })).toBeDisabled(); }
  finally { release(); }
  await expect(page.getByText('Torrent removed. Downloaded files were kept.', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Keep this movie' })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Your download queue is empty.' })).toBeVisible();
  expect(calls).toBe(1);
});

test('failed torrent removal leaves the torrent listed and allows retry', async ({ page }) => {
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Keep this movie', state: 'Seeding' }], total: 1 });
    if (url.pathname === '/api/downloads/remove') return reply({ error: 'Removal unavailable. Restart Couch Cue.' }, 502);
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await page.getByRole('button', { name: 'More actions for Keep this movie', exact: true }).click();
  page.once('dialog', dialog => dialog.accept());
  await page.getByRole('button', { name: 'Remove from Downloads', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Removal unavailable. Restart Couch Cue.');
  await expect(page.getByRole('heading', { name: 'Keep this movie' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Remove from Downloads', exact: true })).toBeEnabled();
});

test('download cards hide raw release names until detailed torrent info is enabled and show transfer destination', async ({ page }) => {
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({
      items: [{
        torrent_id: 'cd'.repeat(20),
        name: 'Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.H.265',
        kind: 'movie',
        state: 'Downloading',
        progress: 68.4,
        download_payload_rate: 14_800_000,
        upload_payload_rate: 1_200_000,
        eta: 360,
        total_done: 8_400_000_000,
        total_wanted: 12_300_000_000,
        num_seeds: 42,
        num_peers: 8,
        is_finished: false,
        download_location: 'C:\\Users\\test\\Downloads\\.couchcue-staging\\cd',
        move_completed: true,
        move_completed_path: 'D:\\Media\\Movies',
      }],
      total: 1,
    });
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Dune Part Two (2024)' })).toBeVisible();
  await page.getByRole('button', { name: /More actions for/ }).click();
  await page.getByRole('button', { name: 'View details' }).click();
  await expect(page.getByText('Transfers to D:\\Media\\Movies', { exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('button', { name: 'View details' })).toBeFocused();
  await expect(page.getByText('Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.H.265')).toHaveCount(0);
  await expect(page.getByText('Downloading in C:\\Users\\test\\Downloads\\.couchcue-staging\\cd')).toHaveCount(0);

  const nav = page.getByRole('navigation', { name: 'Main navigation' });
  await nav.getByRole('button', { name: 'Settings', exact: true }).click();
  const toggle = page.getByRole('switch', { name: 'Show detailed torrent info', exact: true });
  await expect(toggle).not.toBeChecked();
  await toggle.click();
  await expect(toggle).toBeChecked();
  await nav.getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(toggle).toHaveCount(0);
  await expect(page.getByText('Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.H.265', { exact: true })).toBeVisible();
  await expect(page.getByText('Downloading in C:\\Users\\test\\Downloads\\.couchcue-staging\\cd', { exact: true })).toBeVisible();
  await expect(page.getByText('42 seeds / 8 peers', { exact: true })).toBeVisible();
});


test('pause and resume refresh the queue and explain a reached ratio', async ({ page }) => {
  let state = 'Paused', reason = 'ratio_reached';
  const actions = [];
  await start(page, (url, request) => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Sharing movie', state, progress: 100, ratio: 1.25, pause_reason: reason, error: '' }], total: 1 });
    if (['/api/downloads/pause', '/api/downloads/resume'].includes(url.pathname)) {
      expect(request.postDataJSON()).toEqual({ torrentId: 'ab'.repeat(20) });
      actions.push(url.pathname);
      state = url.pathname.endsWith('/resume') ? 'Seeding' : 'Paused'; reason = '';
      return reply({ message: state === 'Seeding' ? 'Download resumed.' : 'Download paused.' });
    }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByText('1.25', { exact: true })).toBeVisible();
  await expect(page.getByText('Resume to continue sharing beyond the target ratio.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Resume Sharing movie', exact: true }).click();
  await expect(page.getByText('Download resumed.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Pause Sharing movie', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Resume Sharing movie', exact: true })).toBeVisible();
  expect(actions).toEqual(['/api/downloads/resume', '/api/downloads/pause']);
});

test('retry invokes resume for a recoverable torrent error', async ({ page }) => {
  let action = 'retry', state = 'Error', error = 'Download failed.';
  const actions = [];
  await start(page, (url, request) => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Retry movie', state, action, error }], total: 1 });
    if (url.pathname === '/api/downloads/resume') {
      actions.push(request.postDataJSON());
      action = 'pause'; state = 'Downloading'; error = '';
      return reply({ message: 'Torrent resumed.' });
    }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Download failed.');
  await page.getByRole('button', { name: 'Retry Retry movie', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Pause Retry movie', exact: true })).toBeVisible();
  expect(actions).toEqual([{ torrentId: 'ab'.repeat(20) }]);
});

test('an unrecoverable storage error offers no pause or retry action', async ({ page }) => {
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Storage issue', state: 'Error', action: null, error: 'Resolve storage first.' }], total: 1 });
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Resolve storage first.');
  await expect(page.getByRole('button', { name: /^(Pause|Resume|Retry)\b/ })).toHaveCount(0);
});

test('move recovery waits for magnet metadata before choosing the folder again', async ({ page }) => {
  let fetching = false, recovered = false;
  const choices = [];
  page.on('dialog', dialog => dialog.accept());
  await start(page, (url, request) => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Recover movie', state: recovered ? 'Paused' : 'Error', action: recovered ? 'resume' : null, error: recovered ? '' : 'Interrupted move.', recovery_paths: recovered ? [] : ['C:\\source', 'C:\\destination'], recovery_metadata_fetching: fetching }], total: 1 });
    if (url.pathname === '/api/downloads/recover-storage') {
      choices.push(request.postDataJSON().choice);
      if (choices.length === 1) { fetching = true; return reply({ message: 'Fetching torrent metadata.' }); }
      recovered = true;
      return reply({ message: 'Folder selected.' });
    }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await page.getByRole('button', { name: 'Use this folder' }).nth(1).click();
  await expect(page.getByText('Fetching torrent metadata. Choose the folder again when it is ready.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Use this folder' }).nth(1)).toBeDisabled();
  fetching = false;
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await page.getByRole('button', { name: 'Use this folder' }).nth(1).click();
  await expect(page.getByRole('button', { name: 'Resume Recover movie', exact: true })).toBeVisible();
  expect(choices).toEqual(['destination', 'destination']);
});

test('download options save numeric limits and all seeding modes', async ({ page }) => {
  const saved = [];
  await start(page, (url, request) => {
    if (url.pathname === '/api/options' && request.method() === 'POST') { saved.push(request.postDataJSON()); return reply(request.postDataJSON()); }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  await page.getByLabel('Download speed limit (KiB/s)', { exact: true }).fill('512');
  await page.getByLabel('Upload speed limit (KiB/s)', { exact: true }).fill('0');
  await page.getByLabel('Simultaneous downloads', { exact: true }).fill('4');
  await page.getByLabel('Target share ratio', { exact: true }).fill('1.5');
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  await expect(page.getByText('Settings saved on your computer.', { exact: false })).toBeVisible();
  expect(saved[0]).toMatchObject({ downloadLimitKiB: 512, uploadLimitKiB: 0, maxDownloads: 4, seedingMode: 'ratio', seedRatio: 1.5 });
  for (const mode of ['unlimited', 'stop']) {
    await page.getByLabel('After downloading', { exact: true }).selectOption(mode);
    await page.getByRole('button', { name: 'Save limits', exact: true }).click();
    await expect(page.getByText('Settings saved on your computer.', { exact: false })).toBeVisible();
    expect(saved.at(-1).seedingMode).toBe(mode);
  }
});

test('an unavailable download engine leaves catalog and inbox usable', async ({ page }) => {
  const unavailable = 'The download service could not start.';
  await start(page, url => {
    if (url.pathname === '/api/status') return reply({ name: 'Test PC', online: true, torrentEngineReady: false, torrentEngineError: unavailable, torrentMoveEnabled: false });
    if (url.pathname === '/api/releases') return reply({ items: [{ releaseId: 'release-1', title: 'Film 1080p', indexer: 'Indexer', sizeBytes: 1024, seeds: 3 }] });
    if (url.pathname === '/api/inbox') return reply({ items: [firstMovie] });
  });
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Download', exact: true })).toBeDisabled();
  await expect(page.getByText(unavailable, { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Save to inbox', exact: true })).toBeEnabled();
  await page.getByRole('button', { name: 'Close dialog', exact: true }).click();
  const nav = page.getByRole('navigation', { name: 'Main navigation' });
  await nav.getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText(unavailable);
  await nav.getByRole('button', { name: 'Inbox', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'First movie', exact: true })).toBeVisible();
});

test('a failed pause leaves controls available and shows the torrent error', async ({ page }) => {
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({ items: [{ torrent_id: 'ab'.repeat(20), name: 'Problem download', state: 'Error', error: 'Disk is full.' }], total: 1 });
    if (url.pathname === '/api/downloads/pause') return reply({ error: 'Could not pause this download.' }, 502);
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByText('Disk is full.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Pause Problem download', exact: true }).click();
  await expect(page.getByText('Could not pause this download.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Pause Problem download', exact: true })).toBeEnabled();
});


test('download adds the selected catalog version and handles a duplicate', async ({ page }) => {
  let calls = 0;
  await start(page, (url, request) => {
    if (url.pathname === '/api/releases') return reply({ items: [{ releaseId: 'release-1', title: 'Film 1080p', indexer: 'Indexer', sizeBytes: 1024, seeds: 3 }] });
    if (url.pathname === '/api/downloads' && request.method() === 'POST') {
      calls += 1;
      expect(request.postDataJSON()).toEqual({ source: 'tmdb', kind: 'movie', id: '1', releaseId: 'release-1' });
      return reply({ torrentId: 'ab'.repeat(20), duplicate: true });
    }
  });
  await page.getByRole('heading', { name: 'First movie', exact: true }).click();
  await page.getByRole('radiogroup', { name: 'Release' }).getByRole('radio').click();
  await page.getByRole('button', { name: 'Download 1 KB', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Already in downloads.', exact: true })).toBeDisabled();
  expect(calls).toBe(1);
});

test('invalid limits and ratios cannot be saved', async ({ page }) => {
  let saves = 0;
  await start(page, (url, request) => {
    if (url.pathname === '/api/options' && request.method() === 'POST') { saves += 1; return reply(request.postDataJSON()); }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  const limit = page.getByLabel('Simultaneous downloads', { exact: true });
  await limit.fill('101');
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  expect(await limit.evaluate(el => el.validity.rangeOverflow)).toBe(true);
  await limit.fill('3');
  await page.getByLabel('Target share ratio', { exact: true }).fill('0');
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('The share ratio must be greater than zero');
  expect(saves).toBe(0);
});

test('phone settings show read-only folders and save only download preferences', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  let saved;
  await start(page, (url, request) => {
    if (url.pathname === '/api/status') return reply({ name: 'Test PC', online: true, torrentEngineReady: true, torrentMoveEnabled: false, canManageFolders: false });
    if (url.pathname === '/api/options' && request.method() === 'POST') {
      saved = request.postDataJSON();
      return reply({ ...saved, tvFolder: '', moviesFolder: 'C:\\Media', downloadFolder: 'C:\\Downloads\\CouchCue' });
    }
    if (url.pathname === '/api/downloads') return reply({ total: 1, items: [{ torrent_id: 'ab'.repeat(20), name: 'Test download', state: 'Paused' }] });
  });
  await page.locator('.mobile-nav').getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Folder locations/ }).click();
  for (const label of ['TV Show folder', 'Movies folder', 'Download folder']) {
    await expect(page.getByLabel(label, { exact: true })).toHaveAttribute('readonly', '');
  }
  await expect(page.getByRole('button', { name: 'Browse PC' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Save folders' })).toHaveCount(0);
  await page.getByRole('button', { name: '← All settings' }).click();
  await page.getByRole('button', { name: /Transfer limits & sharing/ }).click();
  await page.getByLabel('Simultaneous downloads', { exact: true }).fill('7');
  await page.getByRole('button', { name: 'Save limits', exact: true }).click();
  await expect(page.getByText('Settings saved on your computer.', { exact: false })).toBeVisible();
  expect(saved.maxDownloads).toBe(7);
  for (const key of ['tvFolder', 'moviesFolder', 'downloadFolder']) expect(saved).not.toHaveProperty(key);
  await page.locator('.mobile-nav').getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Test download', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Move download', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Resume Test download', exact: true })).toBeEnabled();
});

test('local library choices fill destinations and save only when requested', async ({ page }) => {
  let saves = 0;
  await start(page, (url, request) => {
    if (url.pathname === '/api/media-libraries') return reply({ servers: ['Jellyfin', 'Plex'], warnings: [], items: [
      { source: 'Jellyfin', name: 'Series', kind: 'tvFolder', path: 'D:\\Shows' },
      { source: 'Plex', name: 'Cinema', kind: 'moviesFolder', path: 'D:\\Movies' },
    ] });
    if (url.pathname === '/api/options' && request.method() === 'POST') { saves++; return reply(request.postDataJSON()); }
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Folder locations/ }).click();
  await page.getByRole('button', { name: 'Find Jellyfin / Plex folders' }).click();
  await page.getByRole('button', { name: 'Use for TV', exact: true }).click();
  await page.getByRole('button', { name: 'Use for Movies', exact: true }).click();
  await expect(page.getByLabel('TV Show folder', { exact: true })).toHaveValue('D:\\Shows');
  await expect(page.getByLabel('Movies folder', { exact: true })).toHaveValue('D:\\Movies');
  expect(saves).toBe(0);
  await page.getByRole('button', { name: 'Save folders', exact: true }).click();
  await expect(page.getByText('Folder locations saved on your computer.', { exact: true })).toBeVisible();
  expect(saves).toBe(1);
});
test('remove torrent and data requires confirmation and sends explicit deletion flag', async ({ page }) => {
  let calls = 0, removed = false;
  await start(page, (url, request) => {
    if (url.pathname === '/api/downloads') return reply({ items: removed ? [] : [{ torrent_id: 'ab'.repeat(20), name: 'Delete this movie', state: 'Seeding' }], total: removed ? 0 : 1 });
    if (url.pathname === '/api/downloads/remove') {
      calls++;
      expect(request.postDataJSON()).toEqual({ torrentId: 'ab'.repeat(20), deleteFiles: true });
      removed = true;
      return reply({ message: 'Deletion requested.' });
    }
  });
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await page.getByRole('button', { name: 'More actions for Delete this movie', exact: true }).click();
  const button = page.getByRole('button', { name: 'Delete files', exact: true });
  page.once('dialog', dialog => dialog.dismiss());
  await button.click();
  expect(calls).toBe(0);
  await expect(button).toBeEnabled();
  page.once('dialog', dialog => dialog.accept());
  await button.click();
  await expect(page.getByText('Deletion requested.', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Delete this movie' })).toHaveCount(0);
  expect(calls).toBe(1);
});

test('phone search bar uses a 16px font to prevent iOS zoom and blurs on submit', async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  const page = await context.newPage();
  try {
    await start(page);
    const input = page.getByLabel('Search movies and TV shows', { exact: true });
    await expect(input).toHaveAttribute('enterkeyhint', 'search');
    const portraitSize = await input.evaluate(el => parseFloat(getComputedStyle(el).fontSize));
    expect(portraitSize).toBeGreaterThanOrEqual(16);
    await input.fill('Dune');
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    await input.press('Enter');
    await expect(input).not.toBeFocused();
    await page.setViewportSize({ width: 844, height: 390 });
    const landscapeSize = await input.evaluate(el => parseFloat(getComputedStyle(el).fontSize));
    expect(landscapeSize).toBeGreaterThanOrEqual(16);
  } finally {
    await context.close();
  }
});

test('download cards put resolution beside the title and fall back cleanly when missing', async ({ page }) => {
  const posterDataUri = 'data:image/svg+xml;utf8,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="120" height="180"><rect width="120" height="180" fill="#203b2d"/></svg>');
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({
      items: [
        {
          torrent_id: '11'.repeat(20),
          name: 'Dune.Part.Two.2024.2160p.WEB-DL.H265',
          kind: 'movie',
          poster: posterDataUri,
          state: 'Downloading',
          progress: 61.8,
          total_done: 4_200_000_000,
          total_wanted: 6_800_000_000,
        },
        {
          torrent_id: '22'.repeat(20),
          name: 'Severance.S02.1080p.WEB-DL',
          kind: 'tv',
          poster: '',
          state: 'Seeding',
          progress: 100,
          total_done: 18_400_000_000,
          total_wanted: 18_400_000_000,
        },
      ],
      total: 2,
    });
  });

  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  const cards = page.locator('.torrent-card');
  await expect(cards).toHaveCount(2);

  // Card 1: poster image and 4K badge
  const movieCard = cards.nth(0);
  await expect(movieCard.locator('.torrent-poster-frame img')).toHaveAttribute('src', posterDataUri);
  await expect(movieCard.locator('.torrent-poster-fallback')).toHaveCount(0);
  await expect(movieCard.locator('.torrent-sleeve-strip')).toHaveCount(0);
  await expect(movieCard.locator('.torrent-quality')).toContainText('4K');

  // Card 2: missing poster renders fallback artwork and a 1080p badge
  const tvCard = cards.nth(1);
  await expect(tvCard.locator('.torrent-poster-frame img')).toHaveCount(0);
  await expect(tvCard.locator('.torrent-poster-fallback')).toBeVisible();
  await expect(tvCard.locator('.torrent-sleeve-strip')).toHaveCount(0);
  await expect(tvCard.locator('.torrent-quality')).toContainText('1080p');
});

test('compact download actions fit long releases without folder browsing', async ({ page }) => {
  const location = 'D:\\Media\\' + 'folder'.repeat(18);
  await start(page, url => {
    if (url.pathname === '/api/downloads') return reply({ items: [{
      torrent_id: 'cc'.repeat(20), name: 'Long'.repeat(35) + '.2025.1080p.WEB-DL',
      download_location: location, progress: 45, state: 'Downloading', ratio: 0,
      total_done: 4500000000, total_wanted: 10000000000,
    }], total: 1 });
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Downloads' }).click();
  const card = page.locator('.torrent-card');
  const more = card.getByRole('button', { name: /More actions/ });
  await more.press('Enter');
  for (const width of [370, 700, 1100]) {
    for (const colorScheme of ['light', 'dark']) {
      await page.emulateMedia({ colorScheme });
      await page.setViewportSize({ width, height: 850 });
      await expect(card.getByRole('button', { name: 'Delete files' })).toBeVisible();
      expect(await card.evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= innerWidth)).toBe(true);
    }
  }
  await page.keyboard.press('Escape');
  await expect(more).toBeFocused();
  const titleFont = await card.locator('.torrent-title h2').evaluate(el => getComputedStyle(el).fontFamily);
  const badgeFont = await card.locator('.torrent-quality').evaluate(el => getComputedStyle(el).fontFamily);
  expect(titleFont).toContain('DM Sans');
  expect(badgeFont).toContain('DM Sans');
  await expect(page.getByRole('button', { name: 'Open download folder' })).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Open', exact: true })).toHaveCount(0);
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: /Folder locations/ }).click();
  await expect(page.getByRole('button', { name: 'Browse PC' })).toHaveCount(0);
});

test('returning to the tab during a refresh keeps a single Downloads poll', async ({ page }) => {
  let polls = 0;
  await start(page, async url => {
    if (url.pathname === '/api/downloads') {
      polls++;
      await new Promise(resolve => setTimeout(resolve, 400));
      return reply({ items: [], total: 0 });
    }
  });
  await page.getByRole('navigation').getByRole('button', { name: 'Downloads' }).click();
  await expect(page.getByText('Your download queue is empty.')).toBeVisible();
  for (let i = 0; i < 5; i++) {
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await page.waitForTimeout(50);
  }
  await expect(page.getByText('Your download queue is empty.')).toBeVisible();
  await page.waitForTimeout(1000);
  polls = 0;
  await page.waitForTimeout(5000);
  // One loop polls about every 2.4 seconds.
  expect(polls).toBeGreaterThan(0);
  expect(polls).toBeLessThanOrEqual(3);
});
