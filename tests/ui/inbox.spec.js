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
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeVisible();
  return removals;
}

test('inbox shows saved summary and removes an entry without opening details', async ({ page }) => {
  const removals = await openInbox(page);
  await expect(page.locator('.inbox-summary')).toHaveText('1 saved');
  await expect(page.locator('.inbox-card-date')).toHaveText(/^Saved /);
  await page.getByRole('button', { name: 'Remove Saved movie from Inbox', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toHaveCount(0);
  await expect(page.getByRole('status').filter({ hasText: 'Saved movie removed from Inbox.' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Inbox is empty.' })).toBeVisible();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(removals).toEqual([{ receiptId: 'saved-1' }]);
});

test('failed inbox removal keeps the entry and permits retry', async ({ page }) => {
  await openInbox(page, { error: 'Could not remove entry. Try again.' });
  await page.getByRole('button', { name: 'Remove Saved movie from Inbox' }).click();
  await expect(page.getByRole('alert')).toHaveText('Could not remove entry. Try again.');
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Remove Saved movie from Inbox' })).toBeEnabled();
});

test('concurrent save refreshes the entry and explains why removal did not happen', async ({ page }) => {
  await openInbox(page, { removed: false, stale: true });
  await page.getByRole('button', { name: 'Remove Saved movie from Inbox' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'This entry was saved again on another device.' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Saved movie', exact: true })).toBeVisible();
  await expect(page.getByText('Saved movie removed from Inbox.', { exact: false })).toHaveCount(0);
});

test('detail save guidance explains the limit and that saving does not download', async ({ page }) => {
  await openInbox(page);
  await page.getByRole('heading', { name: 'Saved movie', exact: true }).click();
  await expect(page.getByRole('dialog').getByText('Saves to Inbox for later without downloading. Keeps the newest 50.')).toBeVisible();
});
