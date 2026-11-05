// Tests for the pure alert pop-up setting: the stored shapes and the expiry rule.
//
// The default is the counter, not the card: a refusal counts and the bell flashes, and
// pop-ups are something the operator asks for (P6).
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  QUIET_MS,
  destinationKey,
  isQuiet,
  nextQuietExpiry,
  popupsFromServer,
  popupsUntil,
  pruneQuiet,
  quietFor,
  readQuiet,
  resolvePopups,
  writeQuiet,
} from './alertMute.js';

const NOW = 1762171200000; // A fixed moment, so the tests never depend on the clock.
const KEY = 's1|api.example.net|443';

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

// The account's copy (migration 0091): localStorage is the cache, the server row is what another
// device starts with.
test('the account value is read in the shapes this console stores', () => {
  assert.equal(popupsFromServer('on'), 'on');
  assert.equal(popupsFromServer('off'), 'off');
  assert.deepEqual(popupsFromServer({ until: NOW }), { until: NOW });
});

test('an account with no choice yet answers null, so the cache is published instead', () => {
  assert.equal(popupsFromServer(undefined), null);
  assert.equal(popupsFromServer(null), null);
  assert.equal(popupsFromServer({}), null);
});

test('a value the server should not have written never turns pop-ups on', () => {
  assert.equal(popupsFromServer('maybe'), null);
  assert.equal(popupsFromServer(true), null);
  assert.equal(popupsFromServer({ until: 'later' }), null);
});

// ---- quiet destinations ------------------------------------------------------------------

test('a destination key names one sandbox and one destination, not one alert', () => {
  const first = { id: 'a', sandbox_id: 's1', host: 'api.example.net', port: 443 };
  const second = { id: 'b', sandbox_id: 's1', host: 'api.example.net', port: 443 };
  assert.equal(destinationKey(first), KEY);
  assert.equal(destinationKey(second), destinationKey(first));
  assert.equal(destinationKey({ ...first, port: null }), 's1|api.example.net|');
  assert.equal(destinationKey({ ...first, sandbox_id: 's2' }) === KEY, false);
  assert.equal(destinationKey({ ...first, host: 'other.example.net' }) === KEY, false);
});

test('an alert without a sandbox or a host has no key and is never quiet', () => {
  assert.equal(destinationKey(null), null);
  assert.equal(destinationKey({ host: 'x' }), null);
  assert.equal(destinationKey({ sandbox_id: 's1' }), null);
  assert.equal(isQuiet({ [KEY]: NOW + 1000 }, null, NOW), false);
  assert.equal(isQuiet({ [KEY]: NOW + 1000 }, '', NOW), false);
});

test('a hidden destination is quiet for exactly ten minutes', () => {
  assert.equal(QUIET_MS, 10 * 60 * 1000);
  const map = quietFor({}, KEY, NOW);
  assert.equal(map[KEY], NOW + QUIET_MS);
  assert.equal(isQuiet(map, KEY, NOW), true);
  assert.equal(isQuiet(map, KEY, NOW + QUIET_MS - 1), true);
  assert.equal(isQuiet(map, KEY, NOW + QUIET_MS), false);
  assert.equal(isQuiet(map, KEY, NOW + QUIET_MS + 1), false);
});

test('hiding another destination keeps the ones already quiet', () => {
  const first = quietFor({}, 's1|a.example.net|', NOW);
  const both = quietFor(first, 's1|b.example.net|443', NOW + 1000);
  assert.equal(both['s1|a.example.net|'], NOW + QUIET_MS);
  assert.equal(both['s1|b.example.net|443'], NOW + 1000 + QUIET_MS);
});

test('a quiet map survives a round trip through storage, and expired entries do not', () => {
  const map = quietFor(quietFor({}, 's1|a.example.net|', NOW), 's1|b.example.net|', NOW + 1000);
  const text = writeQuiet(map, NOW);
  assert.equal(readQuiet(text, NOW)['s1|a.example.net|'], NOW + QUIET_MS);
  // Half an hour later nothing of that visit is quiet any more, and the stored text says so.
  assert.deepEqual(readQuiet(text, NOW + 30 * 60 * 1000), {});
  assert.equal(writeQuiet(map, NOW + 30 * 60 * 1000), null);
  assert.equal(readQuiet(null, NOW)['s1|a.example.net|'], undefined);
});

test('a broken or foreign stored text is no quiet destination at all', () => {
  assert.deepEqual(readQuiet('', NOW), {});
  assert.deepEqual(readQuiet(null, NOW), {});
  assert.deepEqual(readQuiet('not json', NOW), {});
  assert.deepEqual(readQuiet('[]', NOW), {});
  assert.deepEqual(readQuiet('"on"', NOW), {});
  assert.deepEqual(readQuiet('{"k":"later"}', NOW), {});
  assert.deepEqual(readQuiet(`{"k": ${NOW - 1}}`, NOW), {});
});

test('the next expiry is the earliest moment one destination stops being quiet', () => {
  assert.equal(nextQuietExpiry({}, NOW), null);
  const map = { a: NOW + 5000, b: NOW + 1000, c: NOW - 1 };
  assert.equal(nextQuietExpiry(map, NOW), NOW + 1000);
  assert.deepEqual(pruneQuiet(map, NOW), { a: NOW + 5000, b: NOW + 1000 });
});
