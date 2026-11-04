import test from 'node:test';
import assert from 'node:assert/strict';
import { DOCS } from './content.js';
import { docForScreen, ROUTE_DOC, KIND_DOC } from './routeDoc.js';

const slugs = new Set(DOCS.map((doc) => doc.slug));

test('every mapped guide exists', () => {
  for (const slug of [...Object.values(ROUTE_DOC), ...Object.values(KIND_DOC)]) {
    assert.ok(slugs.has(slug), slug);
  }
});

test('an addressed screen wins over its menu route', () => {
  assert.equal(docForScreen({ route: 'sandboxes', kind: 'box' }), 'end-users');
});

test('a menu screen opens its own guide', () => {
  assert.equal(docForScreen({ route: 'policies', kind: null }), 'policies');
  assert.equal(docForScreen({ route: 'nodes', kind: null }), 'twenty-nodes');
});

test('an unmapped screen opens the index instead of a wrong guide', () => {
  assert.equal(docForScreen({ route: 'invented', kind: null }), null);
});
