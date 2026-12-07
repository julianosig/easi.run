import assert from 'node:assert/strict';
import { test } from 'node:test';
import { hashOf, PAGES, routeOf, SETTINGS, settingsPartOf } from '../src/ui/route.ts';

test('each page opens at its own fragment, and that fragment names it again', () => {
  for (const page of PAGES) assert.deepEqual(routeOf(hashOf({ page })), { page });
  const session = { page: 'session', id: '0123456789ab' } as const;
  assert.equal(hashOf(session), '#session=0123456789ab');
  assert.deepEqual(routeOf(hashOf(session)), session);
});

test('a fragment that names no page opens the home', () => {
  for (const hash of ['', '#', '#session=', '#session=0123456789AB', '#Agents', '#agents/x', '#constructor', '#toString']) {
    assert.deepEqual(routeOf(hash), { page: 'home' }, hash);
  }
  assert.deepEqual(routeOf(hashOf({ page: 'home' })), { page: 'home' });
});

test('each part of the settings opens the settings page at that part, and an unknown part opens the home', () => {
  for (const part of SETTINGS) {
    assert.deepEqual(routeOf(`#settings/${part}`), { page: 'settings' });
    assert.equal(settingsPartOf(`#settings/${part}`), part);
  }
  assert.equal(settingsPartOf('#settings'), SETTINGS[0]);
  for (const hash of ['#settings/', '#settings/x', '#settings/files/x']) assert.deepEqual(routeOf(hash), { page: 'home' }, hash);
});
