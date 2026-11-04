import test from 'node:test';
import assert from 'node:assert/strict';
import {
  MAX_ALERTS,
  addAlert,
  deniedToAlert,
  isSnoozed,
  destinationLabel,
  removeAlert,
} from './denied.js';

const SANDBOX = '11111111-1111-1111-1111-111111111111';

test('an allow is not an alert', () => {
  assert.equal(deniedToAlert({ decision: 'allow', sandbox_id: SANDBOX, host: 'a' }), null);
});

test('a denial on a network destination names host, port and rule', () => {
  const alert = deniedToAlert({
    id: 'e1',
    decision: 'deny',
    sandbox_id: SANDBOX,
    destination: 'api.example.com',
    port: 443,
    rule_name: 'default-deny',
  });
  assert.equal(alert.id, 'e1');
  assert.equal(alert.host, 'api.example.com');
  assert.equal(alert.port, 443);
  assert.equal(alert.kind, 'network');
  assert.equal(alert.reason, 'rule default-deny');
  assert.equal(destinationLabel(alert), 'api.example.com:443');
});

test('a DNS denial uses the hostname and carries no port', () => {
  const alert = deniedToAlert({
    decision: 'deny',
    sandbox_id: SANDBOX,
    kind: 'dns',
    hostname: 'tracker.example',
  });
  assert.equal(alert.kind, 'dns');
  assert.equal(alert.port, null);
  assert.equal(destinationLabel(alert), 'tracker.example (dns)');
});

test('an MCP denial is labelled as mcp', () => {
  const alert = deniedToAlert({
    decision: 'deny',
    sandbox_id: SANDBOX,
    host: 'mcp.example',
    app_protocol: 'mcp',
  });
  assert.equal(alert.kind, 'mcp');
});

test('a denial without a destination or sandbox is dropped', () => {
  assert.equal(deniedToAlert({ decision: 'deny', host: 'x' }), null);
  assert.equal(deniedToAlert({ decision: 'deny', sandbox_id: SANDBOX }), null);
});

test('the stack deduplicates and keeps the newest first', () => {
  const a = { id: 'a' };
  const b = { id: 'b' };
  let stack = addAlert([], a);
  stack = addAlert(stack, b);
  assert.deepEqual(stack.map((entry) => entry.id), ['b', 'a']);
  stack = addAlert(stack, a);
  assert.deepEqual(stack.map((entry) => entry.id), ['a', 'b']);
});

test('the stack is capped at three', () => {
  let stack = [];
  for (let index = 0; index < 6; index += 1) stack = addAlert(stack, { id: String(index) });
  assert.equal(stack.length, MAX_ALERTS);
  assert.deepEqual(stack.map((entry) => entry.id), ['5', '4', '3']);
});

test('dismiss removes one card and leaves the rest', () => {
  const stack = [{ id: 'a' }, { id: 'b' }];
  assert.deepEqual(removeAlert(stack, 'a').map((entry) => entry.id), ['b']);
});

test('the same destination twice is one card with a counter', () => {
  const first = deniedToAlert({ id: 'a', decision: 'deny', sandbox_id: SANDBOX, destination: 'x.io', port: 443 });
  const second = deniedToAlert({ id: 'b', decision: 'deny', sandbox_id: SANDBOX, destination: 'x.io', port: 443 });
  const stack = addAlert(addAlert([], first), second);
  assert.equal(stack.length, 1);
  assert.equal(stack[0].count, 2);
  assert.equal(destinationLabel(stack[0]), 'x.io:443 ×2');
});

test('a snoozed destination is quiet until its time is up', () => {
  assert.equal(isSnoozed({ k: 2000 }, 'k', 1000), true);
  assert.equal(isSnoozed({ k: 2000 }, 'k', 3000), false);
  assert.equal(isSnoozed({}, 'k', 1000), false);
});
