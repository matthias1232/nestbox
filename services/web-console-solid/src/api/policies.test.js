import test from 'node:test';
import assert from 'node:assert/strict';
import { draftRequestBody, draftRequest } from './policies.js';

const event = { host: 'api.example.net', port: 443, protocol: 'https' };

test('a rule draft body names the source, the event and the sandbox', () => {
  assert.deepEqual(draftRequestBody(event, 's1'), {
    source_kind: 'network',
    event,
    sandbox_id: 's1',
  });
});

test('a rule draft without a sandbox is environment-wide, never undefined', () => {
  assert.deepEqual(draftRequestBody(event).sandbox_id, null);
  assert.deepEqual(draftRequestBody(event, undefined).sandbox_id, null);
});

test('the preview is the request the console sends, method and path included', () => {
  const request = draftRequest(event, 's1');
  assert.equal(request.method, 'POST');
  assert.equal(request.path, '/api/v1/rule-drafts');
  assert.deepEqual(request.body, draftRequestBody(event, 's1'));
});
