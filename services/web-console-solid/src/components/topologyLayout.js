// Pure layout for TopologyCanvas: where each card goes, how an edge curves, how to fit the view.
// No JSX, no Solid: tested with `node --test topologyLayout.test.js`.

// The defaults of contract F16: column pitch, row pitch and card size, in SVG units.
export const DEFAULTS = { colGap: 220, rowGap: 64, card: { w: 176, h: 52 } };

// Space around the drawing, and the band that holds the layer titles above the first row.
// The cards start below the whole band plus a little air, so a title can never sit on a card.
const PAD = 24;
const TITLE_BAND = 20;
const TITLE_GAP = 8;

// Put every node in the column of its layer and order the rows.
//
// The first column is sorted by label. Every later column is placed by a barycenter pass:
// a node sits at the mean row of the nodes that point to it from earlier columns, and nodes
// without such a parent go below the others, sorted by label. Rows never overlap.
export function layout(nodes, edges, layers, options = {}) {
  const colGap = options.colGap ?? DEFAULTS.colGap;
  const rowGap = options.rowGap ?? DEFAULTS.rowGap;
  const card = options.card ?? DEFAULTS.card;
  const positions = new Map();
  const column = new Map(layers.map((name, index) => [name, index]));
  const byColumn = layers.map(() => []);
  for (const node of nodes || []) {
    if (column.has(node.layer)) byColumn[column.get(node.layer)].push(node);
  }
  const columnOf = new Map();
  byColumn.forEach((list, index) => list.forEach((node) => columnOf.set(node.id, index)));
  const parents = new Map();
  for (const edge of edges || []) {
    const from = columnOf.get(edge.from);
    const to = columnOf.get(edge.to);
    if (from === undefined || to === undefined || from >= to) continue;
    if (!parents.has(edge.to)) parents.set(edge.to, []);
    parents.get(edge.to).push(edge.from);
  }
  const byLabel = (a, b) => String(a.label ?? a.id).localeCompare(String(b.label ?? b.id));
  const top = PAD + TITLE_BAND + TITLE_GAP;
  const titleY = PAD + TITLE_BAND - 6;
  let rows = 0;
  byColumn.forEach((list, index) => {
    const wanted = new Map();
    for (const node of list) {
      const ys = (parents.get(node.id) || []).map((id) => positions.get(id)?.y).filter((y) => y !== undefined);
      wanted.set(node.id, ys.length ? ys.reduce((sum, y) => sum + y, 0) / ys.length : null);
    }
    list.sort((a, b) => {
      const ya = wanted.get(a.id);
      const yb = wanted.get(b.id);
      if (ya === null && yb === null) return byLabel(a, b);
      if (ya === null) return 1;
      if (yb === null) return -1;
      return ya - yb || byLabel(a, b);
    });
    const step = card.h + (rowGap - card.h > 8 ? rowGap - card.h : 12);
    let previous = null;
    for (const node of list) {
      const wish = wanted.get(node.id);
      let y = wish === null ? (previous === null ? top : previous + step) : Math.max(wish, previous === null ? top : previous + step);
      if (y < top) y = top;
      positions.set(node.id, { x: PAD + index * colGap, y });
      previous = y;
    }
    rows = Math.max(rows, previous === null ? 0 : previous + card.h);
  });
  // The frame must hold every card the layout produced, whatever the column count says.
  let width = PAD * 2 + Math.max(0, layers.length - 1) * colGap + card.w;
  for (const { x } of positions.values()) width = Math.max(width, x + card.w + PAD);
  const height = rows + PAD;
  return {
    positions,
    width,
    height: Math.max(height, top + card.h + PAD),
    top,
    pad: PAD,
    titleY,
    band: TITLE_BAND,
  };
}

// A cubic bezier from the right middle of card `a` to the left middle of card `b`
// (the other way round when `b` lies to the left of `a`).
export function edgePath(a, b, card = DEFAULTS.card) {
  const back = b.x < a.x;
  const x1 = back ? a.x : a.x + card.w;
  const x2 = back ? b.x + card.w : b.x;
  const y1 = a.y + card.h / 2;
  const y2 = b.y + card.h / 2;
  const mid = (x1 + x2) / 2;
  return `M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2} ${y2}`;
}

// Stroke width of an edge from its request count: 1 for none, at most 6.
export function thickness(requests) {
  return Math.min(6, 1 + Math.log2(1 + Math.max(0, Number(requests) || 0)));
}

// The viewBox that shows the whole drawing centred, with the viewport's aspect ratio.
export function fit(width, height, viewport) {
  const aspect = viewport.w > 0 && viewport.h > 0 ? viewport.w / viewport.h : 1;
  let w = Math.max(width, 1);
  let h = w / aspect;
  if (h < height) {
    h = Math.max(height, 1);
    w = h * aspect;
  }
  return { x: (width - w) / 2, y: (height - h) / 2, w, h };
}

// Zoom a viewBox by `factor` (above 1 shows more) around the point (px, py) given as
// fractions 0..1 of the viewport, so the point under the cursor stays under the cursor.
export function zoomAt(vb, factor, px = 0.5, py = 0.5) {
  const w = vb.w * factor;
  const h = vb.h * factor;
  return { x: vb.x + (vb.w - w) * px, y: vb.y + (vb.h - h) * py, w, h };
}

// The status words every host may use, folded into the four tones of the canvas.
export function toneOf(status) {
  const value = String(status ?? '').toLowerCase();
  if (['ok', 'running', 'healthy', 'online', 'up', 'reachable', 'installed', 'allowed', 'active'].includes(value)) return 'ok';
  if (['warn', 'degraded', 'starting', 'provisioning', 'pending', 'attention', 'stale', 'expired'].includes(value)) return 'warn';
  if (['bad', 'error', 'failed', 'unhealthy', 'offline', 'blocked', 'refused', 'down', 'unreachable'].includes(value)) return 'bad';
  return 'muted';
}

// Map the cluster answer (supervisors, gateways, sandboxes, destinations; edges `hosts` and
// `egress`) to the nodes and edges of contract C15. One derived "policy → internet" card per
// gateway is added, as the old graph did, so the path sandbox → gateway egress stays visible.
export function fromCluster(nodes, edges) {
  const out = [];
  const gateways = [];
  for (const node of nodes || []) {
    const label = node.kind === 'destination' && node.port ? `${node.name}:${node.port}` : node.name;
    const meta = {};
    if (node.node_name) meta.node = node.node_name;
    if (node.port) meta.port = node.port;
    if (node.protocol) meta.protocol = node.protocol;
    if (node.drifted) meta.drift = 'config drift';
    if (node.kind === 'gateway') gateways.push(node);
    out.push({
      id: node.id,
      kind: node.kind,
      label,
      status: node.drifted && toneOf(node.status) === 'ok' ? 'warn' : node.status,
      layer: node.kind,
      meta,
      source: node,
    });
  }
  for (const gateway of gateways) {
    out.push({
      id: `egress:${gateway.id}`,
      kind: 'egress',
      label: 'policy → internet',
      status: gateway.drifted ? 'degraded' : gateway.status,
      layer: 'egress',
      meta: {},
    });
  }
  const gatewayOf = new Map();
  const drawn = [];
  for (const edge of edges || []) {
    if (edge.kind === 'hosts') gatewayOf.set(edge.to, edge.from);
    const refused = Boolean(edge.blocked) || (edge.denied || 0) > 0;
    drawn.push({
      from: edge.from,
      to: edge.to,
      requests: edge.requests || 0,
      refused,
      label: edge.kind === 'egress' ? `${edge.requests || 0} req · ${edge.denied || 0} blocked` : undefined,
    });
  }
  for (const node of nodes || []) {
    const gateway = gatewayOf.get(node.id);
    if (node.kind === 'sandbox' && gateway) drawn.push({ from: node.id, to: `egress:${gateway}`, requests: 0, refused: false });
  }
  return { nodes: out, edges: drawn };
}

// Map the stack-topology answer (layers `{index,label}`, nodes with `layer` index, edges with
// a `status`) to C15. Layer names are the server's labels; an `error` edge is drawn refused.
export function fromStack(topology) {
  const layers = [...(topology?.layers || [])].sort((a, b) => a.index - b.index);
  const nameOf = new Map(layers.map((layer) => [layer.index, layer.label]));
  const used = new Set((topology?.nodes || []).map((node) => node.layer));
  const names = layers.filter((layer) => used.has(layer.index)).map((layer) => layer.label);
  const nodes = (topology?.nodes || []).map((node) => ({
    id: node.id,
    kind: node.kind,
    label: node.name,
    status: node.status === 'error' ? 'bad' : node.status === 'idle' || node.status === 'absent' ? 'muted' : node.status,
    layer: nameOf.get(node.layer),
    meta: { state: node.state },
    source: node,
  }));
  const edges = (topology?.edges || []).map((edge) => ({
    from: edge.from,
    to: edge.to,
    requests: edge.requests || 0,
    refused: edge.status === 'error' || (edge.denied || 0) > 0,
    label: edge.label,
  }));
  return { nodes, edges, layers: names };
}

// The layers of the network map, left to right: the hub, the gateways behind it, the nodes
// they hub, and the people who dial in with a personal profile.
export const NETWORK_LAYERS = ['hub', 'gateway', 'node', 'client'];

// Bytes as a person reads them: `948 B`, `12.4 kB`, `3.1 MB`, `1.2 GB`. Powers of 1000, the
// unit `wg show` and every interface counter use.
export function bytesLabel(bytes) {
  const value = Math.max(0, Number(bytes) || 0);
  if (value < 1000) return `${Math.round(value)} B`;
  const units = ['kB', 'MB', 'GB', 'TB'];
  let scaled = value;
  let unit = units[0];
  for (const next of units) {
    scaled /= 1000;
    unit = next;
    if (scaled < 1000) break;
  }
  return `${scaled.toFixed(scaled < 100 ? 1 : 0)} ${unit}`;
}

// A handshake age as a person reads it; `null` when nobody reported a handshake.
export function ageLabel(seconds) {
  if (seconds === null || seconds === undefined || seconds === '') return null;
  const value = Number(seconds);
  if (!Number.isFinite(value) || value < 0) return null;
  if (value < 60) return `${Math.round(value)} s`;
  if (value < 3600) return `${Math.round(value / 60)} min`;
  if (value < 86400) return `${Math.round(value / 3600)} h`;
  return `${Math.round(value / 86400)} d`;
}

// What one network edge is doing: state, handshake age and the bytes it carried. A LAN edge
// has no tunnel, and a profile has no bytes; each says only what is true for it.
export function tunnelLabel(edge) {
  if (!edge) return '';
  if (edge.kind === 'lan') return 'LAN';
  if (edge.kind === 'peer') return edge.state || 'profile';
  const parts = [];
  if (edge.state) parts.push(edge.state);
  const age = ageLabel(edge.handshake_age_seconds);
  if (age) parts.push(age);
  const bytes = (Number(edge.rx_bytes) || 0) + (Number(edge.tx_bytes) || 0);
  if (bytes > 0) parts.push(bytesLabel(bytes));
  return parts.join(' · ');
}

// Map the network layer answer (`GET /topology?layer=network`) to contract C15.
//
// A gateway that runs on a node is the gateway card, not a second node card: the server
// already leaves that node out, so the map shows one thing per machine. A tunnel that is
// down, a gateway that is offline and a profile that was revoked are drawn as refused, which
// is the red line of the design system; stale is attention, not failure.
export function fromNetwork(answer) {
  // The edge that ends at a card is that card's link to its gateway. It is read before the
  // cards are built so a card can carry what the link is doing — state, handshake, bytes —
  // where the side panel shows it as a fact. The panel prints an edge's `requests` as
  // "N req", so a network edge keeps that at zero rather than passing bytes off as requests.
  const incoming = new Map();
  for (const edge of answer?.edges || []) {
    if (edge.kind === 'tunnel' || edge.kind === 'lan') incoming.set(edge.to, edge);
  }
  const nodes = (answer?.nodes || []).map((node) => {
    const meta = {};
    if (node.role) meta.role = node.role;
    if (node.attach) meta.attach = node.attach;
    if (node.overlay_ip) meta.overlay = node.overlay_ip;
    if (node.overlay_cidr) meta.net = node.overlay_cidr;
    if (node.lan_address) meta.lan = node.lan_address;
    if (node.exit_ip) meta.exit = node.exit_ip;
    if (node.endpoint) meta.endpoint = node.endpoint;
    const link = incoming.get(node.id);
    if (link) meta.tunnel = tunnelLabel(link);
    return {
      id: node.id,
      kind: node.kind,
      label: node.display_name || node.name,
      status: node.status,
      layer: node.kind === 'hub' || node.kind === 'gateway' || node.kind === 'client' ? node.kind : 'node',
      meta,
      source: node,
    };
  });
  const edges = (answer?.edges || []).map((edge) => ({
    from: edge.from,
    to: edge.to,
    kind: edge.kind,
    requests: 0,
    refused: edge.kind === 'tunnel'
      ? edge.state === 'down'
      : edge.kind === 'peer'
        ? edge.state !== 'active'
        : false,
    label: tunnelLabel(edge),
  }));
  return { nodes, edges, layers: NETWORK_LAYERS };
}
