import test from 'node:test';
import assert from 'node:assert/strict';
import { filterSandboxes } from './usePaletteSearch.js';

const BOXES = [
  { id: 'a', name: 'claude-research', status: 'running' },
  { id: 'b', name: 'deepseek-lab', status: 'stopped' },
  { id: 'c', name: 'claude-ops', status: 'running' },
];

test('an empty query and state return every box, capped', () => {
  assert.equal(filterSandboxes(BOXES, '', '').length, 3);
});

test('the name filter is case-insensitive and partial', () => {
  assert.deepEqual(filterSandboxes(BOXES, 'CLAUDE', '').map((box) => box.id), ['a', 'c']);
});

test('the state filter is independent of the name filter', () => {
  assert.deepEqual(filterSandboxes(BOXES, 'claude', 'stopped'), []);
  assert.deepEqual(filterSandboxes(BOXES, 'claude', 'running').map((box) => box.id), ['a', 'c']);
});

test('a missing list is an empty result, not a crash', () => {
  assert.deepEqual(filterSandboxes(null, 'x', ''), []);
});
