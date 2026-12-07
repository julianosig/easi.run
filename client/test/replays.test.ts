import assert from 'node:assert/strict';
import { test } from 'node:test';
import { dayOf } from '../src/ui/replays.ts';

test('a day is the day where the page is read, as a date field writes it', () => {
  assert.equal(dayOf(new Date(2026, 0, 5, 0, 0).getTime()), '2026-01-05');
  assert.equal(dayOf(new Date(2026, 10, 18, 23, 59, 59).getTime()), '2026-11-18');
});
