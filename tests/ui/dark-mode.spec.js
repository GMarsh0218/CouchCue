import { test, expect } from '@playwright/test';

const movie = {
  id: '1', kind: 'movie', source: 'tmdb', title: 'Forest Night',
  rating: 8.4, year: 2025, genres: ['Drama'], summary: 'A test movie for dark mode.', poster: null,
};

async function openApp(page) {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const url = new URL(route.request().url());
    let body = {};
    if (url.pathname === '/api/status') body = { name: 'Test PC', online: true, torrentEngineReady: true, torrentMoveEnabled: true, canManageFolders: true };
    else if (url.pathname === '/api/search') body = { items: [movie], hasMore: false, pageComplete: true, warnings: [] };
    else if (url.pathname === '/api/details') body = movie;
    else if (url.pathname === '/api/releases') body = { items: [], warnings: [] };
    else if (url.pathname === '/api/downloads') body = {
      items: [{ torrent_id: 'ab'.repeat(20), name: 'Active film', state: 'Downloading', progress: 42.5, total_done: 425, total_wanted: 1000 }],
      total: 1,
    };
    else if (url.pathname === '/api/integrations') body = { prowlarrConfigured: false, tmdbConfigured: true, environmentControlled: [] };
    else if (url.pathname === '/api/options') body = { tvFolder: '', moviesFolder: 'C:\\Movies', downloadFolder: 'C:\\Downloads', downloadLimitKiB: 0, uploadLimitKiB: 0, maxDownloads: 3, seedingMode: 'ratio', seedRatio: 1 };
    await route.fulfill({ json: body });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Forest Night', exact: true })).toBeVisible();
}

test('follows system dark mode with the Rust desktop palette across views', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await openApp(page);

  const toggle = page.getByRole('button', { name: 'Dark mode', exact: true });
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content', '#181d1a');

  const discoverColors = await page.evaluate(() => ({
    bg: getComputedStyle(document.body).backgroundColor,
    text: getComputedStyle(document.body).color,
    searchBg: getComputedStyle(document.querySelector('.search')).backgroundColor,
    primaryBg: getComputedStyle(document.querySelector('.search-submit')).backgroundColor,
    primaryColor: getComputedStyle(document.querySelector('.search-submit')).color,
    connectionBg: getComputedStyle(document.querySelector('.connection')).backgroundColor,
    colorScheme: getComputedStyle(document.documentElement).colorScheme,
  }));
  expect(discoverColors).toEqual({
    bg: 'rgb(24, 29, 26)',         // #181d1a
    text: 'rgb(232, 239, 230)',    // #e8efe6
    searchBg: 'rgb(31, 38, 33)',   // #1f2621
    primaryBg: 'rgb(60, 104, 78)', // #3c684e
    primaryColor: 'rgb(246, 248, 244)', // #f6f8f4
    connectionBg: 'rgb(35, 42, 37)',    // #232a25
    colorScheme: 'dark',
  });

  // Downloads view matches Rust desktop card & badge tokens
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Downloads', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Active film', exact: true })).toBeVisible();
  const downloadsColors = await page.evaluate(() => ({
    summaryBg: getComputedStyle(document.querySelector('.torrent-summary')).backgroundColor,
    cardBg: getComputedStyle(document.querySelector('.torrent-card')).backgroundColor,
    badgeBg: getComputedStyle(document.querySelector('.torrent-state')).backgroundColor,
    badgeColor: getComputedStyle(document.querySelector('.torrent-state')).color,
  }));
  expect(downloadsColors).toEqual({
    summaryBg: 'rgb(35, 42, 37)',   // #232a25
    cardBg: 'rgb(31, 38, 33)',      // #1f2621
    badgeBg: 'rgb(41, 55, 44)',     // #29372c
    badgeColor: 'rgb(216, 232, 214)', // #d8e8d6
  });

  // Settings view matches Rust desktop overview strip & segmented theme control tokens
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('button', { name: 'Settings', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible();
  const settingsColors = await page.evaluate(() => ({
    overviewBg: getComputedStyle(document.querySelector('.settings-overview')).backgroundColor,
    activeThemeBg: getComputedStyle(document.querySelector('.settings-segmented button[aria-pressed="true"]')).backgroundColor,
    activeThemeColor: getComputedStyle(document.querySelector('.settings-segmented button[aria-pressed="true"]')).color,
  }));
  expect(settingsColors).toEqual({
    overviewBg: 'rgb(35, 42, 37)',          // #232a25
    activeThemeBg: 'rgb(60, 104, 78)',      // #3c684e
    activeThemeColor: 'rgb(246, 248, 244)', // #f6f8f4
  });

  // 3-way theme button in Settings switches Light, Dark, and back to System
  const themeGroup = page.getByRole('group', { name: 'Theme' });
  await themeGroup.getByRole('button', { name: 'Light', exact: true }).click();
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(246, 245, 239)');
  await themeGroup.getByRole('button', { name: 'System', exact: true }).click();
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(24, 29, 26)');
});

test('manual toggle switches themes, overrides system preference, and persists across reload', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' });
  await openApp(page);

  const toggle = page.getByRole('button', { name: 'Dark mode', exact: true });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(246, 245, 239)');

  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(24, 29, 26)');
  await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content', '#181d1a');

  await page.reload();
  await expect(page.getByRole('heading', { name: 'Forest Night', exact: true })).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(24, 29, 26)');

  // Explicit light override still holds when system switches to dark
  await toggle.click();
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(246, 245, 239)');
  await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content', '#f6f5ef');
});

test('header dark mode toggle fits narrow mobile screens without overflow', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 780 });
  await page.emulateMedia({ colorScheme: 'dark' });
  await openApp(page);

  const toggle = page.getByRole('button', { name: 'Dark mode', exact: true });
  await expect(toggle).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360);
});
