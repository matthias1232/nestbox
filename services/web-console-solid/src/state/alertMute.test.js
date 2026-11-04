// Tests for the pure alert pop-up setting: the stored shapes and the expiry rule.
//
// The default is the counter, not the card: a refusal counts and the bell flashes, and
// pop-ups are something the operator asks for (P6).
import test from 'node:test';
import assert from 'node:assert/strict';
import { popupsUntil, resolvePopups } from './alertMute.js';

const NOW = 1762171200000; // A fixed moment, so the tests never depend on the clock.

test('pop-ups are off by default, and an unknown value does not turn them on', () => {
  assert.equal(resolvePopups(undefined, NOW), 'off');
  assert.equal(resolvePopups(null, NOW), 'off');
  assert.equal(resolvePopups('maybe', NOW), 'off');
  assert.equal(resolvePopups({ until: 'later' }, NOW), 'off');
  assert.equal(resolvePopups('off', NOW), 'off');
});

test('on means on until the operator turns them off', () => {
  assert.equal(resolvePopups('on', NOW), 'on');
  assert.equal(resolvePopups('on', NOW + 1000 * 60 * 60 * 24 * 400), 'on');
});

test('a timed setting is on before its moment and off at or after it', () => {
  const until = NOW + 60 * 60 * 1000;
  assert.equal(resolvePopups({ until }, NOW), 'on');
  assert.equal(resolvePopups({ until }, until - 1), 'on');
  assert.equal(resolvePopups({ until }, until), 'off');
  assert.equal(resolvePopups({ until }, until + 1), 'off');
});

test('the end of a live timed setting is named, and only while it lasts', () => {
  const until = NOW + 60 * 60 * 1000;
  assert.equal(popupsUntil({ until }, NOW), until);
  assert.equal(popupsUntil({ until }, until), null);
  assert.equal(popupsUntil('off', NOW), null);
  assert.equal(popupsUntil('on', NOW), null);
  assert.equal(popupsUntil({}, NOW), null);
});
