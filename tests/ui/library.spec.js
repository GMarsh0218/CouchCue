import { test, expect } from '@playwright/test';

const movie = { id: '31', source: 'tmdb', kind: 'movie', title: 'A very long movie title with no poster artwork', year: 2024 };
const show = { id: '12', source: 'tvmaze', kind: 'tv', title: 'Forest Stories', year: 2022, receiptId: 'saved', receivedAt: '2026-01-01' };

for (const width of [370, 700, 1200]) {
  for (const theme of ['light', 'dark', 'system']) {
    test(`library badges at ${width}px in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width, height: 850 });
      await page.emulateMedia({ colorScheme: theme === 'system' ? 'dark' : 'light' });
      await page.addInitScript(mode => {
        sessionStorage.setItem('couch-code', 'test-code');
        if (mode !== 'system') localStorage.setItem('couch-theme', mode);
      }, theme);
      let cold = true;
      let enriched = false;
      await page.route('https://**/*', route => route.abort());
      await page.route('**/api/**', async route => {
        const path = new URL(route.request().url()).pathname;
        let json;
        if (path === '/api/status') json = { name: 'PC', libraryIndexAvailable: true };
        else if (path === '/api/search') json = { items: [movie], hasMore: false };
        else if (path === '/api/inbox') json = { items: [show] };
        else if (path === '/api/details') json = { ...movie, imdbId: 'tt1234567' };
        else if (path === '/api/seasons') json = { items: [{ number: 1, id: 's1' }, { number: 3, id: 's3' }] };
        else if (path === '/api/releases') json = { items: [], warnings: [] };
        else if (path === '/api/library/match') {
          const { items } = route.request().postDataJSON();
          const matches = {};
          for (const item of items) {
            if (item.imdbId === 'tt1234567') enriched = true;
            if (!cold) matches[item.key] = { inLibrary: true, kind: item.kind, seasons: item.kind === 'tv' ? [1, 2] : [] };
          }
          json = { ready: !cold, scanning: cold, matches };
          cold = false;
        } else throw new Error(`Unexpected endpoint ${path}`);
        await route.fulfill({ json });
      });
      await page.goto('/');
      const fits = async () => expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      const badge = page.locator('.card .library-badge');
      await expect(badge).toHaveText('In library');
      await expect(badge).toHaveCSS('background-color', theme === 'light' ? 'rgb(238, 239, 230)' : 'rgb(35, 42, 37)');
      await fits();
      await page.locator('.card').press('Enter');
      const dialog = page.getByRole('dialog');
      await expect.poll(() => enriched).toBe(true);
      await expect(dialog.locator('.library-badge')).toHaveText('In library');
      await fits();
      await page.keyboard.press('Escape');
      await page.locator('button:visible').filter({ hasText: /^Inbox$/ }).first().click();
      await expect(page.locator('.card')).toContainText(show.title);
      await expect(badge).toHaveText('In library');
      await fits();
      await badge.click();
      await expect(dialog.locator('.library-badge')).toHaveText('In library · Seasons 1, 2');
      await dialog.getByLabel('Choose a season').selectOption('s1');
      await expect(dialog.getByText('Season 1 is in your library.')).toBeVisible();
      await dialog.getByLabel('Choose a season').selectOption('s3');
      await expect(dialog.getByText('Season 1 is in your library.')).toHaveCount(0);
      await fits();
    });
  }
}
