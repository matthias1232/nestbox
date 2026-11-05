import test from 'node:test';
import assert from 'node:assert/strict';
import { groupAlerts } from './alertCards.js';

const base = {
  sandbox_id: 's1',
  sandbox_name: 'box',
  host: 'api.example.net',
  port: 443,
  protocol: 'https',
  channel: 'proxy',
  last_at: '2026-11-05T10:00:00Z',
  first_at: '2026-11-05T09:58:00Z',
};

test('the same destination of the same sandbox is one card that counts its attempts', () => {
  const cards = groupAlerts([
    { ...base, id: 'a', count: 4 },
    { ...base, id: 'b', count: 3, last_at: '2026-11-05T10:01:00Z' },
  ]);
  assert.equal(cards.length, 1);
  assert.equal(cards[0].count, 7);
  assert.equal(cards[0].host, 'api.example.net');
});

test('the card keeps the id of its newest alert and the widest window', () => {
  const cards = groupAlerts([
    { ...base, id: 'newest', count: 1, last_at: '2026-11-05T10:05:00Z' },
    { ...base, id: 'older', count: 9, first_at: '2026-11-05T09:00:00Z' },
  ]);
  assert.equal(cards[0].id, 'newest');
  assert.equal(cards[0].count, 10);
  assert.equal(cards[0].first_at, '2026-11-05T09:00:00Z');
  assert.equal(cards[0].last_at, '2026-11-05T10:05:00Z');
});

test('another sandbox or another destination is another card', () => {
  const cards = groupAlerts([
    { ...base, id: 'a', count: 1 },
    { ...base, id: 'b', sandbox_id: 's2', count: 1 },
    { ...base, id: 'c', host: 'other.example.net', count: 1 },
    { ...base, id: 'd', port: 8443, count: 1 },
  ]);
  assert.equal(cards.length, 4);
});

test('one attempt per alert when the server sends no count', () => {
  const cards = groupAlerts([
    { ...base, id: 'a' },
    { ...base, id: 'b', count: 0 },
    { ...base, id: 'c', count: 'x' },
  ]);
  assert.equal(cards.length, 1);
  assert.equal(cards[0].count, 3);
});

test('the newest card comes first, and an alert without a destination is dropped', () => {
  const cards = groupAlerts([
    { ...base, id: 'a', host: 'old.example.net', last_at: '2026-11-05T09:00:00Z' },
    { ...base, id: 'b', last_at: '2026-11-05T10:00:00Z' },
    { ...base, id: 'c', host: null },
    null,
  ]);
  assert.deepEqual(cards.map((card) => card.id), ['b', 'a']);
});

test('an empty or broken list is no card at all', () => {
  assert.deepEqual(groupAlerts([]), []);
  assert.deepEqual(groupAlerts(undefined), []);
  assert.deepEqual(groupAlerts('nonsense'), []);
});
