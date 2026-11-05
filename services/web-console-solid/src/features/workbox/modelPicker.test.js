import test from 'node:test';
import assert from 'node:assert/strict';

import { MAX_MATCHES, matchModels, offeredForProfile } from './modelPicker.js';

test('only the chosen profile is offered', () => {
  const offered = [
    { profile_id: 'a', profile_name: 'Alpha', models: ['alpha-1', 'alpha-2'], detail: null },
    { profile_id: 'b', profile_name: 'Beta', models: ['beta-1'], detail: null },
  ];
  assert.deepEqual(offeredForProfile(offered, 'b'), ['beta-1']);
});

test('the provider list is never merged with a grant', () => {
  // A grant-shaped row carries `model_name`; it must not become an option.
  const offered = [
    { profile_id: 'a', profile_name: 'Alpha', models: ['alpha-1'], detail: null },
    { profile_id: 'a', profile_name: 'g', model_name: 'granted-somewhere-else' },
  ];
  assert.deepEqual(offeredForProfile(offered, 'a'), ['alpha-1']);
});

test('a profile whose list could not be read offers nothing', () => {
  const offered = [
    { profile_id: 'a', profile_name: 'Alpha', models: [], detail: 'timeout' },
  ];
  assert.deepEqual(offeredForProfile(offered, 'a'), []);
});

test('an unknown or missing profile offers nothing', () => {
  const offered = [{ profile_id: 'a', models: ['alpha-1'], detail: null }];
  assert.deepEqual(offeredForProfile(offered, ''), []);
  assert.deepEqual(offeredForProfile(offered, 'zzz'), []);
  assert.deepEqual(offeredForProfile(null, 'a'), []);
});

test('duplicate and non-string model ids are dropped, provider order kept', () => {
  const offered = [
    { profile_id: 'a', models: [' z ', 'y', 'z', 7, null, ''], detail: null },
  ];
  assert.deepEqual(offeredForProfile(offered, 'a'), ['z', 'y']);
});

test('an empty query keeps every model in provider order', () => {
  const all = ['b-model', 'a-model'];
  assert.deepEqual(matchModels(all, '   '), { shown: all, total: 2 });
});

test('the query is trimmed and matched case-insensitively anywhere in the name', () => {
  const all = ['meta/llama-3.1-70b', 'qwen2.5-72b', 'llama-guard'];
  assert.deepEqual(matchModels(all, ' Llama ').shown, ['meta/llama-3.1-70b', 'llama-guard']);
  assert.deepEqual(matchModels(all, '70b').shown, ['meta/llama-3.1-70b']);
});

test('no match is an empty list, not every model', () => {
  assert.deepEqual(matchModels(['a', 'b'], 'zzz'), { shown: [], total: 0 });
});

test('the list is capped and the total still names the full count', () => {
  const many = Array.from({ length: MAX_MATCHES + 25 }, (_, index) => `model-${index}`);
  const answer = matchModels(many, 'model-');
  assert.equal(answer.shown.length, MAX_MATCHES);
  assert.equal(answer.total, MAX_MATCHES + 25);
});

test('a missing list is empty rather than an error', () => {
  assert.deepEqual(matchModels(null, 'x'), { shown: [], total: 0 });
});
