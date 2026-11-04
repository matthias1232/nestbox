import test from 'node:test';
import assert from 'node:assert/strict';
import { CATEGORIES, DOCS } from './content.js';
import { searchDocs, findDoc, docsByCategory } from './docsSearch.js';

test('every guide has a unique slug, a known category, and a body', () => {
  const slugs = DOCS.map((doc) => doc.slug);
  assert.equal(new Set(slugs).size, slugs.length);
  for (const doc of DOCS) {
    assert.ok(doc.title, doc.slug);
    assert.ok(doc.summary, doc.slug);
    assert.ok(CATEGORIES.includes(doc.category), `${doc.slug}: ${doc.category}`);
    assert.ok(Array.isArray(doc.body) && doc.body.length > 0, doc.slug);
  }
});

test('a recipe is findable by a word from its body', () => {
  const results = searchDocs('reservation');
  assert.ok(results.length > 0);
  assert.ok(results.some((result) => result.doc.slug === 'fourfold-deepseek'));
});

test('a title hit ranks above a body hit', () => {
  const results = searchDocs('deepseek');
  const first = results[0];
  assert.equal(first.rank, 3);
  assert.equal(first.doc.slug, 'fourfold-deepseek');
});

test('an empty query returns every guide in authored order', () => {
  const results = searchDocs('');
  assert.equal(results.length, DOCS.length);
  assert.equal(results[0].doc.slug, DOCS[0].slug);
});

test('a miss is an empty list, not a crash', () => {
  assert.deepEqual(searchDocs('zzzzzz-not-a-word'), []);
});

test('findDoc returns the guide or null', () => {
  assert.equal(findDoc('policies').slug, 'policies');
  assert.equal(findDoc('nope'), null);
});

test('categories keep their authored order and drop empty ones', () => {
  const groups = docsByCategory(DOCS, CATEGORIES);
  const names = groups.map((group) => group.category);
  assert.deepEqual(names, [...names].sort((a, b) => CATEGORIES.indexOf(a) - CATEGORIES.indexOf(b)));
  assert.ok(groups.every((group) => group.docs.length > 0));
});
