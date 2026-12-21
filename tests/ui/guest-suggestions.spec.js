import { test, expect } from '@playwright/test';

const movie = { source: 'tmdb', kind: 'movie', id: '1', title: 'Moonrise', year: 2025 };
const show = { source: 'tvmaze', kind: 'tv', id: '2', title: 'River' };
const date = '2026-01-01T12:00:00Z';
const lanBaseUrl = 'http://192.168.1.10:8080';
const sampleQrBits = '10'.repeat(220) + '1';
const button = (page, name) => page.getByRole('button', { name, exact: true });

async function setup(page, { revoked, failApproval, long, phone, pairingCode, offline, duplicate, tv, conflict, expiredRelease, approvalFalse, coordinated, gate, warnings } = {}) {
  const calls = [];
  const items = duplicate ? [{ ...movie, receiptId: 'saved', receivedAt: date }] : [];
  const invites = [];
  const suggestions = ['Alex', 'Jo', 'Lee'].map((name, index) => ({
    ...movie, suggestionId: String(index), suggestedAt: date,
    title: long ? 'Moonrise'.repeat(20) : movie.title, suggestedBy: long ? 'W'.repeat(40) : name
  }));
  if (tv) Object.assign(suggestions[0], show, { season: { id: '20', number: 1 } });
  await page.addInitScript(useCode => {
    if (useCode) sessionStorage.setItem('couch-code', 'code-123');
    else localStorage.setItem('couch-device-token', 'owner-test');
  }, Boolean(pairingCode));
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', async route => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice(5);
    const headers = req.headers();
    const body = req.postDataJSON();
    calls.push({ path, headers, body });
    const reply = (json, status = 200) => route.fulfill({ json, status });
    if (path === 'status') {
      if (revoked) return reply({ code: 'guest_revoked' }, 401);
      return reply(headers['x-guest-token'] ? { name: 'PC', role: 'guest', libraryIndexAvailable: true } : {
        name: 'PC', role: 'owner', guestInvitesAvailable: true, pendingSuggestionsCount: suggestions.length,
        libraryIndexAvailable: Boolean(duplicate), canManageFolders: !phone, torrentEngineReady: true
      });
    }
    if (path === 'search') return reply({ items: [url.searchParams.get('kind') === 'tv' ? show : movie], pageComplete: true, warnings });
    if (path === 'details') return reply(movie);
    if (path === 'library/match') return reply({ matches: { 'tmdb-movie-1-': { inLibrary: true } } });
    if (path === 'seasons') return reply({ items: [{ id: '20', number: 1 }, { id: '21', number: 2 }] });
    if (path === 'suggestions') return reply({ suggestionId: 'new', alreadyPending: body.seasonId === '21' });
    if (path === 'inbox') return reply({ items, suggestions });
    if (path === 'releases') return reply({ items: [{ releaseId: 'release', quality: '1080p', title: 'Moonrise.1080p' }] });
    if (path === 'downloads' || path.startsWith('suggestions/')) {
      await gate;
      if (expiredRelease && path === 'downloads') {
        return reply({ code: 'expired_release', error: 'This release expired. Find releases again.' }, 409);
      }
      if (approvalFalse && path === 'downloads') {
        return reply({ duplicate: false, suggestionApproved: false });
      }
      if (conflict || (coordinated && path === 'downloads')) {
        suggestions.splice(suggestions.findIndex(item => item.suggestionId === body.suggestionId), 1);
        if (conflict) return reply({ code: 'suggestion_already_decided' }, conflict);
        return reply({ suggestionApproved: true });
      }
    }
    if (path === 'downloads') return reply({ duplicate: false });
    if (path === 'suggestions/approve' || path === 'suggestions/deny') {
      if (failApproval) {
        failApproval = false;
        return reply({ error: 'Try again.' }, 503);
      }
      suggestions.splice(suggestions.findIndex(item => item.suggestionId === body.suggestionId), 1);
      if (body.saveToInbox) items.push({ ...movie, receiptId: 'saved', receivedAt: date });
      return reply({ suggestionId: body.suggestionId, approved: true });
    }
    if (path === 'invites' && body) {
      const invite = { inviteId: String(invites.length), label: body.label || 'Guest', createdAt: date, lastSeenAt: null };
      invites.push(invite);
      const token = long ? 'a'.repeat(128) : 'tok123';
      const suffix = body.label ? `&name=${encodeURIComponent(body.label)}` : '';
      return reply({
        ...invite, lanBaseUrl, token,
        shareUrl: `${lanBaseUrl}/#suggest=${token}${suffix}`,
        qrBits: sampleQrBits, qrError: null
      });
    }
    if (path === 'invites') return reply({ items: invites, lanBaseUrl: offline ? null : lanBaseUrl });
    if (path === 'invites/revoke') {
      invites.splice(invites.findIndex(item => item.inviteId === body.inviteId), 1);
      return reply({ revoked: true });
    }
    return reply({});
  });
  return calls;
}

test('guest confirms an editable prefill and suggests a movie and TV seasons', async ({ page }) => {
  const calls = await setup(page);
  await page.goto('/#suggest=tok123&name=Alex');
  const input = page.getByLabel('Your name');
  await expect(input).toHaveValue('Alex');
  expect(new URL(page.url()).hash).toBe('');
  await input.fill(' Sam ');
  await button(page, 'Start suggesting').click();
  await expect(button(page, 'Suggesting as Sam')).toBeVisible();
  await expect(page.getByRole('button', { name: /Inbox|Downloads|Settings/ })).toHaveCount(0);
  await expect(page.locator('.mobile-nav')).toHaveCount(0);
  await expect(page.getByText('In library')).toBeVisible();
  await page.getByRole('heading', { name: 'Moonrise' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByText('In library')).toBeVisible();
  await expect(dialog.getByText(/Save to inbox|Find releases/)).toHaveCount(0);
  await button(page, 'Suggest movie').click();
  await expect(button(page, 'Suggested for approval.')).toBeVisible();
  await page.keyboard.press('Escape');
  await button(page, 'TV shows').click();
  await page.getByRole('heading', { name: 'River' }).click();
  await expect(button(page, 'Suggest TV show')).toBeEnabled();
  await page.locator('#season-select').selectOption('20');
  await button(page, 'Suggest Season 1').click();
  await expect(button(page, 'Suggested for approval.')).toBeVisible();
  await page.locator('#season-select').selectOption('21');
  await button(page, 'Suggest Season 2').click();
  await expect(button(page, 'Already waiting in the inbox.')).toBeVisible();
  const sent = calls.filter(call => call.path === 'suggestions').map(call => call.body);
  expect(sent).toEqual([{}, { seasonId: '20' }, { seasonId: '21' }].map((season, index) => ({
    source: index ? 'tvmaze' : 'tmdb', id: index ? '2' : '1', kind: index ? 'tv' : 'movie',
    suggestedBy: 'Sam', requestId: expect.any(String), ...season
  })));
  expect(new Set(sent.map(item => item.requestId)).size).toBe(3);
  for (const { headers, path } of calls) {
    expect(headers['x-guest-token']).toBe('tok123');
    expect(headers['x-device-token']).toBeUndefined();
    expect(headers['x-pairing-code']).toBeUndefined();
    expect(['releases', 'downloads', 'selections']).not.toContain(path);
  }
});

test('guest name is required, persists and can be edited or cleared', async ({ page }) => {
  await setup(page);
  await page.goto('/#suggest=tok123');
  await page.getByLabel('Your name').fill('  ');
  await expect(button(page, 'Start suggesting')).toBeDisabled();
  await page.getByLabel('Your name').fill('Jo');
  await page.keyboard.press('Enter');
  await button(page, 'Suggesting as Jo').click();
  await page.getByLabel('Your name').fill('Pat');
  await button(page, 'Save name').click();
  await expect(button(page, 'Suggesting as Pat')).toBeFocused();
  await page.reload();
  await button(page, 'Suggesting as Pat').click();
  await button(page, 'Leave guest mode').click();
  await expect(button(page, 'Settings')).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('couch-guest-token'))).toBeNull();
});

test('revoked links clear guest credentials and preserve pairing', async ({ page }) => {
  await setup(page, { revoked: true });
  await page.goto('/#suggest=tok123&name=Alex');
  await expect(page.getByRole('alert')).toHaveText('This suggestion link is no longer active. Ask the host for a new link.');
  expect(await page.evaluate(() => localStorage.getItem('couch-device-token'))).toBe('owner-test');
  expect(await page.evaluate(() => Object.keys(sessionStorage).filter(key => key.startsWith('couch-guest')))).toEqual([]);
});

async function download(page) {
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await expect(page.getByRole('heading', { name: /^Suggestions 3$/ })).toBeVisible();
  await expect(page.getByText('Inbox is empty.')).toHaveCount(0);
  await button(page, 'Approve Moonrise suggested by Alex').click();
  await expect(page.getByRole('dialog').getByText('Suggested by Alex')).toBeVisible();
  await page.getByRole('radio').click();
  await button(page, 'Download 1080p').click();
}

test('owner approves by downloading or saving and denies a suggestion', async ({ page }) => {
  const calls = await setup(page);
  await download(page);
  await expect(page.getByRole('dialog').getByText('Approved and added to downloads.')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(button(page, 'Inbox 2')).toBeVisible();
  await button(page, 'Approve Moonrise suggested by Jo').click();
  await button(page, 'Approve and save for later').click();
  await expect(button(page, 'Remove Moonrise from Inbox')).toBeVisible();
  await expect(button(page, 'Inbox 1')).toBeVisible();
  await button(page, 'Deny Moonrise suggested by Lee').click();
  await expect(button(page, 'Inbox')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeFocused();
  await expect(page.getByText(/suggestion from Lee denied/)).toBeVisible();
  await expect(button(page, 'Share link')).toBeVisible();
  expect(calls.filter(call => call.path.startsWith('suggestions/')).map(({ path, body }) => [path, body])).toEqual([
    ['suggestions/approve', { suggestionId: '0', saveToInbox: false }],
    ['suggestions/approve', { suggestionId: '1', saveToInbox: true }],
    ['suggestions/deny', { suggestionId: '2' }]
  ]);
});

test('approval retries independently after download succeeds', async ({ page }) => {
  const calls = await setup(page, { failApproval: true });
  await download(page);
  await expect(button(page, 'Added to downloads.')).toBeVisible();
  await button(page, 'Retry approval').click();
  await expect(page.getByRole('dialog').getByText('Approved and added to downloads.')).toBeVisible();
  expect(calls.filter(call => call.path === 'downloads')).toHaveLength(1);
});

test('create in Inbox opens share dialog, shows QR code, copies link, hides after closing, and revokes in Connections', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const calls = await setup(page);
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Share link').click();
  const shareDialog = page.getByRole('dialog', { name: 'Share a suggestion link' });
  await expect(shareDialog).toBeVisible();
  await shareDialog.getByLabel('Guest name (optional)').fill('Alex Jo');
  await shareDialog.getByRole('button', { name: 'Create link', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Suggestion link QR code' });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('img', { name: 'QR code for suggestion link for Alex Jo' })).toBeVisible();
  const url = dialog.getByRole('textbox', { name: 'Suggestion link' });
  const expected = lanBaseUrl + '/#suggest=tok123&name=Alex%20Jo';
  await expect(url).toHaveValue(expected);
  await dialog.getByRole('button', { name: 'Copy', exact: true }).click();
  await expect(dialog.getByText('Link copied.')).toBeVisible();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(expected);
  await dialog.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(button(page, 'Share link')).toBeFocused();
  await expect(page.getByRole('textbox', { name: 'Suggestion link' })).toHaveCount(0);
  await button(page, 'Share link').click();
  await shareDialog.getByRole('button', { name: 'Create link', exact: true }).click();
  await expect(dialog.getByRole('img', { name: 'QR code for suggestion link' })).toBeVisible();
  await expect(url).toHaveValue(lanBaseUrl + '/#suggest=tok123');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await button(page, 'Share link').click();
  await shareDialog.getByRole('button', { name: 'Manage active links (2)', exact: true }).click();
  await expect(page.getByText('Last used Never').first()).toBeVisible();
  await expect(page.getByLabel('Guest name (optional)')).toHaveCount(0);
  page.once('dialog', async confirm => {
    expect(confirm.message()).toContain('Alex Jo? Anyone using that link will lose access immediately.');
    await confirm.accept();
  });
  await button(page, 'Revoke suggestion link for Alex Jo').click();
  await expect(button(page, 'Revoke suggestion link for Guest')).toBeVisible();
  expect(calls.find(call => call.path === 'invites/revoke').body).toEqual({ inviteId: '0' });
  await button(page, 'Create link in Inbox').click();
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeVisible();
});

for (const pairingCode of [false, true]) {
  test(`connected phone (${pairingCode ? 'connection code' : 'paired device'}) creates QR link in Inbox, copies without clipboard API, and revokes in Settings`, async ({ page }) => {
    await page.setViewportSize({ width: 370, height: 850 });
    await page.addInitScript(rejectInputCopy => {
      Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true });
      let copied = '';
      window.__copiedText = () => copied;
      const origExec = document.execCommand?.bind(document);
      document.execCommand = cmd => {
        if (cmd === 'copy') {
          const active = document.activeElement;
          if (!rejectInputCopy && active?.tagName === 'INPUT' && active.selectionEnd > active.selectionStart) {
            copied = active.value.slice(active.selectionStart, active.selectionEnd);
            return true;
          }
          const text = window.getSelection()?.toString() || '';
          if (text) {
            copied = text;
            return true;
          }
          return false;
        }
        return origExec ? origExec(cmd) : false;
      };
    }, pairingCode);
    const calls = await setup(page, { phone: true, pairingCode });
    await page.goto('/');
    await page.locator('.mobile-nav').getByRole('button', { name: /Inbox/ }).click();
    await button(page, 'Share link').click();
    const shareDialog = page.getByRole('dialog', { name: 'Share a suggestion link' });
    await shareDialog.getByLabel('Guest name (optional)').fill('Sam');
    await shareDialog.getByRole('button', { name: 'Create link', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Suggestion link QR code' });
    await expect(dialog.getByRole('img', { name: 'QR code for suggestion link for Sam' })).toBeVisible();
    const expected = lanBaseUrl + '/#suggest=tok123&name=Sam';
    const url = dialog.getByRole('textbox', { name: 'Suggestion link' });
    await expect(url).toHaveValue(expected);
    await dialog.getByRole('button', { name: 'Copy', exact: true }).click();
    await expect(dialog.getByText('Link copied.')).toBeVisible();
    expect(await page.evaluate(() => window.__copiedText())).toBe(expected);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(370);
    await dialog.getByRole('button', { name: 'Done', exact: true }).click();
    const invitePost = calls.find(call => call.path === 'invites' && call.body);
    expect(invitePost.headers[pairingCode ? 'x-pairing-code' : 'x-device-token']).toBe(pairingCode ? 'code-123' : 'owner-test');
    await button(page, 'Share link').click();
    await shareDialog.getByRole('button', { name: 'Manage active links (1)', exact: true }).click();
    page.once('dialog', async confirm => { await confirm.accept(); });
    await button(page, 'Revoke suggestion link for Sam').click();
    await expect(page.getByText('No active suggestion links.')).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(370);
  });
}

test('LAN address required for links in Inbox', async ({ page }) => {
  const calls = await setup(page, { offline: true });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Share link').click();
  const shareDialog = page.getByRole('dialog', { name: 'Share a suggestion link' });
  await expect(shareDialog.getByText(/Wi-Fi or Ethernet/)).toBeVisible();
  await expect(shareDialog.getByLabel('Guest name (optional)')).toBeDisabled();
  await expect(shareDialog.getByRole('button', { name: 'Create link', exact: true })).toBeDisabled();
  await shareDialog.locator('.guest-form').dispatchEvent('submit');
  expect(calls.filter(call => call.path === 'invites' && call.body)).toHaveLength(0);
});

for (const width of [370, 700, 1280]) {
  for (const theme of ['light', 'dark', 'system']) {
    test(`long guest names, titles, links and QR dialog fit at ${width}px in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width, height: 850 });
      await page.emulateMedia({ colorScheme: 'dark' });
      if (theme !== 'system') await page.addInitScript(value => localStorage.setItem('couch-theme', value), theme);
      await setup(page, { long: true });
      const fits = async () => expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
      await page.goto('/#suggest=tok123&name=' + 'W'.repeat(40));
      await button(page, 'Start suggesting').click();
      await expect(page.getByRole('heading', { name: 'Moonrise' })).toBeVisible();
      await fits();
      await page.locator('.guest-badge').click();
      await button(page, 'Leave guest mode').click();
      await button(page, 'Inbox 3').click();
      await expect(page.getByRole('heading', { name: /^Suggestions 3$/ })).toBeVisible();
      await fits();
      await button(page, 'Share link').click();
      const shareDialog = page.getByRole('dialog', { name: 'Share a suggestion link' });
      await shareDialog.getByLabel('Guest name (optional)').fill('W'.repeat(40));
      await shareDialog.getByRole('button', { name: 'Create link', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Suggestion link QR code' });
      await expect(dialog.getByRole('img', { name: /QR code/ })).toBeVisible();
      await expect(dialog.getByRole('button', { name: 'Copy', exact: true })).toBeVisible();
      expect(await page.evaluate(() => document.querySelector('.dialog').scrollWidth <= document.querySelector('.dialog').clientWidth)).toBe(true);
      await fits();
      await dialog.getByRole('button', { name: 'Done', exact: true }).click();
      await button(page, 'Share link').click();
      await shareDialog.getByRole('button', { name: 'Manage active links (1)', exact: true }).click();
      await expect(button(page, 'Revoke suggestion link for ' + 'W'.repeat(40))).toBeVisible();
      await fits();
    });
  }
}

test('a same-tab invite replaces owner UI and guest warnings omit Settings', async ({ page }) => {
  const calls = await setup(page, { warnings: ['Partial catalog'] });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Approve Moonrise suggested by Alex').click();
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.evaluate(() => {
    sessionStorage.setItem('couch-guest-name', 'Old');
    location.hash = 'suggest=tok&name=Sam';
  });
  await expect(page.getByLabel('Your name')).toHaveValue('Sam');
  expect(new URL(page.url()).hash).toBe('');
  expect(await page.evaluate(() => localStorage.getItem('couch-device-token'))).toBe('owner-test');
  await button(page, 'Start suggesting').click();
  await expect(page.getByText(/Partial catalog/)).toBeVisible();
  await expect(page.getByRole('button', { name: /Inbox|Downloads|Settings/i })).toHaveCount(0);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(calls.filter(call => call.path === 'search').at(-1).headers['x-guest-token']).toBe('tok');
});

test('shared titles use one library key for saved and pending cards', async ({ page }) => {
  const calls = await setup(page, { duplicate: true });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await expect(page.getByText('In library')).toHaveCount(4);
  expect(calls.filter(call => call.path === 'library/match').at(-1).body.items.map(item => item.key))
    .toEqual(['tmdb-movie-1-']);
});

for (const conflict of [409, 0]) {
  test(conflict ? 'download conflict dismisses stale review' : 'download approves in one request', async ({ page }) => {
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    const calls = await setup(page, { coordinated: true, conflict, gate });
    await download(page);
    await expect(button(page, 'Approve and save for later')).toBeDisabled();
    await expect(button(page, 'Deny suggestion')).toBeDisabled();
    release();
    if (conflict) {
      await expect(page.getByText(/already reviewed/)).toBeVisible();
      await expect(button(page, 'Retry approval')).toHaveCount(0);
    } else {
      await expect(page.getByRole('dialog').getByText('Approved and added to downloads.')).toBeVisible();
      await page.keyboard.press('Escape');
    }
    await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeFocused();
    await expect(button(page, 'Inbox 2')).toBeVisible();
    await expect.poll(() => calls.filter(call => call.path === 'inbox').length).toBe(2);
    expect(calls.find(call => call.path === 'downloads').body.suggestionId).toBe('0');
    expect(calls.some(call => call.path === 'suggestions/approve')).toBe(false);
  });
}

test('save uses the chosen TV season and locks download controls', async ({ page }) => {
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const calls = await setup(page, { tv: true, gate });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Approve River suggested by Alex').click();
  await page.locator('#season-select').selectOption('21');
  await expect(page.locator('.suggestion-banner')).toHaveText(/Suggested by Alex .* Season 1/);
  await page.getByRole('radio').click();
  await button(page, 'Approve and save Season 2 for later').click();
  await expect(page.locator('#season-select')).toBeDisabled();
  await expect(page.locator('#download-mode')).toBeDisabled();
  await expect(page.getByRole('radio')).toBeDisabled();
  await expect(button(page, 'Download 1080p')).toBeDisabled();
  await expect(button(page, 'Deny suggestion')).toBeDisabled();
  release();
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeFocused();
  expect(calls.find(call => call.path === 'suggestions/approve').body)
    .toEqual({ suggestionId: '0', saveToInbox: true, seasonId: '21' });
});

test('manual TV downloads include the suggestion and season', async ({ page }) => {
  const calls = await setup(page, { tv: true, coordinated: true });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Approve River suggested by Alex').click();
  await page.locator('#download-mode').selectOption('manual');
  await page.locator('#tv-magnet').fill('magnet:?xt=urn:btih:test');
  await button(page, 'Download').click();
  await expect(page.getByRole('dialog').getByText('Approved and added to downloads.')).toBeVisible();
  expect(calls.find(call => call.path === 'downloads').body)
    .toMatchObject({ suggestionId: '0', seasonId: '20', magnetUri: 'magnet:?xt=urn:btih:test' });
});

test('a missing suggestion closes the approval dialog and refreshes Inbox', async ({ page }) => {
  const calls = await setup(page, { conflict: 404 });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Approve Moonrise suggested by Alex').click();
  await button(page, 'Approve and save for later').click();
  await expect(page.getByText(/already reviewed/)).toBeVisible();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => calls.filter(call => call.path === 'inbox').length).toBe(2);
});

test('expired release 409 keeps the suggestion approval dialog open', async ({ page }) => {
  await setup(page, { expiredRelease: true });
  await download(page);
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText('This release expired. Find releases again.')).toBeVisible();
  await expect(page.getByText(/already reviewed/)).toHaveCount(0);
  await expect(button(page, 'Inbox 3')).toBeVisible();
});

test('switching a TV season suggestion to All seasons sends seasonId null', async ({ page }) => {
  const calls = await setup(page, { tv: true });
  await page.goto('/');
  await button(page, 'Inbox 3').click();
  await button(page, 'Approve River suggested by Alex').click();
  await page.locator('#season-select').selectOption('');
  await button(page, 'Approve and save for later').click();
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeFocused();
  expect(calls.find(call => call.path === 'suggestions/approve').body)
    .toEqual({ suggestionId: '0', saveToInbox: true, seasonId: null });
});

test('unapproved download response explains retry and refreshes Inbox on close', async ({ page }) => {
  const calls = await setup(page, { approvalFalse: true });
  await download(page);
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('alert')).toContainText('could not be marked approved');
  await expect(button(page, 'Retry approval')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => calls.filter(call => call.path === 'inbox').length).toBe(2);
});
