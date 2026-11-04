import test from 'node:test';
import assert from 'node:assert/strict';
import {
  selectedNodes,
  planInstall,
  nextPending,
  applyResult,
  summarize,
  fitNote,
} from './bulkDeploy.js';

const NODES = [
  { name: 'pve01' },
  { name: 'pve02' },
  { name: 'pve03' },
];

test('selection follows the node list, not the click order', () => {
  assert.deepEqual(selectedNodes(NODES, ['pve03', 'pve01']).map((n) => n.name), ['pve01', 'pve03']);
});

test('an unknown id selects nothing', () => {
  assert.deepEqual(selectedNodes(NODES, ['nope']), []);
});

test('a plan starts every node pending', () => {
  assert.deepEqual(planInstall(['a', 'b']), [
    { node: 'a', status: 'pending', message: '' },
    { node: 'b', status: 'pending', message: '' },
  ]);
});

test('the next row is pending, then failed for a retry, then none', () => {
  let rows = planInstall(['a', 'b']);
  assert.equal(nextPending(rows).node, 'a');
  rows = applyResult(rows, 'a', { status: 'ok' });
  assert.equal(nextPending(rows).node, 'b');
  rows = applyResult(rows, 'b', { status: 'failed', message: 'no memory' });
  assert.equal(nextPending(rows).node, 'b');
  rows = applyResult(rows, 'b', { status: 'ok' });
  assert.equal(nextPending(rows), null);
});

test('a summary says whether the run is done', () => {
  let rows = planInstall(['a', 'b']);
  assert.deepEqual(summarize(rows), { total: 2, ok: 0, failed: 0, pending: 2, done: false });
  rows = applyResult(applyResult(rows, 'a', { status: 'ok' }), 'b', { status: 'failed' });
  assert.deepEqual(summarize(rows), { total: 2, ok: 1, failed: 1, pending: 0, done: true });
});

test('a fit note is unknown when the catalogue was classified elsewhere', () => {
  const item = { fit: { fit: 'installable' } };
  assert.equal(fitNote(item, 'pve01', 'pve01'), 'installable');
  assert.equal(fitNote(item, 'pve02', 'pve01'), 'unknown');
  assert.equal(fitNote(null, 'pve01', 'pve01'), 'unknown');
});
