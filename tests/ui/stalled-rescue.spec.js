import { test, expect } from '@playwright/test';

for (const width of [370, 700, 1100]) {
  for (const colorScheme of ['light', 'dark']) {
    test(`rescue at ${width}px in ${colorScheme}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      await page.addInitScript(() => {
        sessionStorage.setItem('couch-code', 'test-code');
        const fetch = window.fetch;
        window.fetch = (url, options) => {
          if (String(url).includes('rescue-releases') && !String(url).includes('refresh')) {
            window.firstSearch = options.signal;
          }
          return fetch(url, options);
        };
      });
      const torrentId = 'a'.repeat(40);
      const deleteFiles = colorScheme === 'dark';
      const requests = [];
      let release;
      const pending = new Promise(resolve => { release = resolve; });
      let replaced = false;
      await page.route('https://**/*', route => route.abort());
      await page.route('**/api/**', async route => {
        const url = new URL(route.request().url());
        const send = (json, status = 200) => route.fulfill({ json, status });
        if (url.pathname === '/api/status') return send({ name: 'Test PC', online: true, torrentEngineReady: true });
        if (url.pathname === '/api/downloads') {
          const items = [{ torrent_id: 'b'.repeat(40), name: 'Working', state: 'Downloading' }];
          if (!replaced) items.push({ torrent_id: torrentId, name: 'Long'.repeat(40), state: 'Downloading metadata',
            stalled: true, stalled_seconds: 300, can_rescue: true, num_peers: 0 });
          return send({ items, total: items.length });
        }
        if (url.pathname === '/api/downloads/rescue-releases') {
          expect(url.searchParams.get('torrentId')).toBe(torrentId);
          if (!url.searchParams.has('refresh')) {
            await pending;
            return send({ items: [{ title: 'Stale', releaseId: 'late' }] });
          }
          return send({ title: 'Series', seasonNumber: 2, items: [
            { title: 'Old', releaseId: 'old', quality: '720p', alreadyTried: true },
            { title: 'New'.repeat(60), releaseId: 'new', quality: '1080p', seeds: 100 },
          ] });
        }
        if (url.pathname === '/api/downloads/rescue') {
          requests.push(route.request().postDataJSON());
          if (requests.length === 1) return send({ error: 'Could not add release.' }, 400);
          replaced = true;
          return send({ message: 'Download replaced.' });
        }
        return send({ items: [] });
      });
      await page.goto('/');
      await page.getByRole('button', { name: 'Downloads', exact: true }).click();
      await expect(page.locator('.torrent-stalled')).toContainText('5 min');
      await page.getByLabel('Filter torrents').selectOption('stalled');
      await expect(page.getByText('Working')).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      const menu = page.getByRole('button', { name: /More actions/ });
      await menu.click();
      const menuChoice = page.locator('.torrent-menu').getByText('Try another release');
      await menuChoice.click();
      await expect(page.getByRole('dialog')).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(menuChoice).toBeFocused();
      await menu.click();
      const opener = page.getByRole('button', { name: 'Try another release' });
      const search = page.waitForRequest(/rescue-releases/);
      await opener.press('Enter');
      await search;
      const dialog = page.getByRole('dialog');
      await dialog.getByText('Refresh releases').click();
      await expect(dialog.getByRole('button', { name: /Already tried/ })).toBeDisabled();
      expect(await page.evaluate(() => window.firstSearch.aborted)).toBe(true);
      release();
      await dialog.getByRole('button', { name: '720p', exact: true }).click();
      await expect(dialog.getByText(/No alternative/)).toBeVisible();
      await dialog.getByRole('button', { name: '1080p', exact: true }).click();
      await dialog.getByRole('button', { name: /NewNew/ }).click();
      await expect(dialog.getByText('Stale')).toHaveCount(0);
      expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
      const swap = dialog.getByRole('button', { name: deleteFiles ? /Replace & delete/ : /Replace & keep/ });
      await swap.click();
      await expect(dialog.getByRole('alert')).toContainText('Could not add');
      await swap.click();
      await expect(dialog).toHaveCount(0);
      await expect(page.getByText('Download replaced.')).toBeVisible();
      await expect(opener).toHaveCount(0);
      expect(requests).toEqual(Array(2).fill({ torrentId, releaseId: 'new', deleteFiles }));
    });
  }
}
