import { test, expect } from '@playwright/test';

test('filters reset pages and allow exploring an empty filtered page', async ({ page }) => {
  const requests = [];
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const url = new URL(route.request().url());
    let body = {};
    if (url.pathname === '/api/status') body = { name: 'Test PC', online: true };
    if (url.pathname === '/api/search') {
      requests.push(url.searchParams.toString());
      const genre = url.searchParams.get('genre');
      const pageNumber = url.searchParams.get('page');
      body = { items: genre && pageNumber === '1' ? [] : [{ id: pageNumber, source: 'tmdb', kind: 'movie', title: genre ? 'Filtered result' : 'Original', genres: ['Drama'] }], hasMore: pageNumber === '1', pageComplete: true, warnings: [] };
    }
    await route.fulfill({ json: body });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Original' })).toBeVisible();
  await page.getByRole('button', { name: 'Genre', exact: true }).click();
  await page.getByRole('button', { name: 'Drama', exact: true }).click();
  await expect(page.getByText('No matches on the pages loaded so far.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Explore more' }).click();
  await expect(page.getByRole('heading', { name: 'Filtered result' })).toBeVisible();
  await page.getByRole('button', { name: 'Clear all' }).click();
  await expect(page.getByRole('heading', { name: 'Original' })).toBeVisible();
  expect(new URLSearchParams(requests.at(-1)).get('page')).toBe('1');
  expect(new URLSearchParams(requests.at(-1)).get('genre')).toBe('');
});

async function openCatalog(page, path = '/') {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', route => route.fulfill({ json: route.request().url().includes('/api/status')
    ? { name: 'Test PC', online: true }
    : { items: [{ id: '1', source: 'tmdb', kind: 'movie', title: 'Original', genres: ['Drama'] }], hasMore: true, pageComplete: true, warnings: [], matches: {} } }));
  await page.goto(path);
  await expect(page.getByRole('heading', { name: 'Original' })).toBeVisible();
}
const button = (page, name) => page.getByRole('button', { name, exact: true });

test('year offers decades and a custom range', async ({ page }) => {
  await openCatalog(page);
  await button(page, 'Year').click();
  await button(page, '1990s').click();
  await expect(page).toHaveURL('/?yearFrom=1990&yearTo=1999');
  await expect(button(page, 'Year: 1990s')).toBeFocused();
  await button(page, 'Year: 1990s').click();
  await expect(button(page, '1990s')).toHaveAttribute('aria-pressed', 'true');
  await page.getByText('Custom range').click();
  await page.getByLabel('To year').selectOption('1994');
  await expect(page).toHaveURL('/?yearFrom=1990&yearTo=1994');
  await expect(page.getByLabel('From year')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByLabel('From year')).toHaveCount(0);
  await expect(button(page, 'Year: 1990–1994')).toBeFocused();
});

test('filter panels work by keyboard and close when focus or a click leaves', async ({ page }) => {
  await openCatalog(page);
  await button(page, 'Rating').focus();
  await page.keyboard.press('Enter');
  await expect(button(page, 'Any rating')).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Shift+Tab');
  await expect(button(page, 'Any rating')).toHaveCount(0);
  await button(page, 'Genre').click();
  await button(page, 'Rating').click();
  await expect(button(page, 'All genres')).toHaveCount(0);
  await page.getByRole('heading', { name: 'Original' }).click({ position: { x: 1, y: 1 } });
  await expect(button(page, 'Any rating')).toHaveCount(0);
});

const link = '/?genre=Science+Fiction&yearFrom=2003&yearTo=2012&minRating=7';
for (const width of [360, 370, 700, 720, 1100]) {
  for (const colorScheme of ['light', 'dark']) {
    test(`filters fit at ${width}px in ${colorScheme}`, async ({ page }, testInfo) => {
      await page.emulateMedia({ colorScheme });
      await page.setViewportSize({ width, height: 740 });
      await openCatalog(page, link);
      for (const [name, choice] of [['Genre: Science Fiction', 'Western'], ['Year: 2003–2012', 'Before 1980'], ['Rating: ★ 7+', '9+']]) {
        await button(page, name).click();
        const option = button(page, choice);
        await expect(option).toBeInViewport({ ratio: 1 });
        await option.click({ trial: true });
        const box = await page.locator('.filter-panel').boundingBox();
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual(width);
        if (width <= 700) await expect(button(page, 'Show titles')).toBeInViewport({ ratio: 1 });
        await testInfo.attach(name, { body: await page.screenshot({ path: testInfo.outputPath(`${name.split(':')[0]}.png`) }), contentType: 'image/png' });
        await page.keyboard.press('Escape');
      }
      expect(await page.locator('.catalog-toolbar').evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= window.innerWidth)).toBe(true);
    });
  }
}
