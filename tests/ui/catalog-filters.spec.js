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
  await page.getByRole('button', { name: 'Filters', exact: true }).click();
  await page.getByLabel('Genre').selectOption('Drama');
  await expect(page.getByText('No matches on the pages loaded so far.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Explore more' }).click();
  await expect(page.getByRole('heading', { name: 'Filtered result' })).toBeVisible();
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(page.getByRole('heading', { name: 'Original' })).toBeVisible();
  expect(new URLSearchParams(requests.at(-1)).get('page')).toBe('1');
  expect(new URLSearchParams(requests.at(-1)).get('genre')).toBe('');
});
