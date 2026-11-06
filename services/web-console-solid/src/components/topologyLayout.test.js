import test from 'node:test';
import assert from 'node:assert/strict';
import { DEFAULTS, layout, edgePath, thickness, fit, zoomAt, toneOf, fromCluster, fromStack, fromNetwork, NETWORK_LAYERS, bytesLabel, ageLabel, tunnelLabel } from './topologyLayout.js';

const node = (id, layer, label = id) => ({ id, layer, label });

test('two layers make two columns', () => {
  const out = layout([node('a', 'x'), node('b', 'y')], [{ from: 'a', to: 'b' }], ['x', 'y']);
  assert.equal(out.positions.get('b').x - out.positions.get('a').x, 220);
});

test('a child sits on the row of its parent', () => {
  const nodes = [node('p1', 'x', 'a'), node('p2', 'x', 'b'), node('c2', 'y'), node('c1', 'y')];
  const out = layout(nodes, [{ from: 'p1', to: 'c1' }, { from: 'p2', to: 'c2' }], ['x', 'y']);
  assert.equal(out.positions.get('c1').y, out.positions.get('p1').y);
  assert.equal(out.positions.get('c2').y, out.positions.get('p2').y);
});

test('rows in a column never overlap', () => {
  const nodes = [node('p', 'x'), node('c1', 'y', 'a'), node('c2', 'y', 'b')];
  const out = layout(nodes, [{ from: 'p', to: 'c1' }, { from: 'p', to: 'c2' }], ['x', 'y']);
  assert.ok(out.positions.get('c2').y - out.positions.get('c1').y >= 52);
});

test('fit keeps the aspect ratio and contains the drawing', () => {
  const vb = fit(1000, 300, { w: 800, h: 400 });
  assert.ok(Math.abs(vb.w / vb.h - 2) < 1e-9);
  assert.ok(vb.w >= 1000 && vb.h >= 300);
});

test('a four-layer graph keeps every card inside the fitted width', () => {
  const layers = ['data_center', 'site', 'node', 'sandbox'];
  const nodes = [
    node('dc1', 'data_center', 'Berlin'), node('dc2', 'data_center', 'default'),
    node('s1', 'site', 'Main site'), node('s2', 'site', 'No site'),
    node('n1', 'node', 'local'),
    node('b1', 'sandbox', 'claude-01'), node('b2', 'sandbox', 'claude-own'), node('b3', 'sandbox', 'desktop-01'),
  ];
  const edges = [
    { from: 'dc1', to: 's1' }, { from: 'dc2', to: 's2' },
    { from: 's1', to: 'n1' }, { from: 's2', to: 'n1' },
    { from: 'n1', to: 'b1' }, { from: 'n1', to: 'b2' }, { from: 'n1', to: 'b3' },
  ];
  const out = layout(nodes, edges, layers);
  const right = Math.max(...[...out.positions.values()].map((p) => p.x + DEFAULTS.card.w));
  assert.ok(out.width >= right, `width ${out.width} must hold the right edge ${right}`);
  for (const [id, p] of out.positions) assert.ok(p.x + DEFAULTS.card.w <= out.width, `${id} sticks out`);
  // With the home page's viewport the fitted viewBox still shows the whole last column.
  const vb = fit(out.width, out.height, { w: 720, h: 420 });
  assert.ok(vb.x + vb.w >= right);
  assert.ok(vb.x <= 0);
});

test('the column titles have their own band above the first card', () => {
  const out = layout([node('a', 'x'), node('b', 'y')], [{ from: 'a', to: 'b' }], ['x', 'y']);
  assert.ok(out.titleY < out.top, 'the title baseline sits above the first card');
  assert.ok(out.top >= out.pad + out.band, 'the cards start below the whole title band');
  assert.ok(out.positions.get('a').y >= out.top);
  assert.ok(out.height >= out.top + DEFAULTS.card.h + out.pad);
});

test('zoom keeps the point under the cursor', () => {
  const vb = { x: 0, y: 0, w: 100, h: 100 };
  const z = zoomAt(vb, 0.5, 0.25, 0.25);
  assert.equal(z.x + z.w * 0.25, 25);
});

test('thickness grows with requests and stops at 6', () => {
  assert.equal(thickness(0), 1);
  assert.ok(thickness(7) > thickness(1));
  assert.equal(thickness(1e12), 6);
});

test('an edge path starts at the right side of the first card', () => {
  assert.ok(edgePath({ x: 0, y: 0 }, { x: 220, y: 64 }).startsWith('M 176 26'));
});

test('status words fold into tones', () => {
  assert.equal(toneOf('running'), 'ok');
  assert.equal(toneOf('degraded'), 'warn');
  assert.equal(toneOf('failed'), 'bad');
  assert.equal(toneOf('whatever'), 'muted');
});

test('the cluster answer gains an egress card and a refused edge', () => {
  const out = fromCluster(
    [{ id: 'g', kind: 'gateway', name: 'gw', status: 'healthy' }, { id: 's', kind: 'sandbox', name: 'box', status: 'running' },
      { id: 'd', kind: 'destination', name: 'x.org', port: 443 }],
    [{ from: 'g', to: 's', kind: 'hosts' }, { from: 's', to: 'd', kind: 'egress', requests: 3, denied: 2 }],
  );
  assert.ok(out.nodes.some((n) => n.id === 'egress:g'));
  assert.ok(out.edges.some((e) => e.to === 'egress:g'));
  assert.equal(out.edges.find((e) => e.to === 'd').refused, true);
  assert.equal(out.nodes.find((n) => n.id === 'd').label, 'x.org:443');
});

test('the stack answer maps layer indexes to names', () => {
  const out = fromStack({
    layers: [{ index: 0, label: 'You' }, { index: 1, label: 'Sandbox' }],
    nodes: [{ id: 'a', kind: 'user', name: 'me', status: 'ok', layer: 0, state: 'x' }, { id: 'b', kind: 'sandbox', name: 'box', status: 'error', layer: 1 }],
    edges: [{ from: 'a', to: 'b', status: 'error' }],
  });
  assert.deepEqual(out.layers, ['You', 'Sandbox']);
  assert.equal(out.nodes[1].status, 'bad');
  assert.equal(out.edges[0].refused, true);
});

// --- network layer (GET /topology?layer=network, G10) ---

const networkAnswer = () => ({
  layer: 'network',
  nodes: [
    { id: 'gw:hub', kind: 'hub', name: 'hub', display_name: 'hub', role: 'hub', status: 'online', overlay_ip: '10.77.0.1', overlay_cidr: '10.77.0.0/24', site_id: null, gateway_id: 'gw:hub' },
    { id: 'gw:edge', kind: 'gateway', name: 'edge', display_name: 'edge', role: 'gateway', status: 'online', overlay_ip: '10.77.1.1', overlay_cidr: '10.77.1.0/24', site_id: 'site-1', gateway_id: 'gw:edge' },
    { id: 'node:a', kind: 'node', name: 'nbt-a', display_name: 'Build box', role: 'sandbox', status: 'up', attach: 'wireguard', overlay_ip: '10.77.0.11', gateway_id: 'gw:hub' },
    { id: 'node:b', kind: 'node', name: 'desk', display_name: 'desk', role: 'sandbox', status: 'lan', attach: 'lan', lan_address: '192.168.55.50', gateway_id: 'gw:hub' },
    { id: 'node:c', kind: 'node', name: 'edge-node', display_name: 'edge node', role: 'model', status: 'stale', attach: 'wireguard', gateway_id: 'gw:edge' },
    { id: 'client:p', kind: 'client', name: 'mat', display_name: 'mat', role: 'client', status: 'active', overlay_ip: '10.77.0.42', gateway_id: 'gw:hub' },
  ],
  edges: [
    { id: 'tunnel:gw:hub>node:a', kind: 'tunnel', from: 'gw:hub', to: 'node:a', state: 'up', direction: 'node_dials', handshake_age_seconds: 12, rx_bytes: 2048, tx_bytes: 1024, endpoint: '198.51.100.7:51820' },
    { id: 'lan:gw:hub>node:b', kind: 'lan', from: 'gw:hub', to: 'node:b', lan_address: '192.168.55.50' },
    { id: 'tunnel:gw:edge>node:c', kind: 'tunnel', from: 'gw:edge', to: 'node:c', state: 'down', direction: 'gateway_dials', handshake_age_seconds: 90000, rx_bytes: 0, tx_bytes: 0 },
    { id: 'tunnel:gw:hub>gw:edge', kind: 'tunnel', from: 'gw:hub', to: 'gw:edge', state: 'up', direction: 'node_dials', handshake_age_seconds: 4, rx_bytes: 3145728, tx_bytes: 0 },
    { id: 'peer:gw:hub>client:p', kind: 'peer', from: 'gw:hub', to: 'client:p', state: 'active' },
  ],
  client_peers: [{ id: 'p', gateway_id: 'gw:hub', name: 'mat', overlay_ip: '10.77.0.42', state: 'active' }],
  summary: { gateways: 2, hubs: 1, nodes: 3, lan_nodes: 1, client_peers: 1, active_client_peers: 1, tunnels_up: 2, tunnels_stale: 1, tunnels_down: 1, tunnels_unknown: 0 },
});

test('fromNetwork makes one card per card and keeps the layer order', () => {
  const graph = fromNetwork(networkAnswer());
  assert.deepEqual(graph.layers, NETWORK_LAYERS);
  assert.equal(graph.nodes.length, 6);
  assert.equal(graph.nodes.find((n) => n.id === 'node:a').layer, 'node');
  assert.equal(graph.nodes.find((n) => n.id === 'gw:edge').layer, 'gateway');
  assert.equal(graph.nodes.find((n) => n.id === 'client:p').layer, 'client');
  assert.equal(graph.nodes.find((n) => n.id === 'node:a').label, 'Build box');
  assert.equal(graph.nodes.find((n) => n.id === 'node:a').meta.overlay, '10.77.0.11');
  // The link's numbers travel on the card, where the side panel shows them as facts.
  assert.equal(graph.nodes.find((n) => n.id === 'node:a').meta.tunnel, 'up · 12 s · 3.1 kB');
  assert.equal(graph.nodes.find((n) => n.id === 'gw:edge').meta.tunnel, 'up · 4 s · 3.1 MB');
  // Placed: every card of every layer has a position.
  const placed = layout(graph.nodes, graph.edges, graph.layers);
  assert.equal(placed.positions.size, 6);
});

test('a LAN edge is not refused and has no traffic width', () => {
  const graph = fromNetwork(networkAnswer());
  const lan = graph.edges.find((edge) => edge.kind === 'lan');
  assert.equal(lan.refused, false);
  assert.equal(lan.requests, 0);
  assert.equal(lan.label, 'LAN');
});

test('a down tunnel and a revoked profile are drawn refused, a stale one is not', () => {
  const graph = fromNetwork(networkAnswer());
  assert.equal(graph.edges.find((edge) => edge.to === 'node:c').refused, true);
  const revoked = fromNetwork({
    ...networkAnswer(),
    edges: [{ id: 'peer:gw:hub>client:p', kind: 'peer', from: 'gw:hub', to: 'client:p', state: 'revoked' }],
  });
  assert.equal(revoked.edges[0].refused, true);
  const stale = fromNetwork({
    nodes: [],
    edges: [{ id: 't', kind: 'tunnel', from: 'a', to: 'b', state: 'stale', handshake_age_seconds: 1200, rx_bytes: 0, tx_bytes: 0 }],
  });
  assert.equal(stale.edges[0].refused, false);
});

test('bytes and handshake ages read like a person wrote them', () => {
  assert.equal(bytesLabel(0), '0 B');
  assert.equal(bytesLabel(948), '948 B');
  assert.equal(bytesLabel(12_400), '12.4 kB');
  assert.equal(bytesLabel(3_145_728), '3.1 MB');
  assert.equal(ageLabel(12), '12 s');
  assert.equal(ageLabel(240), '4 min');
  assert.equal(ageLabel(7200), '2 h');
  assert.equal(ageLabel(null), null);
  assert.equal(tunnelLabel({ kind: 'tunnel', state: 'up', handshake_age_seconds: 12, rx_bytes: 2048, tx_bytes: 1024 }), 'up · 12 s · 3.1 kB');
});

test('200 network cards lay out in time (measurement printed)', () => {
  // One hub, five gateways, 194 nodes: 200 cards and the 199 edges between them — the size
  // at which a picture has to stay usable, and the number the package's report names.
  const nodes = [{ id: 'gw:hub', kind: 'hub', name: 'hub', display_name: 'hub', role: 'hub', status: 'online', overlay_ip: '10.77.0.1', gateway_id: 'gw:hub' }];
  const edges = [];
  for (let g = 0; g < 5; g += 1) {
    const gateway = `gw:g${g}`;
    nodes.push({ id: gateway, kind: 'gateway', name: `g${g}`, display_name: `g${g}`, role: 'gateway', status: 'online', overlay_ip: `10.77.${g + 1}.1`, gateway_id: gateway });
    edges.push({ id: `tunnel:gw:hub>${gateway}`, kind: 'tunnel', from: 'gw:hub', to: gateway, state: 'up', handshake_age_seconds: 10, rx_bytes: 4096, tx_bytes: 4096 });
  }
  for (let i = 0; i < 194; i += 1) {
    const id = `node:n${i}`;
    const gateway = `gw:g${i % 5}`;
    nodes.push({ id, kind: 'node', name: `n${i}`, display_name: `n${i}`, role: 'sandbox', status: i % 11 === 0 ? 'stale' : 'up', attach: 'wireguard', overlay_ip: `10.77.${(i % 5) + 1}.${10 + (i % 200)}`, gateway_id: gateway });
    edges.push({ id: `tunnel:${gateway}>${id}`, kind: 'tunnel', from: gateway, to: id, state: i % 11 === 0 ? 'stale' : 'up', handshake_age_seconds: 30, rx_bytes: 1024 * i, tx_bytes: 2048 * i });
  }
  const answer = { layer: 'network', nodes, edges, client_peers: [], summary: {} };
  assert.equal(nodes.length, 200);
  assert.equal(edges.length, 199);

  const runs = [];
  for (let round = 0; round < 20; round += 1) {
    const started = performance.now();
    const graph = fromNetwork(answer);
    const placed = layout(graph.nodes, graph.edges, graph.layers);
    runs.push(performance.now() - started);
    assert.equal(placed.positions.size, 200);
  }
  const average = runs.reduce((sum, ms) => sum + ms, 0) / runs.length;
  const worst = Math.max(...runs);
  console.log(`network layer: 200 cards, 199 edges — layout + mapping ${average.toFixed(2)} ms average, ${worst.toFixed(2)} ms worst of 20`);
  // Generous on purpose: this is a regression guard, not a benchmark. A browser spends its
  // time in SVG painting, which this measurement does not include.
  assert.ok(average < 100, `200 cards took ${average.toFixed(2)} ms to lay out`);
});
