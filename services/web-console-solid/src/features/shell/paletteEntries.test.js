import test from 'node:test';
import assert from 'node:assert/strict';
import { entriesFor, hitEntry, hintFor, routeEntry } from './paletteEntries.js';

const routes = [{ id: 'home', label: 'Home', group: 'Overview' }].map(routeEntry);
const docs = [{
  kind: 'docs',
  id: 'policies',
  label: 'How a request is decided',
  hint: 'Documentation',
  run: (handlers) => handlers.openDocs('policies'),
}];

function recorder() {
  const calls = [];
  const handlers = {
    openRoute: (id) => calls.push(['route', id]),
    openDocs: (slug) => calls.push(['docs', slug]),
    openSandbox: (id) => calls.push(['sandbox', id]),
    openNode: (id) => calls.push(['node', id]),
    openModel: (key) => calls.push(['model', key]),
  };
  return { calls, handlers };
}

test('a screen run calls openRoute with its id', () => {
  const { calls, handlers } = recorder();
  routeEntry(routes[0]).run(handlers);
  assert.deepEqual(calls, [['route', 'home']]);
});

test('each hit kind reaches its own opener', () => {
  const { calls, handlers } = recorder();
  hitEntry({ kind: 'sandbox', id: 's1', title: 'box', status: 'running' }).run(handlers);
  hitEntry({ kind: 'node', id: 'n1', title: 'pve01', status: 'online' }).run(handlers);
  hitEntry({ kind: 'model', id: 'deepseek/ai', title: 'DeepSeek', status: 'installed' }).run(handlers);
  hitEntry({ kind: 'policy', id: 'p1', title: 'default', status: null }).run(handlers);
  assert.deepEqual(calls, [
    ['sandbox', 's1'],
    ['node', 'n1'],
    ['model', 'deepseek/ai'],
    ['route', 'policies'],
  ]);
});

test('a hint names the kind and, when present, the state', () => {
  assert.equal(hintFor({ kind: 'node', status: 'online' }), 'node · online');
  assert.equal(hintFor({ kind: 'policy', status: null }), 'policy');
});

test('the screens filter matches the label or the group', () => {
  const all = entriesFor({ routes, docs, hits: [], query: 'overview', type: 'all' });
  assert.equal(all.length, 1);
  assert.equal(all[0].id, 'home');
});

test('a kind filter leaves out the screens but keeps the hits', () => {
  const entries = entriesFor({
    routes,
    docs,
    hits: [{ kind: 'sandbox', id: 's1', title: 'deepseek-lab', status: 'running' }],
    query: '',
    type: 'sandbox',
  });
  assert.deepEqual(entries.map((entry) => entry.kind), ['sandbox']);
});

test('screens only means no records', () => {
  const entries = entriesFor({
    routes,
    docs,
    hits: [{ kind: 'sandbox', id: 's1', title: 'deepseek-lab', status: 'running' }],
    query: '',
    type: 'screens',
  });
  assert.deepEqual(entries.map((entry) => entry.kind), ['route', 'docs']);
});
