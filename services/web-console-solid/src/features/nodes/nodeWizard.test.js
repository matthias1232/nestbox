import test from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_WG_PORT,
  blankState,
  bodyFor,
  defaultGatewayId,
  deployableModels,
  firstProblem,
  gatewayChoices,
  isPendingValidation,
  joinCommand,
  joinStatuses,
  joinStatusesDone,
  lanAddressProblem,
  nameProblem,
  progressStates,
  readScopedSite,
  reviewLines,
  scopeStorageKey,
  stepOutcome,
  steps,
  validate,
  wireguardProfile,
  writeScopedSite,
} from './nodeWizard.js';

// One state that is valid in every step, so a test can vary one field at a time.
function filled(change = {}) {
  const state = blankState();
  Object.assign(state, { siteId: 'site-1', name: 'gpu-1', gatewayId: 'gw-1' });
  return Object.assign(state, change);
}

const GATEWAYS = [
  { id: 'hub', name: 'hub', node_id: null, site_id: null, overlay_ip: '10.90.0.1', overlay_cidr: '10.90.0.0/24', wg_public_key: 'HUBKEY=', wg_listen_port: 51821 },
  { id: 'gw-1', name: 'berlin', node_id: 'n-gw', site_id: 'site-1', overlay_ip: '10.20.0.1', overlay_cidr: '10.20.0.0/24', wg_public_key: 'GWKEY=', wg_listen_port: 51821, public_endpoint: 'gw.example.com' },
  { id: 'gw-2', name: 'zurich', node_id: 'n-gw2', site_id: 'site-2', overlay_ip: '10.21.0.1', overlay_cidr: '10.21.0.0/24', wg_public_key: 'CHKEY=', wg_listen_port: 51821 },
];

test('every source asks the same questions, and only connect and rent add their own', () => {
  const expected = ['source', 'placement', 'role', 'gateway', 'connection', 'ssh', 'model', 'review'];
  assert.deepEqual(steps('script').map((s) => s.id), expected);
  assert.deepEqual(steps('connect').map((s) => s.id), ['source', 'placement', 'role', 'gateway', 'connection', 'details', 'ssh', 'model', 'review']);
  assert.deepEqual(steps('rent').map((s) => s.id), ['source', 'placement', 'role', 'gateway', 'connection', 'details', 'ssh', 'model', 'review']);
  assert.deepEqual(steps('script').map((s) => s.label), ['Source', 'Site and name', 'Role', 'Gateway', 'Connection', 'SSH path', 'Model', 'Review']);
});

test('node names follow the OpenShell limit', () => {
  assert.equal(nameProblem('gpu-07'), null);
  assert.ok(nameProblem(''));
  assert.ok(nameProblem('Bad_Name'));
  assert.ok(nameProblem('-lead'));
  assert.ok(nameProblem('a'.repeat(43)));
});

test('a LAN address is four octets or empty', () => {
  assert.equal(lanAddressProblem(''), null);
  assert.equal(lanAddressProblem('192.168.10.21'), null);
  assert.ok(lanAddressProblem('192.168.10'));
  assert.ok(lanAddressProblem('192.168.10.300'));
  assert.ok(lanAddressProblem('node.local'));
});

test('the site and the name are asked together and both needed', () => {
  const s = blankState();
  assert.ok(validate('placement', s));
  s.siteId = 'x';
  assert.ok(validate('placement', s));
  s.name = 'gpu-1';
  assert.equal(validate('placement', s), null);
});

test("the gateway step defaults to the site's gateway, then to the hub", () => {
  assert.deepEqual(gatewayChoices(GATEWAYS, 'site-1', 'sandbox').site.map((g) => g.id), ['gw-1']);
  assert.deepEqual(gatewayChoices(GATEWAYS, 'site-1', 'sandbox').others.map((g) => g.id), ['gw-2']);
  assert.equal(defaultGatewayId(GATEWAYS, 'site-1'), 'gw-1');
  assert.equal(defaultGatewayId(GATEWAYS, 'site-2'), 'gw-2');
  // No gateway stands in this site: the control plane's hub is the answer.
  assert.equal(defaultGatewayId(GATEWAYS, 'site-9'), 'hub');
  assert.equal(defaultGatewayId([], 'site-1'), '');
});

test('a gateway whose machine has not joined is still a choice, the hub is not', () => {
  const rows = [
    { id: 'hub', name: 'hub', is_hub: true, node_id: null, site_id: null },
    { id: 'gw-3', name: 'athens', node_id: null, site_id: 'site-1', overlay_ip: '10.22.0.1', node_count: 0 },
  ];
  const choices = gatewayChoices(rows, 'site-1', 'sandbox');
  assert.deepEqual(choices.hub.map((g) => g.id), ['hub']);
  assert.deepEqual(choices.site.map((g) => g.id), ['gw-3']);
  assert.deepEqual(gatewayChoices(rows, 'site-1', 'gateway').site.map((g) => g.id), ['gw-3']);
  assert.equal(defaultGatewayId(rows, 'site-1'), 'gw-3');
});

test('a gateway node chooses a real gateway that has no machine yet, never the hub', () => {
  const rows = [
    { id: 'hub', name: 'hub', is_hub: true, node_id: null, site_id: null },
    { id: 'gw-3', name: 'athens', node_id: null, site_id: 'site-1', overlay_ip: '10.22.0.1' },
    // A gateway that already runs on a machine is not a target any more.
    { id: 'gw-1', name: 'berlin', node_id: 'n-gw', site_id: 'site-1' },
  ];
  const choices = gatewayChoices(rows, 'site-1', 'gateway');
  assert.deepEqual(choices.hub, []);
  assert.deepEqual(choices.site.map((g) => g.id), ['gw-3']);
  assert.deepEqual(gatewayChoices(rows, 'site-1', 'sandbox').site.map((g) => g.id), ['gw-3', 'gw-1']);
  assert.equal(validate('gateway', filled({ role: 'gateway', gatewayId: '' })), 'Choose the gateway this machine runs.');
  assert.equal(validate('gateway', filled({ role: 'gateway', gatewayId: 'gw-3' })), null);
  assert.equal(validate('gateway', filled({ role: 'sandbox', gatewayId: '' })), null);
});

test('the connection step asks LAN or tunnel, and who dials whom', () => {
  const lan = filled({ attach: 'lan', lanAddress: '' });
  assert.equal(validate('connection', lan), null);
  assert.ok(validate('connection', filled({ attach: 'lan', lanAddress: '10.0.0.300' })));
  assert.equal(validate('connection', filled({ attach: 'wireguard', direction: 'node_dials' })), null);
  assert.equal(validate('connection', filled({ attach: 'wireguard', direction: 'gateway_dials' })), null);
  assert.ok(validate('connection', filled({ attach: 'wireguard', direction: 'gateway_dials', listenPort: '0' })));
  assert.ok(validate('connection', filled({ attach: 'nope' })));
  assert.ok(validate('ssh', filled({ sshPath: 'nope' })));
  assert.equal(validate('ssh', filled({ sshPath: 'direct' })), null);
});

test('a gateway node without a gateway is refused before anything is sent', () => {
  const s = filled({ role: 'gateway', gatewayId: '' });
  assert.deepEqual(firstProblem(s), { step: 'gateway', message: 'Choose the gateway this machine runs.' });
  s.gatewayId = 'gw-1';
  assert.equal(firstProblem(s), null);
});

test('connect still needs an address and one credential', () => {
  const s = blankState();
  s.source = 'connect';
  assert.ok(validate('details', s));
  s.connect.address = '203.0.113.5';
  assert.ok(validate('details', s));
  s.connect.password = 'pw';
  assert.equal(validate('details', s), null);
});

test('the body carries the four join fields for every source', () => {
  const base = filled({ role: 'model', sshPath: 'direct' });
  const script = bodyFor(base);
  assert.equal(script.attach, 'wireguard');
  assert.equal(script.dial_direction, 'node_dials');
  assert.equal(script.role, 'model');
  assert.equal(script.ssh_path, 'direct');
  assert.equal(script.gateway_id, 'gw-1');
  assert.equal(script.lan_address, null);
  assert.equal(script.listen_port, null);
  assert.equal(script.source.kind, 'script');
});

test('a LAN node sends its address and no direction', () => {
  const body = bodyFor(filled({ attach: 'lan', lanAddress: ' 192.168.10.21 ', direction: 'gateway_dials' }));
  assert.equal(body.attach, 'lan');
  assert.equal(body.dial_direction, null);
  assert.equal(body.lan_address, '192.168.10.21');
  assert.equal(body.listen_port, null);
});

test('a dialled node sends the port it listens on, for every source', () => {
  const dialled = filled({ attach: 'wireguard', direction: 'gateway_dials', listenPort: '51830' });
  assert.equal(bodyFor(dialled).listen_port, 51830);
  const connect = filled({
    source: 'connect',
    attach: 'wireguard',
    direction: 'gateway_dials',
    listenPort: '51830',
  });
  Object.assign(connect.connect, { address: '1.2.3.4', password: 'secret' });
  const body = bodyFor(connect);
  assert.equal(body.source.wg_port, 51830);
  assert.equal(body.source.ssh_password, 'secret');
  assert.equal(body.source.ssh_private_key, undefined);
  assert.equal(bodyFor(connect, true).source.ssh_password, '********');
});

test('the egress lock travels with every source, and a gateway exits locally', () => {
  // The lock is a join fact now, not only a connect one: it goes into the token (N1).
  const script = bodyFor(filled({ lock: 'exit_local' }));
  assert.equal(script.egress_lock, 'exit_local');
  const connect = filled({ source: 'connect', lock: 'strict' });
  Object.assign(connect.connect, { address: '1.2.3.4', password: 'secret' });
  assert.equal(bodyFor(connect).egress_lock, 'strict');
  assert.equal(bodyFor(connect).source.egress_lock, 'strict');
  // A gateway is always exit_local, whatever the radios say.
  const gateway = bodyFor(filled({ role: 'gateway', lock: 'strict' }));
  assert.equal(gateway.egress_lock, 'exit_local');
  assert.equal(validate('connection', filled({ lock: 'nowhere' })), "Choose where this node's traffic leaves.");
  assert.equal(validate('connection', filled({ lock: 'exit_local' })), null);
});

test('the review names the lock for a node and for a gateway', () => {
  const names = { site: 'Berlin', gateways: GATEWAYS };
  assert.ok(reviewLines(filled(), names).some((line) => line.includes('Egress lock: strict')));
  assert.ok(reviewLines(filled({ lock: 'exit_local' }), names).some((line) => line.includes('exit locally')));
  assert.ok(
    reviewLines(filled({ role: 'gateway' }), names).some((line) => line.includes('Egress lock: exit_local, always')),
  );
});

test('rent keeps numbers and an optional location, and carries no listen port', () => {
  const s = filled({ source: 'rent', modelKey: 'm', direction: 'gateway_dials' });
  Object.assign(s.rent, { accountId: 'a', hostType: 'cx32' });
  const b = bodyFor(s);
  assert.equal(b.source.ttl_minutes, 120);
  assert.equal(b.source.location, undefined);
  assert.equal(b.source.wg_port, undefined);
  assert.equal(b.model_key, 'm');
  assert.equal(firstProblem(s), null);
  assert.equal(joinCommand({ origin: 'https://box', state: s }), null);
});

test('the review names the gateway, the dial direction and the SSH path', () => {
  const names = { site: 'Berlin', gateways: GATEWAYS };
  const script = reviewLines(filled(), names);
  assert.ok(script.some((line) => line.includes('site Berlin')));
  assert.ok(script.some((line) => line.includes('gateway berlin')));
  assert.ok(script.some((line) => line.includes('behind NAT and needs no open port')));
  assert.ok(script.some((line) => line.includes('through the gateway')));
  assert.ok(script.some((line) => line.includes('No model')));

  const dialled = reviewLines(filled({ direction: 'gateway_dials', listenPort: '51830' }), names);
  assert.ok(dialled.some((line) => line.includes('UDP 51830') && line.includes('one UDP port open')));

  const lan = reviewLines(filled({ attach: 'lan', lanAddress: '192.168.10.21' }), names);
  assert.ok(lan.some((line) => line.includes('192.168.10.21') && line.includes('9000') && line.includes('refused')));

  const gateway = reviewLines(filled({ role: 'gateway' }), names);
  assert.ok(gateway.some((line) => line.includes('as a gateway')));
  assert.ok(gateway.some((line) => line.includes('the gateway berlin') && line.includes('runs no runner')));

  const model = reviewLines(filled({ role: 'model', modelKey: 'deepseek' }), { ...names, model: 'DeepSeek' });
  assert.ok(model.some((line) => line.includes('DeepSeek')));
});

test('the profile has an endpoint only when the node dials, a port only when it is dialled', () => {
  const names = { gateways: GATEWAYS };
  const nodeDials = wireguardProfile(filled(), names);
  assert.equal(nodeDials.gateway, 'berlin');
  assert.ok(nodeDials.text.includes('PublicKey = GWKEY='));
  assert.ok(nodeDials.text.includes('AllowedIPs = 10.20.0.1/32, 10.90.0.1/32'));
  assert.ok(nodeDials.text.includes('Endpoint = gw.example.com:51821'));
  assert.ok(nodeDials.text.includes('PersistentKeepalive = 25'));
  assert.ok(nodeDials.text.includes('PrivateKey = __NB_PRIVATE_KEY__'));
  assert.ok(!nodeDials.text.includes('ListenPort'));

  const dialled = wireguardProfile(filled({ direction: 'gateway_dials', listenPort: '51830' }), names);
  assert.ok(dialled.text.includes('ListenPort = 51830'));
  assert.ok(!dialled.text.includes('Endpoint'));
  assert.ok(!dialled.text.includes('PersistentKeepalive'));

  assert.equal(wireguardProfile(filled({ attach: 'lan' }), names), null);
});

test('the profile marks the two values nobody knows before the join', () => {
  const hub = wireguardProfile(filled({ gatewayId: 'hub' }), { gateways: GATEWAYS });
  assert.ok(hub.text.includes('PublicKey = HUBKEY='));
  // A gateway with no published endpoint leaves the endpoint line to the node's script.
  const zurich = wireguardProfile(filled({ gatewayId: 'gw-2' }), { gateways: GATEWAYS });
  assert.ok(!zurich.text.includes('Endpoint'));
  const unknown = wireguardProfile(filled(), { gateways: [] });
  assert.ok(unknown.text.includes('<the gateway public key, read at join>'));
  assert.ok(unknown.text.includes("Address = <the node's overlay address, allocated at join>/32"));
});

test('the command is the exact line, with a placeholder token before the join', () => {
  const line = joinCommand({ origin: 'https://box.example/', state: filled() });
  assert.equal(line, 'curl -fsSL "https://box.example/api/v1/join/<token>/script" | sudo bash');
  assert.equal(
    joinCommand({ origin: 'https://box.example', token: 'abc.def', state: filled() }),
    'curl -fsSL "https://box.example/api/v1/join/abc.def/script" | sudo bash',
  );
  const connect = filled({ source: 'connect' });
  Object.assign(connect.connect, { address: '203.0.113.5', sshUser: 'ubuntu', sshPort: '2222' });
  assert.equal(
    joinCommand({ origin: 'https://box.example', state: connect }),
    'ssh -p 2222 ubuntu@203.0.113.5 \'curl -fsSL "https://box.example/api/v1/join/<token>/script" | sudo bash\'',
  );
});

test('the join status list waits, then proves each step from the node', () => {
  const empty = joinStatuses({ job: { status: 'running' }, logs: [], summary: null });
  assert.deepEqual(empty.map((row) => row.id), ['token', 'tunnel', 'runner', 'hardware']);
  assert.deepEqual(empty.map((row) => row.state), ['active', 'waiting', 'waiting', 'waiting']);
  assert.equal(joinStatusesDone(empty), false);

  const running = joinStatuses({
    job: { status: 'running' },
    logs: [{ message: '{"step":"join","ok":true,"message":"joined"}' }],
    summary: { node: { status: 'online' }, tunnel: { state: 'stale' }, load: null, hardware: { known: false } },
  });
  assert.deepEqual(running.map((row) => row.state), ['done', 'active', 'active', 'active']);

  const done = joinStatuses({
    job: { status: 'completed' },
    logs: [],
    summary: { node: { status: 'online' }, tunnel: { state: 'up' }, load: { cpu_percent: 3 }, hardware: { known: true, gpus: [{}] } },
  });
  assert.deepEqual(done.map((row) => row.state), ['done', 'done', 'done', 'done']);
  assert.equal(joinStatusesDone(done), true);
});

test('a LAN node proves the runner instead of a tunnel, a gateway proves neither', () => {
  const lan = joinStatuses({
    job: { status: 'running' },
    logs: [],
    attach: 'lan',
    summary: { node: { status: 'online' }, load: { cpu_percent: 1 }, hardware: { known: true } },
  });
  assert.deepEqual(lan.map((row) => row.id), ['token', 'lan', 'runner', 'hardware']);
  assert.deepEqual(lan.map((row) => row.state), ['done', 'done', 'done', 'done']);

  const gateway = joinStatuses({
    job: { status: 'running' },
    logs: [],
    role: 'gateway',
    summary: { node: { status: 'online' }, tunnel: { state: 'up' } },
  });
  assert.deepEqual(gateway.map((row) => row.id), ['token', 'tunnel']);
  assert.deepEqual(gateway.map((row) => row.state), ['done', 'done']);
});

test('a failed job never leaves a row looking active', () => {
  const rows = joinStatuses({ job: { status: 'failed' }, logs: [], summary: null });
  assert.equal(rows[0].state, 'failed');
  assert.ok(rows.every((row) => row.state === 'failed' || row.state === 'waiting'));
});

test('a step outcome is read from the stored JSON line', () => {
  const logs = [{ message: '{"step":"provision","ok":true,"message":"rented"}' }, { message: 'plain text about join' }];
  assert.equal(stepOutcome(logs, 'provision'), 'done');
  assert.equal(stepOutcome(logs, 'join'), 'running');
  assert.equal(stepOutcome(logs, 'probe'), null);
});

test('a joined node that waits for an administrator is recognised', () => {
  assert.equal(isPendingValidation('pending_validation'), true);
  assert.equal(isPendingValidation('online'), false);
  assert.equal(isPendingValidation(undefined), false);
});

test('progress follows the log messages', () => {
  const logs = [{ message: 'step provision started' }, { message: 'step join: waiting' }];
  const out = progressStates({ status: 'running' }, logs, false);
  assert.deepEqual(out.map((s) => s.state), ['done', 'active', 'waiting', 'waiting']);
  assert.equal(out.length, 4);
  const failed = progressStates({ status: 'failed' }, logs, true);
  assert.equal(failed[1].state, 'failed');
  const ok = progressStates({ status: 'completed' }, logs, true);
  assert.ok(ok.every((s) => s.state === 'done'));
});

test('only models with an artifact can be deployed', () => {
  const out = deployableModels([{ key: 'a', artifact_ref: 'x' }, { key: 'b' }]);
  assert.deepEqual(out.map((m) => m.key), ['a']);
});

test('the site scope is remembered per data center', () => {
  const store = new Map();
  globalThis.localStorage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
  };
  try {
    assert.equal(scopeStorageKey('env-1'), 'nestbox:site-scope:env-1');
    assert.equal(readScopedSite('env-1'), '');
    writeScopedSite('env-1', 'site-9');
    assert.equal(readScopedSite('env-1'), 'site-9');
    assert.equal(readScopedSite('env-2'), '');
    writeScopedSite('env-1', '');
    assert.equal(readScopedSite('env-1'), '');
  } finally {
    delete globalThis.localStorage;
  }
});

test('the default port is the one the node package uses', () => {
  assert.equal(DEFAULT_WG_PORT, 51820);
  assert.equal(blankState().listenPort, '51820');
});
