import assert from 'node:assert/strict';
import test from 'node:test';

import {
  GATEWAY_EGRESS_LIMIT,
  gatewayEgressLimit,
  isGatewaySandbox,
} from './gatewayEgress.js';

test('a gateway sandbox is the openshell runtime', () => {
  assert.equal(isGatewaySandbox({ runtime_kind: 'openshell' }), true);
  assert.equal(isGatewaySandbox({ runtime_kind: 'docker' }), false);
  assert.equal(isGatewaySandbox({}), false);
  assert.equal(isGatewaySandbox(null), false);
});

test('the gateway sentence names the consequence, not just the limit', () => {
  assert.match(GATEWAY_EGRESS_LIMIT, /cannot be attributed/);
  assert.match(GATEWAY_EGRESS_LIMIT, /no alert/);
  assert.match(GATEWAY_EGRESS_LIMIT, /window or allow-all does not answer it/);
  assert.match(GATEWAY_EGRESS_LIMIT, /gateway policy/);
  assert.doesNotMatch(GATEWAY_EGRESS_LIMIT, /will|soon|coming|fix/i);
});

test('only a gateway sandbox gets the sentence', () => {
  assert.equal(gatewayEgressLimit({ runtime_kind: 'openshell' }), GATEWAY_EGRESS_LIMIT);
  assert.equal(gatewayEgressLimit({ runtime_kind: 'docker' }), null);
});
