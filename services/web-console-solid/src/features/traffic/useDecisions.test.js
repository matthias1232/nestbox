import test from 'node:test';
import assert from 'node:assert/strict';
import { channelFor, draftPreview, keyOf } from './useDecisions.js';

test('a protocol maps to the channel the proxy recorded', () => {
  assert.equal(channelFor('dns'), 'dns');
  assert.equal(channelFor('jsonrpc'), 'mcp');
  assert.equal(channelFor('tcp'), 'proxy');
  assert.equal(channelFor(undefined), 'proxy');
});

test('a target key is stable and names the sandbox', () => {
  const item = { sandbox_id: 's1', host: 'a.example', port: 443, protocol: 'tcp' };
  assert.equal(keyOf(item), 's1|a.example|443|tcp');
  assert.equal(keyOf({ ...item, sandbox_id: null }), 'none|a.example|443|tcp');
});

test('the draft preview is the body the console sends, with no invented rule', () => {
  const preview = draftPreview({ sandbox_id: 's1', host: 'a.example', port: 443, protocol: 'tcp' });
  assert.deepEqual(preview, {
    source_kind: 'network',
    sandbox_id: 's1',
    event: { host: 'a.example', port: 443, protocol: 'tcp' },
  });
  assert.equal(preview.rule, undefined);
});

test('a DNS denial previews without a port', () => {
  const preview = draftPreview({ sandbox_id: 's1', host: 'x.example', protocol: 'dns' });
  assert.equal(preview.event.port, null);
  assert.equal(preview.event.protocol, 'dns');
});
