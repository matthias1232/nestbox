// Pure logic for the gateway screens: what a row says, what the wizard asks, and the
// literal command a new gateway runs. No JSX and no Solid, so `node --test` runs it.
//
// The server owns every fact. This module only turns an answer into a sentence and
// refuses a request before it is sent; when a number is not in the answer it says so
// instead of filling the gap with a guess.
//
// The time, byte and colour helpers are a local copy of `features/nodes/tunnels.js` and
// `nodeFormat.js` on purpose: a feature does not import from another feature, and these
// three are too small to become a shared component. Their wording matches, so the node
// table and the gateway table read the same way.

// The three places a gateway can come from, with the sentence shown on its card.
export const WHERE = [
  {
    id: 'script',
    title: 'Run a script',
    text: 'You get one line to paste on a Linux machine as root. The machine comes up as the gateway and dials the control plane.',
  },
  {
    id: 'connect',
    title: 'Connect by IP',
    text: 'This control plane logs in over SSH once and installs the gateway. The login is never stored.',
  },
  {
    id: 'rent',
    title: 'Rent a machine',
    text: 'The gateway runs on a rented server. The machine joins the same way as any node, with a one-time token.',
  },
];

// The steps of the add wizard, in order. The review step writes nothing.
export const STEPS = [
  { id: 'where', label: 'Where it runs' },
  { id: 'name', label: 'Name and site' },
  { id: 'network', label: 'Network' },
  { id: 'review', label: 'Review' },
];

// The default WireGuard port for a new gateway (the control plane's own is 51821).
export const DEFAULT_PORT = '51821';

// A gateway name is the same slug the API accepts: lowercase, digits, hyphens.
const NAME_PATTERN = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/;
const NAME_LIMIT = 63;

/**
 * A collection answer as a list.
 *
 * Every collection on this API answers `{ "items": [...] }`; a bare array is tolerated
 * because two older endpoints still answer that way, and a page should not have to know
 * which kind it is talking to.
 */
export function asRows(answer) {
  if (Array.isArray(answer)) return answer;
  return answer?.items || [];
}

const STATUS_TONE = {
  online: 'ok',
  degraded: 'warn',
  offline: 'bad',
  unknown: 'muted',
};

/** The badge colour for a gateway status; anything unclassified stays neutral. */
export function statusTone(status) {
  return STATUS_TONE[String(status || '').toLowerCase()] || 'muted';
}

const STATE_TONE = {
  ...STATUS_TONE,
  up: 'ok',
  stale: 'warn',
  down: 'bad',
};

/** The badge colour for a tunnel state word (`up`, `stale`, `down`, `unknown`). */
export function stateTone(state) {
  return STATE_TONE[String(state || '').toLowerCase()] || 'muted';
}

/** Whether a row is the control plane's own hub, which cannot be edited or deleted. */
export function isHub(gateway) {
  return !gateway || gateway.node_id === null || gateway.node_id === undefined;
}

/**
 * Seconds as a short duration: `12 s`, `4 min`, `1 h 05 min`, `2 d`.
 *
 * An absent age is an empty string, so a cell leaves it out instead of printing "null s".
 */
export function ageText(seconds) {
  if (seconds === null || seconds === undefined || seconds === '') return '';
  const total = Math.floor(Number(seconds));
  if (!Number.isFinite(total)) return '';
  const safe = Math.max(0, total);
  if (safe < 60) return `${safe} s`;
  if (safe < 3600) return `${Math.floor(safe / 60)} min`;
  if (safe < 86400) {
    const hours = Math.floor(safe / 3600);
    const minutes = Math.floor((safe % 3600) / 60);
    return minutes === 0 ? `${hours} h` : `${hours} h ${String(minutes).padStart(2, '0')} min`;
  }
  return `${Math.floor(safe / 86400)} d`;
}

/**
 * A byte count in binary units, one decimal place: `0 B`, `512 MiB`, `1.2 GiB`.
 *
 * The design system asks for binary units, and a tunnel's counter is large enough that
 * a raw number would be unreadable in a table.
 */
export function transferText(bytes) {
  if (bytes === null || bytes === undefined || bytes === '') return '';
  const total = Number(bytes);
  if (!Number.isFinite(total) || total < 0) return '';
  if (total < 1024) return `${Math.round(total)} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let value = total / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const rounded = value >= 100 ? Math.round(value) : Math.round(value * 10) / 10;
  return `${rounded} ${units[unit]}`;
}

/** The endpoint a node dials: host and UDP port, or a sentence when there is none. */
export function endpointText(gateway) {
  if (!gateway) return '';
  const host = String(gateway.public_endpoint || '').trim();
  if (!host) return isHub(gateway) ? 'not stored for the hub' : 'inward only';
  const port = Number(gateway.wg_listen_port);
  return Number.isFinite(port) && port > 0 ? `${host}:${port}` : host;
}

/** The gateway's own address and the network it owns, e.g. `10.77.7.1 / 10.77.7.0/24`. */
export function overlayText(gateway) {
  if (!gateway) return '';
  const ip = String(gateway.overlay_ip || '').trim();
  const cidr = String(gateway.overlay_cidr || '').trim();
  if (ip && cidr) return `${ip} / ${cidr}`;
  return ip || cidr || 'not allocated';
}

/** The site name of a gateway, `hub` for the control plane, or a dash. */
export function siteText(gateway, sitesById = {}) {
  if (!gateway) return '';
  if (isHub(gateway)) return 'hub (no site)';
  const id = gateway.site_id;
  if (!id) return 'no site';
  return sitesById[id]?.name || 'unknown site';
}

/**
 * How many nodes the gateway has, when the answer carries it.
 *
 * `node_count` is the server's number; a `nodes` array is the same information written
 * out. Neither is in the row today (G02 adds the count), and `null` says "not reported"
 * rather than pretending zero nodes belong to a gateway nobody counted.
 */
export function nodeCount(gateway) {
  if (!gateway) return null;
  if (Number.isInteger(gateway.node_count)) return gateway.node_count;
  if (Array.isArray(gateway.nodes)) return gateway.nodes.length;
  if (Array.isArray(gateway.peers)) return gateway.peers.filter((peer) => peer.kind !== 'client').length;
  return null;
}

/** `3 nodes`, `1 node`, or `not reported` when the answer has no count. */
export function nodeCountText(gateway) {
  const count = nodeCount(gateway);
  if (count === null) return 'not reported';
  return `${count} node${count === 1 ? '' : 's'}`;
}

/**
 * The state of the gateway's own tunnel to the control plane, as far as the answers go.
 *
 * The hub has no uplink. A gateway node does: it is a node with a tunnel of its own, so
 * `nodes/tunnels` carries its handshake and byte counters. When the row already carries
 * a `tunnel` object, that wins, because it is the gateway's own report.
 */
export function uplinkTunnel(gateway, tunnels = []) {
  if (!gateway || isHub(gateway)) return null;
  if (gateway.tunnel && typeof gateway.tunnel === 'object') return gateway.tunnel;
  if (!gateway.node_id) return null;
  return (tunnels || []).find((tunnel) => tunnel.node_id === gateway.node_id) || null;
}

/**
 * The tunnel cell of the list: the age of the last handshake plus what it covers.
 *
 * The hub sees one peer per node, so its age is the youngest handshake it has and the
 * count is how many peers it knows. A gateway's own peer is a single tunnel. When there
 * is no answer at all the cell says so instead of reading "up".
 */
export function tunnelSummary(gateway, tunnels = []) {
  if (!gateway) return { text: '', title: '' };
  if (isHub(gateway)) {
    const peers = tunnels || [];
    if (!peers.length) {
      return { text: 'no peers yet', title: 'No node has joined the control plane yet.' };
    }
    const ages = peers
      .map((peer) => peer.handshake_age_seconds)
      .filter((age) => age !== null && age !== undefined);
    const youngest = ages.length ? Math.min(...ages) : null;
    const age = ageText(youngest);
    const count = `${peers.length} peer${peers.length === 1 ? '' : 's'}`;
    return {
      text: age ? `${age} ago · ${count}` : count,
      title: youngest === null
        ? 'No peer of this gateway has handshaked yet.'
        : `The youngest of ${count}. The hub refreshes this every few seconds.`,
    };
  }
  const tunnel = uplinkTunnel(gateway, tunnels);
  if (!tunnel) {
    return { text: 'not reported', title: 'This gateway has not pushed its tunnel state yet.' };
  }
  const age = ageText(tunnel.handshake_age_seconds);
  return {
    text: age ? `${age} ago` : String(tunnel.state || 'unknown'),
    title: tunnel.endpoint ? `Peer endpoint ${tunnel.endpoint}` : 'The gateway has not reported its peer endpoint.',
  };
}

/** The transfer cell: bytes across the peers the row covers, or empty when unknown. */
export function transferSummary(gateway, tunnels = []) {
  if (!gateway) return { text: '', title: '' };
  if (isHub(gateway)) {
    const peers = tunnels || [];
    if (!peers.length) return { text: '', title: '' };
    const total = peers.reduce((sum, peer) => sum + Number(peer.rx_bytes || 0) + Number(peer.tx_bytes || 0), 0);
    return { text: transferText(total), title: 'Received plus sent over every peer the hub holds.' };
  }
  const tunnel = uplinkTunnel(gateway, tunnels);
  if (!tunnel) return { text: '', title: '' };
  const total = Number(tunnel.rx_bytes || 0) + Number(tunnel.tx_bytes || 0);
  return { text: transferText(total), title: 'Received plus sent over this gateway\'s uplink.' };
}

/** The state of one client profile: revoked first, then expired, else active. */
export function peerState(peer, now = Date.now()) {
  if (!peer) return 'unknown';
  if (peer.revoked_at) return 'revoked';
  const expires = peer.expires_at ? Date.parse(peer.expires_at) : NaN;
  if (Number.isFinite(expires) && expires <= Number(now)) return 'expired';
  return 'active';
}

/** The badge tone for a client profile state. */
export function peerTone(state) {
  return state === 'active' ? 'ok' : state === 'expired' ? 'warn' : state === 'revoked' ? 'bad' : 'muted';
}

/**
 * The tunnel rows that are actual peers of a gateway.
 *
 * `nodes/tunnels` answers for every node, including the control plane's own host. That
 * host is the hub, not a peer of it, and a gateway table must not list it as one. When
 * the node list did not load, the rows are left as they came: a missing answer is better
 * shown than guessed away.
 */
export function peerTunnels(tunnels = [], nodes = []) {
  if (!Array.isArray(nodes) || !nodes.length) return tunnels || [];
  const local = new Set(nodes.filter((node) => node.is_local).map((node) => node.id));
  if (!local.size) return tunnels || [];
  return (tunnels || []).filter((tunnel) => !local.has(tunnel.node_id));
}

/**
 * The peer rows of one gateway, from the answers that exist today.
 *
 * A gateway's WireGuard peers are its nodes, the hub above it, and the personal client
 * profiles. The hub row answers with its node peers (`nodes/tunnels`); a gateway that is
 * a node answers with its own uplink plus whatever `peers` the row carries; client
 * profiles are added when their endpoint answers. A row nobody reported is left out, so
 * the table never invents a peer.
 */
export function peerRows(gateway, tunnels = [], clientPeers = []) {
  if (!gateway) return [];
  const rows = [];
  if (isHub(gateway)) {
    for (const tunnel of tunnels || []) {
      rows.push({
        key: `node-${tunnel.node_id}`,
        name: tunnel.node_name,
        kind: 'node',
        endpoint: tunnel.endpoint || '',
        allowed: '',
        state: String(tunnel.state || 'unknown'),
        age: tunnel.handshake_age_seconds,
        rx: tunnel.rx_bytes,
        tx: tunnel.tx_bytes,
      });
    }
  } else {
    const uplink = uplinkTunnel(gateway, tunnels);
    rows.push({
      key: `uplink-${gateway.id}`,
      name: 'hub',
      kind: 'uplink',
      endpoint: uplink?.endpoint || gateway.public_endpoint || '',
      allowed: '10.77.0.1/32',
      state: String(uplink?.state || 'unknown'),
      age: uplink?.handshake_age_seconds,
      rx: uplink?.rx_bytes,
      tx: uplink?.tx_bytes,
    });
    for (const [index, peer] of (gateway.peers || []).entries()) {
      rows.push({
        key: `peer-${peer.id || index}`,
        name: peer.name || `peer ${index + 1}`,
        kind: peer.kind === 'client' ? 'client' : 'node',
        endpoint: peer.endpoint || '',
        allowed: peer.allowed_ips || peer.overlay_ip || '',
        state: String(peer.state || 'unknown'),
        age: peer.handshake_age_seconds,
        rx: peer.rx_bytes,
        tx: peer.tx_bytes,
      });
    }
  }
  for (const peer of clientPeers || []) {
    const state = peerState(peer);
    rows.push({
      key: `client-${peer.id}`,
      name: peer.name,
      kind: 'client',
      endpoint: '',
      allowed: peer.overlay_ip ? `${peer.overlay_ip}/32` : '',
      state,
      age: null,
      rx: null,
      tx: null,
      expiresAt: peer.expires_at,
    });
  }
  return rows;
}

/** The port maps a gateway has, when the row carries them (G08 creates them). */
export function portMaps(gateway) {
  if (!gateway || !Array.isArray(gateway.port_maps)) return [];
  return gateway.port_maps.map((map, index) => ({
    key: `map-${map.id || index}`,
    publicPort: map.public_port ?? map.publicPort ?? '',
    protocol: map.protocol || 'tcp',
    target: map.target || map.node_name || '',
    purpose: map.purpose || map.label || '',
  }));
}

/** A blank wizard state; the site is filled once the sites are loaded. */
export function blankDraft() {
  return {
    where: 'script',
    name: '',
    siteId: '',
    address: '',
    sshUser: 'root',
    endpoint: '',
    port: DEFAULT_PORT,
    lanCidrs: '',
  };
}

/** An error text for a gateway name, or null when it is fine. */
export function nameProblem(name) {
  const value = String(name || '').trim();
  if (!value) return 'Enter a gateway name.';
  if (value.length > NAME_LIMIT) return `Use at most ${NAME_LIMIT} characters.`;
  if (!NAME_PATTERN.test(value)) {
    return 'Use lowercase letters, digits and dashes; start and end with a letter or digit.';
  }
  return null;
}

/** An error text for a public endpoint, or null. An empty endpoint is allowed. */
export function endpointProblem(endpoint) {
  const value = String(endpoint || '').trim();
  if (!value) return null;
  if (value.length > 255) return 'Use at most 255 characters.';
  if (value.includes('://') || value.includes('/') || value.includes(':') || /\s/.test(value)) {
    return 'Enter a host name or address, without a scheme, port or path.';
  }
  return null;
}

/** An error text for the WireGuard UDP port, or null. */
export function portProblem(port) {
  const text = String(port ?? '').trim();
  if (!/^\d+$/.test(text)) return 'Enter a port number.';
  const value = Number(text);
  if (!Number.isInteger(value) || value < 1 || value > 65535) return 'The port must be 1 to 65535.';
  return null;
}

/** Whether one IPv4 CIDR is well formed (`address/prefix`, prefix 0 to 32). */
export function isIpv4Cidr(value) {
  const text = String(value || '').trim();
  const parts = text.split('/');
  if (parts.length !== 2) return false;
  const octets = parts[0].split('.');
  if (octets.length !== 4) return false;
  for (const octet of octets) {
    if (!/^\d{1,3}$/.test(octet)) return false;
    const number = Number(octet);
    if (number < 0 || number > 255) return false;
  }
  if (!/^\d{1,2}$/.test(parts[1])) return false;
  const prefix = Number(parts[1]);
  return prefix >= 0 && prefix <= 32;
}

/** The LAN list split out of one text field: commas, spaces or newlines. */
export function parseLanCidrs(text) {
  return String(text || '')
    .split(/[\s,]+/)
    .map((item) => item.trim())
    .filter(Boolean);
}

/** An error text for the LAN field, or null. Every entry must be a CIDR. */
export function lanProblem(text) {
  const bad = parseLanCidrs(text).filter((item) => !isIpv4Cidr(item));
  if (!bad.length) return null;
  return `Not a CIDR: ${bad.join(', ')}. Write them as 192.168.10.0/24.`;
}

/**
 * Why a step cannot be left yet (a sentence), or null when it can.
 *
 * `sites` is the site list the wizard loaded, so a data center without a site refuses to
 * continue instead of sending a gateway with no place to stand.
 */
export function validateStep(step, draft, sites = []) {
  if (step === 'where') {
    if (!WHERE.some((choice) => choice.id === draft.where)) return 'Choose where the gateway runs.';
    if (draft.where === 'connect') {
      if (!String(draft.address || '').trim()) return 'Enter the machine address.';
      if (/\s/.test(String(draft.address).trim())) return 'The address cannot contain spaces.';
      if (!String(draft.sshUser || '').trim()) return 'Enter the SSH user.';
    }
    return null;
  }
  if (step === 'name') {
    const name = nameProblem(draft.name);
    if (name) return name;
    if (!draft.siteId) {
      return sites.length
        ? 'Choose a site.'
        : 'This data center has no site yet. Create one before adding a gateway.';
    }
    return null;
  }
  if (step === 'network') {
    return endpointProblem(draft.endpoint) || portProblem(draft.port) || lanProblem(draft.lanCidrs);
  }
  return null;
}

/** The first problem of any step, as `{ step, message }`, or null when the wizard is valid. */
export function firstProblem(draft, sites = []) {
  for (const step of STEPS) {
    const message = validateStep(step.id, draft, sites);
    if (message) return { step: step.id, message };
  }
  return null;
}

/**
 * The request body for `POST /network-gateways`.
 *
 * The overlay `/24` and the `.1` address are not sent: the service allocates them from
 * `overlay_site_seq`, and a client that picked one would collide with the next gateway.
 */
export function bodyFor(draft) {
  return {
    name: String(draft.name || '').trim(),
    site_id: draft.siteId || null,
    public_endpoint: String(draft.endpoint || '').trim() || null,
    wg_listen_port: Number(draft.port),
    lan_cidrs: parseLanCidrs(draft.lanCidrs),
  };
}

/**
 * The literal one-liner a gateway machine runs, with the join token in place.
 *
 * `token` is the one-time token the service issues on create. Before it exists the line
 * shows `<token>`: the shape is the contract, and a wizard must not print a made-up
 * credential. A "connect by IP" gateway runs the same line over SSH, so it gets the
 * wrapper that the control plane would use as well.
 */
export function joinCommand({ origin, token, where, address, sshUser } = {}) {
  const base = String(origin || '').replace(/\/+$/, '');
  const secret = token || '<token>';
  const line = `curl -fsSL "${base}/api/v1/join/${secret}/script" | sudo bash`;
  if (where === 'connect') {
    const user = String(sshUser || 'root').trim() || 'root';
    const host = String(address || '<address>').trim() || '<address>';
    return `ssh ${user}@${host} '${line}'`;
  }
  return line;
}

/** Plain-language lines for the review step, in the order they happen. */
export function reviewLines(draft, siteName) {
  const where = WHERE.find((choice) => choice.id === draft.where);
  const lines = [];
  lines.push(`Create gateway ${String(draft.name || '').trim()} in site ${siteName || 'the chosen site'}.`);
  lines.push('Allocate one /24 for it; the gateway is .1 in that network.');
  if (draft.where === 'connect') {
    lines.push(`Log in to ${String(draft.sshUser || 'root').trim()}@${String(draft.address || '').trim()} over SSH once (never stored) and run the join line there.`);
  } else if (draft.where === 'rent') {
    lines.push(`Rent a machine and run the join line on it (${where?.title || 'rented'}).`);
  } else {
    lines.push('Wait for you to run the join line as root on the machine.');
  }
  lines.push(String(draft.endpoint || '').trim()
    ? `Dial it at ${String(draft.endpoint).trim()}:${String(draft.port).trim()} on UDP.`
    : 'No public endpoint: the gateway dials the control plane, so no port has to be open.');
  const lans = parseLanCidrs(draft.lanCidrs);
  lines.push(lans.length
    ? `Route these LANs behind it: ${lans.join(', ')}.`
    : 'No LAN is routed behind it; its nodes use its overlay.');
  return lines;
}

/**
 * Whether a failure is the server saying "this is not built yet".
 *
 * Every write of the gateway package answers 501 `server.not_implemented` until G02
 * lands it. A bare 422 is the body extractor refusing the request before any handler ran,
 * because the create contract does not exist yet either; it carries no error code from
 * the API, so a real validation refusal (a `validation.*` code) is still shown as one.
 * The wizard shows both as a state of the product, not as a save.
 */
export function isNotBuilt(error) {
  if (!error) return false;
  if (Number(error.status) === 501) return true;
  if (error.code === 'server.not_implemented') return true;
  if (Number(error.status) === 422 && (error.code === 'request.failed' || !error.code)) return true;
  return false;
}

/** The sentence shown when a write endpoint is still a stub. */
export function notBuiltText(what = 'Creating a gateway') {
  return `${what} is not built yet, so nothing was saved. The list and the detail page already answer.`;
}
