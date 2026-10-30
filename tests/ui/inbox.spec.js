import { test, expect } from '@playwright/test';

const saved = { id: '1', kind: 'movie', title: 'Saved movie', year: 2025, genres: ['Drama'], receiptId: 'saved-1', receivedAt: '2026-10-24T12:00:00Z' };

async function openInbox(page, removeResponse = { removed: true }) {
  let entries = [saved];
  const removals = [];
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'test-code'));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const path = new URL(route.request().url()).pathname;
    let body;
    let status = 200;
    if (path === '/api/status') body = { name: 'PC', torrentEngineReady: true };
    else if (path === '/api/search') body = { items: [saved], hasMore: false };
    else if (path === '/api/inbox') body = { items: entries };
    else if (path === '/api/releases') body = { items: [], warnings: [] };
    else if (path === '/api/inbox/remove') {
      removals.push(route.request().postDataJSON());
      body = removeResponse;
      status = body.error ? 502 : 200;
      if (body.removed) entries = [];
      if (body.stale) entries = [{ ...saved, receiptId: 'saved-again' }];
    } else throw new Error(`Unexpected endpoint ${path}`);
    await route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  });
  await page.goto('/');
  await page.getByRole('navigation').getByRole('button', { name: 'Inbox', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Inbox: your saved list' })).toBeVisible();
  return removals;
}

test('inbox explains saving and its limit and removes an entry without opening details', async ({ page }) => {
  const removals = await openInbox(page);
  await expect(page.getByText('Save titles and seasons here for later. Saving does not start a download.')).toBeVisible();
  await expect(page.getByText('1 of up to 50 entries shown.', { exact: false })).toBeVisible();
  await expect(page.locator('.card small').first()).toHaveText(/^Saved /);
  await page.getByRole('button', { name: 'Remove Saved movie from saved list', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toHaveCount(0);
  await expect(page.getByRole('status').filter({ hasText: 'Saved movie removed from saved list.' })).toBeVisible();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(removals).toEqual([{ receiptId: 'saved-1' }]);
});

test('failed inbox removal keeps the entry and permits retry', async ({ page }) => {
  await openInbox(page, { error: 'Could not remove entry. Try again.' });
  await page.getByRole('button', { name: 'Remove Saved movie from saved list' }).click();
  await expect(page.getByRole('alert')).toHaveText('Could not remove entry. Try again.');
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Remove Saved movie from saved list' })).toBeEnabled();
});

test('concurrent save refreshes the entry and explains why removal did not happen', async ({ page }) => {
  await openInbox(page, { removed: false, stale: true });
  await page.getByRole('button', { name: 'Remove Saved movie from saved list' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'This entry was saved again on another device.' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toBeVisible();
  await expect(page.getByText('Saved movie removed from saved list.', { exact: false })).toHaveCount(0);
});

test('detail save guidance also explains the limit and that saving does not download', async ({ page }) => {
  await openInbox(page);
  await page.getByRole('heading', { name: 'Saved movie', exact: true }).click();
  await expect(page.getByRole('dialog').getByText('Saves this selection in your inbox for later. Saving does not start a download. The inbox shows the newest 50 unique titles and seasons.')).toBeVisible();
});
