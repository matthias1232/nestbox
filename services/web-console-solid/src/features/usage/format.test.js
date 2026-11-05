import test from 'node:test';
import assert from 'node:assert/strict';
import { tokens, money, percent, keyLabel } from './format.js';

test('tokens are compact and a missing number is a dash', () => {
  assert.equal(tokens(950), '950');
  assert.equal(tokens(42_537), '42.5k');
  assert.equal(tokens(3_400_000), '3.40M');
  assert.equal(tokens(undefined), '—');
});

test('a missing price is n/a and never zero', () => {
  // The server sends NULL for a call it could not price. Every shape of "no
  // number" has to read n/a: a 0.00 would read as "free" and a total built from
  // free-looking rows cannot be defended.
  assert.equal(money(null), 'n/a');
  assert.equal(money(undefined), 'n/a');
  assert.equal(money(Number.NaN), 'n/a');
  assert.equal(money(Number.POSITIVE_INFINITY), 'n/a');
  assert.equal(money('0'), 'n/a');

  // A zero the server did send is a real price that rounded down, not a missing
  // one, so it keeps its figure.
  assert.equal(money(0), '0.00');
  assert.equal(money(28_050_000), '28.05');
  assert.equal(money(2_500), '0.002500');
  assert.equal(money(1), '0.000001');
});

test('a usage response without prices renders n/a, not 0.00', () => {
  // The shape of GET /accounting/usage for an environment whose models have no
  // price-list entry: both money columns are null and the calls are counted as
  // unpriced. This is the payload the usage page renders, so the rule is checked
  // against the real shape and not only against a bare null.
  const totals = { requests: 9, cost_micros: null, estimated_cost_micros: null, unpriced_requests: 9 };
  const row = { key: 'deepseek-v4-pro', requests: 4, cost_micros: null, estimated_cost_micros: null };
  for (const figure of [totals.cost_micros, totals.estimated_cost_micros, row.cost_micros, row.estimated_cost_micros]) {
    assert.equal(money(figure), 'n/a');
    assert.notEqual(money(figure), '0.00');
  }
});

test('percent and labels', () => {
  assert.equal(percent(0.9438), '94.4 %');
  assert.equal(keyLabel('auth', 'account'), 'Signed-in account');
  assert.equal(keyLabel('conversation', '27a41161-b693-419a'), '27a41161…');
  assert.equal(keyLabel('model', 'claude-opus-5-5'), 'claude-opus-5-5');
});
