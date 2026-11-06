// The gateway logic without a DOM: list cells, peer rows, wizard checks, the one-liner.

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  ageText,
  asRows,
  blankDraft,
  bodyFor,
  endpointProblem,
  endpointText,
  firstProblem,
  isHub,
  isIpv4Cidr,
  isNotBuilt,
  joinCommand,
  lanProblem,
  nameProblem,
  nodeCount,
  notBuiltText,
  overlayText,
  parseLanCidrs,
  peerRows,
  peerState,
  peerTone,
  peerTunnels,
  portMaps,
  portProblem,
  reviewLines,
  siteText,
  stateTone,
  statusTone,
  transferSummary,
  transferText,
  tunnelSummary,
  validateStep,
} from './gatewayModel.js';

function hub(overrides = {}) {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    environment_id: '22222222-2222-4222-8222-222222222222',
    site_id: null,
    node_id: null,
    name: 'hub',
    overlay_cidr: '10.77.0.0/24',
    overlay_ip: '10.77.0.1',
    wg_public_key: null,
    wg_listen_port: 51821,
    public_endpoint: null,
    lan_cidrs: [],
    status: 'unknown',
    last_seen_at: null,
    created_at: '2026-11-06T10:00:00Z',
    ...overrides,
  };
}

function gateway(overrides = {}) {
  return {
    ...hub(),
    id: '33333333-3333-4333-8333-333333333333',
    site_id: '44444444-4444-4444-8444-444444444444',
    node_id: '55555555-5555-4555-8555-555555555555',
    name: 'berlin',
    overlay_cidr: '10.77.7.0/24',
    overlay_ip: '10.77.7.1',
    wg_public_key: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
    public_endpoint: 'gw.example.com',
    lan_cidrs: ['192.168.10.0/24'],
    status: 'online',
    ...overrides,
  };
}

function tunnel(overrides = {}) {
  return {
    node_id: '66666666-6666-4666-8666-666666666666',
    node_name: 'node-a',
    state: 'up',
    handshake_age_seconds: 12,
    rx_bytes: 1024,
    tx_bytes: 2048,
    endpoint: '203.0.113.7:51820',
    ...overrides,
  };
}

const SITES = { '44444444-4444-4444-8444-444444444444': { id: '44444444-4444-4444-8444-444444444444', name: 'Berlin' } };

test('a status maps to one badge tone and never to a new colour', () => {
  assert.equal(statusTone('online'), 'ok');
  assert.equal(statusTone('degraded'), 'warn');
  assert.equal(statusTone('offline'), 'bad');
  assert.equal(statusTone('unknown'), 'muted');
  assert.equal(statusTone(undefined), 'muted');
});

test('a tunnel state word maps to the same four tones', () => {
  assert.equal(stateTone('up'), 'ok');
  assert.equal(stateTone('stale'), 'warn');
  assert.equal(stateTone('down'), 'bad');
  assert.equal(stateTone('elsewhere'), 'muted');
});

test('a collection answer is read as a list', () => {
  assert.deepEqual(asRows({ items: [1, 2] }), [1, 2]);
  assert.deepEqual(asRows([3]), [3]);
  assert.deepEqual(asRows(null), []);
});

test('the hub is the row without a node', () => {
  assert.equal(isHub(hub()), true);
  assert.equal(isHub(gateway()), false);
  assert.equal(isHub(null), true);
});

test('an age reads in the units a person says', () => {
  assert.equal(ageText(12), '12 s');
  assert.equal(ageText(4 * 60), '4 min');
  assert.equal(ageText(3600 + 5 * 60), '1 h 05 min');
  assert.equal(ageText(2 * 86400), '2 d');
  assert.equal(ageText(null), '');
  assert.equal(ageText(-3), '0 s');
});

test('a byte count reads in binary units', () => {
  assert.equal(transferText(0), '0 B');
  assert.equal(transferText(512), '512 B');
  assert.equal(transferText(1024), '1 KiB');
  assert.equal(transferText(1024 * 1024 * 1.2), '1.2 MiB');
  assert.equal(transferText(1024 ** 3), '1 GiB');
  assert.equal(transferText(null), '');
  assert.equal(transferText(-1), '');
});

test('an endpoint is host and port, or says why it has none', () => {
  assert.equal(endpointText(gateway()), 'gw.example.com:51821');
  assert.equal(endpointText(gateway({ public_endpoint: null })), 'inward only');
  assert.equal(endpointText(hub({ public_endpoint: null })), 'not stored for the hub');
  assert.equal(endpointText(gateway({ public_endpoint: 'gw.example.com', wg_listen_port: 51900 })), 'gw.example.com:51900');
});

test('the overlay reads as address and network', () => {
  assert.equal(overlayText(gateway()), '10.77.7.1 / 10.77.7.0/24');
  assert.equal(overlayText({ overlay_ip: '', overlay_cidr: '' }), 'not allocated');
});

test('a site is named when the list has it, and the hub is not a site', () => {
  assert.equal(siteText(gateway(), SITES), 'Berlin');
  assert.equal(siteText(gateway({ site_id: 'gone' }), SITES), 'unknown site');
  assert.equal(siteText(gateway({ site_id: null }), SITES), 'no site');
  assert.equal(siteText(hub(), SITES), 'hub (no site)');
});

test('a node count is the answer, and null when nobody counted', () => {
  assert.equal(nodeCount({ node_count: 3 }), 3);
  assert.equal(nodeCount({ nodes: [{}, {}] }), 2);
  assert.equal(nodeCount({ peers: [{ kind: 'node' }, { kind: 'client' }] }), 1);
  assert.equal(nodeCount({}), null);
  assert.equal(nodeCount(null), null);
});

test('the tunnel cell of the hub covers every peer it holds', () => {
  const summary = tunnelSummary(hub(), [
    tunnel({ handshake_age_seconds: 40 }),
    tunnel({ node_id: 'b', handshake_age_seconds: 12 }),
  ]);
  assert.equal(summary.text, '12 s ago · 2 peers');
  assert.equal(tunnelSummary(hub(), []).text, 'no peers yet');
});

test("a gateway's tunnel cell is its own uplink", () => {
  const gw = gateway();
  const summary = tunnelSummary(gw, [tunnel({ node_id: gw.node_id, handshake_age_seconds: 90 })]);
  assert.equal(summary.text, '1 min ago');
  assert.equal(tunnelSummary(gw, []).text, 'not reported');
  const own = tunnelSummary(gateway({ tunnel: { handshake_age_seconds: 5, state: 'up' } }), []);
  assert.equal(own.text, '5 s ago');
});

test('the transfer cell sums what the row covers', () => {
  assert.equal(transferSummary(hub(), [tunnel()]).text, '3 KiB');
  const gw = gateway();
  assert.equal(transferSummary(gw, [tunnel({ node_id: gw.node_id, rx_bytes: 1024, tx_bytes: 1024 })]).text, '2 KiB');
  assert.equal(transferSummary(gw, []).text, '');
});

test('a client profile is revoked, expired or active', () => {
  const now = Date.parse('2026-11-06T12:00:00Z');
  assert.equal(peerState({ expires_at: '2026-12-01T00:00:00Z' }, now), 'active');
  assert.equal(peerState({ expires_at: '2026-11-01T00:00:00Z' }, now), 'expired');
  assert.equal(peerState({ expires_at: '2026-12-01T00:00:00Z', revoked_at: '2026-11-02T00:00:00Z' }, now), 'revoked');
  assert.equal(peerTone('active'), 'ok');
  assert.equal(peerTone('expired'), 'warn');
  assert.equal(peerTone('revoked'), 'bad');
});

test('the hub lists its node peers from the tunnel answer', () => {
  const rows = peerRows(hub(), [tunnel(), tunnel({ node_id: 'b', node_name: 'node-b', state: 'stale' })]);
  assert.equal(rows.length, 2);  assert.deepEqual(rows[0], {
    key: 'node-66666666-6666-4666-8666-666666666666',
    name: 'node-a',
    kind: 'node',
    endpoint: '203.0.113.7:51820',
    allowed: '',
    state: 'up',
    age: 12,
    rx: 1024,
    tx: 2048,
  });
  assert.equal(rows[1].state, 'stale');
});

test('a gateway lists its uplink, its reported peers and its client profiles', () => {
  const gw = gateway({
    peers: [{ id: 'p1', name: 'node-lan', kind: 'node', overlay_ip: '10.77.7.5', state: 'up', allowed_ips: '10.77.7.5/32' }],
  });
  const rows = peerRows(
    gw,
    [tunnel({ node_id: gw.node_id, state: 'up', handshake_age_seconds: 30 })],
    [
      { id: 'c1', name: 'Laptop', overlay_ip: '10.77.7.9', expires_at: '2027-01-01T00:00:00Z', revoked_at: null },
      { id: 'c2', name: 'Old', overlay_ip: '10.77.7.10', expires_at: '2026-01-01T00:00:00Z', revoked_at: null },
    ],
  );
  assert.equal(rows[0].kind, 'uplink');
  assert.equal(rows[0].name, 'hub');
  assert.equal(rows[0].allowed, '10.77.0.1/32');
  assert.equal(rows[0].state, 'up');
  assert.equal(rows[1].name, 'node-lan');
  assert.equal(rows[1].allowed, '10.77.7.5/32');
  assert.equal(rows[2].kind, 'client');
  assert.equal(rows[2].state, 'active');
  assert.equal(rows[2].allowed, '10.77.7.9/32');
  assert.equal(rows[3].state, 'expired');
  assert.equal(rows[3].allowed, '10.77.7.10/32');
});

test('a gateway without a peer report still has its uplink row', () => {
  const rows = peerRows(gateway(), []);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].name, 'hub');
  assert.equal(rows[0].state, 'unknown');
});

test('the control plane host is not its own peer', () => {
  const local = { node_id: 'local-id', node_name: 'local', state: 'unknown', handshake_age_seconds: null, rx_bytes: 0, tx_bytes: 0 };
  const remote = tunnel();
  assert.deepEqual(peerTunnels([local, remote], [{ id: 'local-id', is_local: true }]), [remote]);
  // Without the node list the rows are left alone rather than guessed away.
  assert.equal(peerTunnels([local, remote], []).length, 2);
  assert.equal(peerTunnels([local, remote], [{ id: 'local-id', is_local: false }]).length, 2);
});

test('port maps are shown when the gateway carries them', () => {
  assert.deepEqual(portMaps({}), []);
  const maps = portMaps({ port_maps: [{ public_port: 2222, protocol: 'tcp', node_name: 'node-a', purpose: 'SSH' }] });
  assert.deepEqual(maps, [{ key: 'map-0', publicPort: 2222, protocol: 'tcp', target: 'node-a', purpose: 'SSH' }]);
});

test('a name is the slug the API accepts', () => {
  for (const good of ['berlin', 'gw-1', 'a1']) assert.equal(nameProblem(good), null, good);
  for (const bad of ['', 'Berlin', '-gw', 'gw-', 'gw_1', 'a b', 'x'.repeat(64)]) {
    assert.ok(nameProblem(bad), bad);
  }
});

test('an endpoint is a bare host, and empty is allowed', () => {
  assert.equal(endpointProblem(''), null);
  assert.equal(endpointProblem('203.0.113.7'), null);
  assert.equal(endpointProblem('gw.example.com'), null);
  assert.ok(endpointProblem('https://gw.example.com'));
  assert.ok(endpointProblem('gw.example.com:51821'));
  assert.ok(endpointProblem('gw example'));
});

test('a port is a number in range', () => {
  assert.equal(portProblem('51821'), null);
  assert.equal(portProblem(51821), null);
  for (const bad of ['', '0', '65536', 'abc', '-1', '1.5']) assert.ok(portProblem(bad), bad);
});

test('a LAN entry has to be an IPv4 CIDR', () => {
  assert.equal(isIpv4Cidr('192.168.10.0/24'), true);
  assert.equal(isIpv4Cidr('10.0.0.0/8'), true);
  assert.equal(isIpv4Cidr('10.0.0.1'), false);
  assert.equal(isIpv4Cidr('10.0.0.0/33'), false);
  assert.equal(isIpv4Cidr('10.0.0.256/24'), false);
  assert.equal(isIpv4Cidr(''), false);
  assert.deepEqual(parseLanCidrs('192.168.10.0/24, 10.0.0.0/8\n172.16.0.0/12'), ['192.168.10.0/24', '10.0.0.0/8', '172.16.0.0/12']);
  assert.equal(lanProblem('192.168.10.0/24'), null);
  assert.ok(lanProblem('192.168.10.0'));
});

test('the wizard refuses a step until its fields are usable', () => {
  const draft = blankDraft();
  assert.equal(validateStep('where', draft, []), null);
  assert.equal(validateStep('name', draft, [{}]), 'Enter a gateway name.');
  draft.name = 'berlin';
  assert.equal(validateStep('name', draft, [{}]), 'Choose a site.');
  assert.equal(validateStep('name', draft, []), 'This data center has no site yet. Create one before adding a gateway.');
  draft.siteId = '44444444-4444-4444-8444-444444444444';
  assert.equal(validateStep('name', draft, [{}]), null);
  assert.equal(validateStep('network', draft, []), null);
  draft.port = '0';
  assert.equal(validateStep('network', draft, []), 'The port must be 1 to 65535.');
  draft.port = '51821';
  draft.lanCidrs = '192.168.10.0';
  assert.ok(validateStep('network', draft, []).startsWith('Not a CIDR:'));
});

test('connect-by-IP asks for the machine before it can continue', () => {
  const draft = blankDraft();
  draft.where = 'connect';
  assert.equal(validateStep('where', draft, []), 'Enter the machine address.');
  draft.address = '203.0.113.7';
  assert.equal(validateStep('where', draft, []), null);
});

test('the first problem names the step it is on', () => {
  const draft = blankDraft();
  draft.name = 'berlin';
  assert.deepEqual(firstProblem(draft, [{}]), { step: 'name', message: 'Choose a site.' });
  draft.siteId = '44444444-4444-4444-8444-444444444444';
  assert.equal(firstProblem(draft, [{}]), null);
});

test('the request body leaves the /24 to the server', () => {
  const draft = {
    ...blankDraft(),
    name: ' berlin ',
    siteId: '44444444-4444-4444-8444-444444444444',
    endpoint: ' gw.example.com ',
    port: '51821',
    lanCidrs: '192.168.10.0/24, 10.0.0.0/8',
  };
  assert.deepEqual(bodyFor(draft), {
    name: 'berlin',
    site_id: '44444444-4444-4444-8444-444444444444',
    public_endpoint: 'gw.example.com',
    wg_listen_port: 51821,
    lan_cidrs: ['192.168.10.0/24', '10.0.0.0/8'],
  });
  assert.equal('overlay_cidr' in bodyFor(draft), false);
  const bare = bodyFor({ ...blankDraft(), name: 'x' });
  assert.equal(bare.public_endpoint, null);
  assert.equal(bare.site_id, null);
  assert.deepEqual(bare.lan_cidrs, []);
});

test('the one-liner is the join script with the token, never a made-up one', () => {
  assert.equal(
    joinCommand({ origin: 'http://192.168.55.50:8080', token: 'abc123', where: 'script' }),
    'curl -fsSL "http://192.168.55.50:8080/api/v1/join/abc123/script" | sudo bash',
  );
  assert.equal(
    joinCommand({ origin: 'http://192.168.55.50:8080/' }),
    'curl -fsSL "http://192.168.55.50:8080/api/v1/join/<token>/script" | sudo bash',
  );
  assert.equal(
    joinCommand({ origin: 'http://box', where: 'connect', address: '203.0.113.7', sshUser: 'nestbox' }),
    'ssh nestbox@203.0.113.7 \'curl -fsSL "http://box/api/v1/join/<token>/script" | sudo bash\'',
  );
});

test('the review says what happens, in order', () => {
  const draft = {
    ...blankDraft(),
    name: 'berlin',
    siteId: 's1',
    endpoint: 'gw.example.com',
    lanCidrs: '192.168.10.0/24',
  };
  const lines = reviewLines(draft, 'Berlin');
  assert.equal(lines[0], 'Create gateway berlin in site Berlin.');
  assert.ok(lines[1].includes('one /24'));
  assert.ok(lines[3].includes('gw.example.com:51821'));
  assert.ok(lines[4].includes('192.168.10.0/24'));
  const noEndpoint = reviewLines({ ...draft, endpoint: '', lanCidrs: '' }, 'Berlin');
  assert.ok(noEndpoint[3].includes('No public endpoint'));
  assert.ok(noEndpoint[4].includes('No LAN'));
});

test('a 501 is "not built yet", not a save', () => {
  assert.equal(isNotBuilt({ status: 501, code: 'server.not_implemented' }), true);
  assert.equal(isNotBuilt({ status: 500, code: 'server.not_implemented' }), true);
  assert.equal(isNotBuilt({ status: 501 }), true);
  assert.equal(isNotBuilt({ status: 422, code: 'validation.failed' }), false);
  assert.equal(isNotBuilt({ status: 422, code: 'request.failed' }), true);
  assert.equal(isNotBuilt({ status: 422 }), true);
  assert.equal(isNotBuilt(null), false);
  assert.ok(notBuiltText().includes('nothing was saved'));
});
