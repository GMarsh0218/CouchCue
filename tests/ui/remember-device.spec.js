import { test, expect } from '@playwright/test';

const revoked = 'This device is no longer paired. Enter the connection code from your computer.';
const button = (page, name) => page.getByRole('button', { name, exact: true });

async function mock(page, local = false) {
  const device = { deviceId: 'phone', label: 'Living room', createdAt: '2026-01-01T12:00:00Z', lastSeenAt: '2026-02-02T13:00:00Z' };
  const state = { device, revoked: false, requests: [] };
  await page.route('https://**/*', route => route.abort());
  await page.route('**/api/**', route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.slice(5);
    const headers = request.headers();
    state.requests.push({ path, headers });
    const token = headers['x-device-token'];
    if (token && state.revoked) return route.fulfill({ status: 401, json: { code: 'device_revoked', error: revoked } });
    let json = { items: [], pageComplete: true };
    if (path === 'devices/pair') {
      device.label = request.postDataJSON().label;
      json = { ...device, token: 'mock-device' };
    }
    if (path === 'status') json = { name: 'PC', canManageFolders: local, devicePairingAvailable: true,
      authMode: token ? 'device' : 'pairing_code', currentDevice: token ? device : null };
    if (path === 'devices') json = { items: state.revoked ? [] : [device] };
    if (path === 'devices/revoke' || path === 'devices/forget') {
      state.revoked = true;
      state.body = request.postDataJSON();
      json = { revoked: true, forgotten: true };
    }
    return route.fulfill({ json });
  });
  await page.goto('/');
  return state;
}

async function pair(page, name) {
  await button(page, 'Enter connection code').click();
  await page.getByLabel('Connection code', { exact: true }).fill('sample');
  const remember = page.getByLabel('Remember this device');
  await expect(remember).not.toBeChecked();
  await remember.focus();
  await page.keyboard.press('Space');
  const input = page.getByLabel('Device name');
  await expect(input).not.toHaveValue('');
  if (name) await input.fill(name);
  const value = await input.inputValue();
  expect(await page.evaluate(() => document.querySelector('.dialog').scrollWidth <= document.querySelector('.dialog').clientWidth)).toBe(true);
  await button(page, 'Connect').click();
  await expect(button(page, 'Computer connected')).toBeVisible();
  return value;
}

test('remembered browser uses only its token after reload and clears both keys on revocation', async ({ page }) => {
  const state = await mock(page);
  const label = await pair(page, 'My phone');
  expect(state.device.label).toBe(label);
  expect(state.requests[0].headers['x-pairing-code']).toBe('sample');
  expect(await page.evaluate(() => sessionStorage.getItem('couch-code'))).toBeNull();
  state.requests.length = 0;
  await page.reload();
  await button(page, 'Computer connected').click();
  await expect(page.getByText(label)).toBeVisible();
  const { headers } = state.requests.find(r => r.path === 'status');
  expect(headers['x-device-token']).toBe('mock-device');
  expect(headers['x-pairing-code']).toBeUndefined();
  await page.evaluate(() => sessionStorage.setItem('couch-code', 'stale'));
  state.revoked = true;
  await page.reload();
  await expect(page.getByRole('dialog')).toContainText(revoked);
  expect(await page.evaluate(() => [localStorage.getItem('couch-device-token'), sessionStorage.getItem('couch-code')])).toEqual([null, null]);
});

for (const width of [370, 700]) for (const colorScheme of ['light', 'dark']) {
  test(`remote device forgets its default name at ${width} in ${colorScheme}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    await page.emulateMedia({ colorScheme });
    const state = await mock(page);
    expect(await pair(page)).toBe(state.device.label);
    await page.locator('.mobile-nav').getByText('Settings').click();
    await page.getByRole('button', { name: /Paired devices & suggestion links/ }).click();
    await expect(page.getByText('Manage other paired devices', { exact: false })).toBeVisible();
    expect(state.requests.some(r => r.path === 'devices')).toBe(false);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
    await button(page, 'Forget this device').click();
    await expect(button(page, 'Enter connection code')).toBeVisible();
    expect(state.body).toEqual({});
    expect(await page.evaluate(() => localStorage.getItem('couch-device-token'))).toBeNull();
  });
}

test('PC lists devices and confirms revocation', async ({ page }) => {
  await page.addInitScript(() => sessionStorage.setItem('couch-code', 'sample'));
  const state = await mock(page, true);
  state.device.label = 'W'.repeat(60);
  await button(page, 'Settings').click();
  await page.getByRole('button', { name: /Paired devices & suggestion links/ }).click();
  await expect(page.getByText(state.device.label)).toBeVisible();
  await expect(page.getByText(/^Last seen/)).toBeVisible();
  for (const width of [370, 700, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
  }
  page.once('dialog', async dialog => {
    expect(dialog.message()).toContain(`Revoke access for ${state.device.label}?`);
    await dialog.accept();
  });
  await button(page, `Revoke access for ${state.device.label}`).click();
  await expect(page.getByText('No remembered devices.')).toBeVisible();
  expect(state.body).toEqual({ deviceId: 'phone' });
});
