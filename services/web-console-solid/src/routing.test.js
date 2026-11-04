import test from 'node:test';
import assert from 'node:assert/strict';
import {
  parsePath,
  boxPath,
  terminalPath,
  docsPath,
  modelPath,
  nodePath,
  decodeSegment,
} from './routing.js';

const ID = '11111111-2222-3333-4444-555555555555';

test('a workbox address names its sandbox', () => {
  assert.deepEqual(parsePath(boxPath(ID)), { kind: 'box', id: ID, tab: null, slug: null });
});

test('a terminal pop-out carries its tab', () => {
  assert.deepEqual(parsePath(terminalPath(ID, 't-1')), {
    kind: 'terminal',
    id: ID,
    tab: 't-1',
    slug: null,
  });
});

test('a desktop pop-out names its sandbox', () => {
  assert.deepEqual(parsePath(`/box/${ID}/desktop`), {
    kind: 'desktop',
    id: ID,
    tab: null,
    slug: null,
  });
});

test('my sandboxes and the admin center have their own kinds', () => {
  assert.equal(parsePath('/my').kind, 'my');
  assert.equal(parsePath(`/sandboxes/${ID}`).kind, 'admin');
});

test('a documentation address carries its slug, and the index has none', () => {
  assert.deepEqual(parsePath(docsPath('policies')), {
    kind: 'docs',
    id: 'policies',
    tab: null,
    slug: 'policies',
  });
  assert.equal(parsePath(docsPath()).kind, 'docs');
  assert.equal(parsePath(docsPath()).slug, null);
});

test('a node and a model keep their id, including a slash in a model key', () => {
  assert.equal(parsePath(nodePath('node-1')).id, 'node-1');
  const encoded = parsePath(modelPath('openai/gpt-4'));
  assert.equal(encoded.kind, 'model');
  assert.equal(encoded.id, encodeURIComponent('openai/gpt-4'));
});

test('a model key decodes back to one segment, and a bad escape survives', () => {
  assert.equal(decodeSegment(encodeURIComponent('deepseek-ai/DeepSeek-V3')), 'deepseek-ai/DeepSeek-V3');
  assert.equal(decodeSegment('%zz'), '%zz');
  assert.equal(decodeSegment(null), null);
});

test('anything else is a menu view', () => {
  assert.equal(parsePath('/').kind, null);
  assert.equal(parsePath('/box/xyz').kind, null);
  assert.equal(parsePath(`/box/${ID}/terminal/bad tab`).kind, null);
});
