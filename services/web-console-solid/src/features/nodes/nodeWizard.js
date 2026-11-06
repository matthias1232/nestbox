// Pure logic of the add-node wizard: what it asks, what is valid, what it will do.
// No JSX and no Solid, so `node --test` can run it.
//
// The questions are the four fields a node join really needs (ADR 0072): which gateway,
// how it is attached, who dials whom, and how an administrator reaches its SSH. The
// wizard asks them in that order after the machine and its site, so the review step can
// state the exact call, the exact line and — for a tunnel — the profile the node writes.

// The longest node name OpenShell accepts, and the shape of a valid one.
export const NAME_LIMIT = 42;
const NAME_PATTERN = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/;

// The three ways to get a machine, with the sentence shown on its option card.
export const SOURCES = [
  { id: 'script', title: 'Run a script', text: 'You get one line to paste on any Linux machine as root. The node dials in by itself.' },
  { id: 'connect', title: 'Connect by IP', text: 'This control plane logs in over SSH once and installs the node. The login is never stored.' },
  { id: 'rent', title: 'Rent a machine', text: 'Rent a server from a provider account for a while. It is handed back when its time is up.' },
];

// What the node is for. The role decides what its package starts: a sandbox or a model
// node runs a runner, a gateway runs none (ADR 0072).
export const ROLES = [
  { id: 'sandbox', title: 'Sandbox node', text: 'Runs sandboxes for people. The ordinary machine.' },
  { id: 'model', title: 'Model node', text: 'Serves models on this machine. Refuses sandboxes.' },
  { id: 'gateway', title: 'Gateway', text: 'Is the meeting point of other nodes. Runs no runner and no sandboxes.' },
];

// How the node reaches its gateway.
export const ATTACHMENTS = [
  { id: 'wireguard', title: 'WireGuard tunnel', text: 'The node carries its own tunnel to the gateway. Works from anywhere, including behind NAT.' },
  { id: 'lan', title: 'In the gateway LAN', text: 'The node sits in a LAN the gateway routes. No tunnel: its runner is reached directly on that network.' },
];

// Who opens the tunnel, with the one sentence that decides it for the operator.
export const DIRECTIONS = [
  { id: 'node_dials', title: 'Node dials the gateway', text: 'Works behind NAT, no open port' },
  { id: 'gateway_dials', title: 'Gateway dials the node', text: 'The node needs one open UDP port' },
];

// How an administrator reaches the node's SSH afterwards (ADR 0072).
export const SSH_PATHS = [
  { id: 'via_gateway', title: 'Through the gateway', text: 'Administrators reach SSH over the tunnel. The node needs no address of its own that anybody can reach.' },
  { id: 'direct', title: 'Directly', text: 'Administrators reach the node at its own address. That address must not be behind NAT.' },
];

// Where a node's traffic leaves (the egress lock). `strict` sends everything through the node's
// gateway; `exit_local` sends only the overlay through it and lets the machine's own uplink carry
// the rest. A gateway is always `exit_local`: it is the place its nodes exit by (N1).
export const LOCKS = [
  { id: 'strict', title: 'Through the gateway', text: 'Everything this node sends leaves at its gateway, so a sandbox here has the gateway\'s address.' },
  { id: 'exit_local', title: 'Exit locally', text: 'The node reaches the internet from its own uplink. Only the overlay and the control plane go through the gateway.' },
];

// The lock a node is actually installed with. A gateway never takes a full tunnel of its own,
// whatever the radios say.
export function lockFor(state) {
  if (state?.role === 'gateway') return 'exit_local';
  return state?.lock === 'exit_local' ? 'exit_local' : 'strict';
}

// The UDP port a node listens on when its gateway dials it (the package default).
export const DEFAULT_WG_PORT = 51820;
// The port a LAN-attached node's runner answers on; the gateway is the only host allowed.
export const RUNNER_PORT = 9000;

// The progress steps the quick-deploy job writes into its log (contract C8).
export const PROGRESS_STEPS = [
  { id: 'provision', label: 'Provision' },
  { id: 'join', label: 'Join' },
  { id: 'probe', label: 'Probe' },
  { id: 'install_model', label: 'Install model' },
  { id: 'done', label: 'Done' },
];

// The label of each join status row, in the order the join reaches them.
export const JOIN_LABELS = {
  token: 'Join token used',
  tunnel: 'Tunnel up',
  lan: 'Reached over the LAN',
  runner: 'Runner healthy',
  hardware: 'Hardware measured',
};

// Where the context switcher remembers the site a console is scoped to.
export const SCOPE_KEY = 'nestbox:site-scope';
// The event the switcher listens for when a screen changes that site.
export const SCOPE_EVENT = 'nestbox:site-scope-changed';

// A blank wizard state; `siteId` is filled once the sites are loaded.
export function blankState() {
  return {
    source: 'script',
    siteId: '',
    name: '',
    role: 'sandbox',
    gatewayId: '',
    attach: 'wireguard',
    direction: 'node_dials',
    sshPath: 'via_gateway',
    listenPort: String(DEFAULT_WG_PORT),
    lanAddress: '',
    lock: 'strict',
    connect: { address: '', sshUser: 'root', sshPort: '22', credential: 'password', password: '', privateKey: '' },
    rent: { accountId: '', hostType: '', location: '', ttlMinutes: '120', idleMinutes: '30' },
    modelKey: '',
  };
}

// The wizard steps for one source, in the order the questions are asked.
//
// Source and site first, then what the machine is for, then the four join fields, then
// the source's own detail (a login or a machine type) and finally the optional model.
export function steps(source) {
  const list = [
    { id: 'source', label: 'Source' },
    { id: 'placement', label: 'Site and name' },
    { id: 'role', label: 'Role' },
    { id: 'gateway', label: 'Gateway' },
    { id: 'connection', label: 'Connection' },
  ];
  if (source === 'connect' || source === 'rent') list.push({ id: 'details', label: 'Machine' });
  list.push(
    { id: 'ssh', label: 'SSH path' },
    { id: 'model', label: 'Model' },
    { id: 'review', label: 'Review' },
  );
  return list;
}

// An error text for a node name, or null when it is fine.
export function nameProblem(name) {
  const value = String(name || '').trim();
  if (!value) return 'Enter a node name.';
  if (value.length > NAME_LIMIT) return `Use at most ${NAME_LIMIT} characters.`;
  if (!NAME_PATTERN.test(value)) return 'Use lowercase letters, digits and dashes; start and end with a letter or digit.';
  return null;
}

// An error text for an IPv4 address, or null. Empty is fine: it may be filled in later.
export function lanAddressProblem(text) {
  const value = String(text || '').trim();
  if (!value) return null;
  const parts = value.split('.');
  if (parts.length !== 4) return 'Write the LAN address as four numbers, for example 192.168.10.21.';
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part) || Number(part) > 255) return 'Write the LAN address as four numbers, for example 192.168.10.21.';
  }
  return null;
}

function positiveInt(text, min, max) {
  const n = Number(text);
  return Number.isInteger(n) && n >= min && n <= max;
}

function oneOf(value, choices) {
  return choices.some((choice) => choice.id === value);
}

// Why a step cannot be left yet (a sentence), or null when it can.
export function validate(step, state) {
  if (step === 'placement') {
    if (!state.siteId) return 'Choose a site.';
    return nameProblem(state.name);
  }
  if (step === 'role') {
    if (!oneOf(state.role, ROLES)) return 'Choose what this node is for.';
    return null;
  }
  if (step === 'gateway') {
    // A gateway node is the gateway row it runs, so it must name one; every other role
    // may stay on the control plane's hub, which is the default.
    if (state.role === 'gateway' && !state.gatewayId) return 'Choose the gateway this machine runs.';
    return null;
  }
  if (step === 'connection') {
    if (!oneOf(state.attach, ATTACHMENTS)) return 'Choose how the node reaches its gateway.';
    if (state.attach === 'lan') return lanAddressProblem(state.lanAddress);
    if (!oneOf(state.direction, DIRECTIONS)) return 'Choose who dials whom.';
    if (state.direction === 'gateway_dials' && !positiveInt(state.listenPort, 1, 65535)) {
      return 'The WireGuard port the node listens on must be 1 to 65535.';
    }
    if (!oneOf(state.lock, LOCKS)) return "Choose where this node's traffic leaves.";
    return null;
  }
  if (step === 'ssh') {
    if (!oneOf(state.sshPath, SSH_PATHS)) return 'Choose how administrators reach this node.';
    return null;
  }
  if (step === 'details' && state.source === 'connect') {
    const c = state.connect;
    if (!c.address.trim()) return 'Enter the machine address.';
    if (!c.sshUser.trim()) return 'Enter the SSH user.';
    if (!positiveInt(c.sshPort, 1, 65535)) return 'The SSH port must be 1 to 65535.';
    if (c.credential === 'password' ? !c.password : !c.privateKey.trim()) return 'Enter the password or private key.';
    return null;
  }
  if (step === 'details' && state.source === 'rent') {
    const r = state.rent;
    if (!r.accountId) return 'Choose a provider account.';
    if (!r.hostType) return 'Choose a machine type.';
    if (!positiveInt(r.ttlMinutes, 15, 10080)) return 'The lifetime must be 15 to 10080 minutes.';
    if (!positiveInt(r.idleMinutes, 0, 10080)) return 'The idle limit must be 0 to 10080 minutes.';
    return null;
  }
  return null;
}

// The first problem of any step, as `{ step, message }`, or null when the whole wizard is valid.
export function firstProblem(state) {
  for (const step of steps(state.source)) {
    const message = validate(step.id, state);
    if (message) return { step: step.id, message };
  }
  return null;
}

// A gateways answer as a list, hub included.
export function asGateways(answer) {
  if (Array.isArray(answer)) return answer;
  return answer?.items || [];
}

// Whether a gateway row is the control plane's own hub.
//
// The server marks it (`is_hub`, or `kind`); only a row with neither marker falls back to
// "no machine and no site". A row created before its machine has joined has no `node_id`
// either, so that field alone cannot decide it.
export function isHub(gateway) {
  if (!gateway) return false;
  if (typeof gateway.is_hub === 'boolean') return gateway.is_hub;
  if (gateway.kind === 'hub') return true;
  if (gateway.kind === 'gateway') return false;
  if (gateway.name === 'hub') return true;
  const noNode = gateway.node_id === null || gateway.node_id === undefined;
  const noSite = gateway.site_id === null || gateway.site_id === undefined;
  return noNode && noSite;
}

// The gateways a role may choose, grouped as the dropdown shows them.
//
// `site` are the gateways standing in the chosen site, `others` the rest, and `hub` is
// the control plane. A gateway node chooses a real gateway, so the hub is left out there.
export function gatewayChoices(gateways, siteId, role = 'sandbox') {
  const rows = asGateways(gateways);
  const byName = (a, b) => String(a.name || '').localeCompare(String(b.name || ''));
  // A gateway node becomes a gateway row that has no machine yet; one that already has a
  // machine is not a target (the API refuses it), so it is not offered.
  const free = (row) => role !== 'gateway' || !row.node_id;
  const site = rows.filter((row) => !isHub(row) && free(row) && row.site_id && row.site_id === siteId).sort(byName);
  const others = rows.filter((row) => !isHub(row) && free(row) && !(row.site_id && row.site_id === siteId)).sort(byName);
  const hub = rows.filter(isHub);
  return { hub: role === 'gateway' ? [] : hub, site, others, all: [...hub, ...site, ...others] };
}

// The gateway a fresh wizard starts on: the site's own, else the control plane's hub.
export function defaultGatewayId(gateways, siteId, role = 'sandbox') {
  const choices = gatewayChoices(gateways, siteId, role);
  if (choices.site.length > 0) return choices.site[0].id;
  if (choices.hub.length > 0) return choices.hub[0].id;
  // A gateway node with no gateway row yet has nothing to offer; the step says why.
  return '';
}

// The gateway row a state names, or null for the hub (and for "not chosen").
export function chosenGateway(gateways, state) {
  const rows = asGateways(gateways);
  if (!state?.gatewayId) return null;
  return rows.find((row) => row.id === state.gatewayId) || null;
}

// The request body for `POST /nodes/quick` (contract C8). With `mask`, secrets read "********".
//
// The four join fields are sent for every source; the API refuses the combinations that
// cannot work (a gateway node without its gateway) with a sentence naming the field.
export function bodyFor(state, mask = false) {
  let source;
  const dialsNode = state.attach === 'wireguard' && state.direction === 'gateway_dials';
  if (state.source === 'connect') {
    const c = state.connect;
    const usePassword = c.credential === 'password';
    source = {
      kind: 'connect',
      address: c.address.trim(),
      ssh_user: c.sshUser.trim(),
      ssh_port: Number(c.sshPort),
      // The connect route reads its lock from the source; it is the same choice the review shows
      // and the token carries (N1).
      egress_lock: lockFor(state),
    };
    // The node's listen port travels in the connect source, which is the one the API
    // reads it from today ($DEFAULT_WG_PORT applies otherwise).
    if (dialsNode) source.wg_port = Number(state.listenPort);
    if (usePassword) source.ssh_password = mask ? '********' : c.password;
    else source.ssh_private_key = mask ? '********' : c.privateKey;
  } else if (state.source === 'rent') {
    const r = state.rent;
    source = {
      kind: 'rent',
      account_id: r.accountId,
      host_type: r.hostType,
      ttl_minutes: Number(r.ttlMinutes),
      idle_minutes: Number(r.idleMinutes),
    };
    if (r.location) source.location = r.location;
  } else {
    source = { kind: 'script' };
  }
  return {
    site_id: state.siteId,
    name: state.name.trim(),
    source,
    model_key: state.modelKey || null,
    wait_minutes: 20,
    gateway_id: state.gatewayId || null,
    attach: state.attach,
    // A LAN-attached node has no tunnel, so the direction says nothing; the API then
    // keeps its own default instead of storing a choice that was never offered.
    dial_direction: state.attach === 'wireguard' ? state.direction : null,
    ssh_path: state.sshPath,
    role: state.role,
    lan_address: state.attach === 'lan' ? String(state.lanAddress || '').trim() || null : null,
    listen_port: dialsNode ? Number(state.listenPort) : null,
    // Where the node's traffic leaves. It travels in the join token, so the machine is installed
    // with the choice made here (N1); a gateway is always `exit_local`.
    egress_lock: lockFor(state),
  };
}

function roleLabel(role) {
  return (ROLES.find((entry) => entry.id === role) || ROLES[0]).title.toLowerCase();
}

// Plain-language lines for the review step, in the order the job does them.
export function reviewLines(state, names = {}) {
  const lines = [];
  const where = names.site ? `site ${names.site}` : 'the chosen site';
  lines.push(`Create node ${String(state.name || '').trim() || '(no name yet)'} in ${where} as a ${roleLabel(state.role)}.`);

  const gateway = chosenGateway(names.gateways, state);
  const gatewayName = gateway ? gateway.name : names.gateway;
  if (state.role === 'gateway') {
    lines.push(`Make this machine the gateway ${gatewayName || '(chosen gateway)'}; it runs no runner and no sandboxes.`);
  } else if (gateway && !isHub(gateway)) {
    lines.push(`Attach it to gateway ${gateway.name}${gateway.overlay_cidr ? ` (${gateway.overlay_cidr})` : ''}.`);
  } else {
    lines.push("Attach it to the control plane's own hub gateway.");
  }

  if (state.attach === 'lan') {
    const address = String(state.lanAddress || '').trim();
    lines.push(address
      ? `No tunnel: the node is reached on the LAN at ${address}, runner port ${RUNNER_PORT} refused to every other host.`
      : `No tunnel: the node is reached on the gateway's LAN at its own address, runner port ${RUNNER_PORT} refused to every other host.`);
  } else if (state.direction === 'gateway_dials') {
    lines.push(`WireGuard: the gateway dials the node on UDP ${state.listenPort}, so the node needs that one UDP port open.`);
  } else {
    lines.push('WireGuard: the node dials the gateway, so it works behind NAT and needs no open port.');
  }

  lines.push(state.sshPath === 'direct'
    ? 'SSH: administrators reach the node at its own address.'
    : 'SSH: administrators reach the node through the gateway.');

  // The egress lock is a join fact for every source, not only connect: it travels in the token.
  const lock = lockFor(state);
  if (state.role === 'gateway') {
    lines.push('Egress lock: exit_local, always; a gateway is where the nodes behind it leave.');
  } else {
    lines.push(lock === 'strict'
      ? 'Egress lock: strict, all traffic goes through this gateway.'
      : 'Egress lock: exit locally, only the overlay goes through the gateway.');
  }

  if (state.source === 'script') {
    lines.push('Wait for you to run the join command as root on the machine.');
  } else if (state.source === 'connect') {
    const c = state.connect;
    lines.push(`Log in to ${c.sshUser.trim()}@${c.address.trim()}:${c.sshPort} over SSH once (${c.credential === 'password' ? 'password' : 'private key'}, never stored).`);
  } else {
    const r = state.rent;
    lines.push(`Rent a ${r.hostType}${r.location ? ` in ${r.location}` : ''} from ${names.account || 'the provider account'}.`);
    lines.push(`Hand it back after ${r.ttlMinutes} min${Number(r.idleMinutes) > 0 ? `, or after ${r.idleMinutes} min empty` : ''}.`);
  }

  lines.push('Probe the node for hardware once it is online.');
  lines.push(state.modelKey
    ? `Deploy model ${names.model || state.modelKey} when the node is online (fit is checked after the probe).`
    : 'No model is deployed.');
  return lines;
}

// The `/etc/wireguard/nb0.conf` the node will write, or null when it has no tunnel.
//
// The two values nobody knows before the join are marked as such: the node's overlay
// address is allocated when it trades its token, and its private key is made on the
// machine and never sent anywhere. Every other line comes from the chosen gateway.
export function wireguardProfile(state, names = {}) {
  if (state.attach !== 'wireguard') return null;
  const gateway = chosenGateway(names.gateways, state);
  const gatewayName = gateway ? gateway.name : names.gateway;
  const overlay = String((gateway && gateway.overlay_ip) || '').trim() || '<the gateway overlay address>';
  const key = String((gateway && gateway.wg_public_key) || '').trim() || '<the gateway public key, read at join>';
  const endpoint = String((gateway && gateway.public_endpoint) || '').trim();
  const hub = (names.gateways || []).find(isHub);
  const hubOverlay = String((hub && hub.overlay_ip) || '').trim();

  const lines = ['[Interface]', "Address = <the node's overlay address, allocated at join>/32", 'PrivateKey = __NB_PRIVATE_KEY__'];
  if (state.direction === 'gateway_dials') lines.push(`ListenPort = ${state.listenPort}`);
  lines.push('', '[Peer]', `PublicKey = ${key}`);
  const allowed = [`${overlay}/32`];
  if (hubOverlay && hubOverlay !== overlay) allowed.push(`${hubOverlay}/32`);
  lines.push(`AllowedIPs = ${allowed.join(', ')}`);
  if (state.direction === 'node_dials' && endpoint) {
    lines.push(`Endpoint = ${endpoint}:${String((gateway && gateway.wg_listen_port) || DEFAULT_WG_PORT)}`);
    lines.push('PersistentKeepalive = 25');
  }
  return { gateway: gatewayName || 'the chosen gateway', text: lines.join('\n') };
}

// The exact line the machine runs, with `<token>` until the join token is issued.
//
// A rented machine gets no line: the control plane runs it there itself.
export function joinCommand({ origin, token, state } = {}) {
  if (!state || state.source === 'rent') return null;
  const base = String(origin || '').replace(/\/+$/, '');
  const secret = token || '<token>';
  const line = `curl -fsSL "${base}/api/v1/join/${secret}/script" | sudo bash`;
  if (state.source === 'connect') {
    const user = String(state.connect?.sshUser || 'root').trim() || 'root';
    const host = String(state.connect?.address || '<address>').trim() || '<address>';
    const port = String(state.connect?.sshPort || '22').trim() || '22';
    return `ssh -p ${port} ${user}@${host} '${line}'`;
  }
  return line;
}

// The job's log rows as objects: the API stores one JSON line per step.
export function logLines(logs) {
  return (logs || []).map((row) => {
    const text = String(typeof row === 'string' ? row : (row && row.message) || '');
    try {
      const parsed = JSON.parse(text);
      if (parsed && typeof parsed === 'object') {
        return { step: parsed.step || null, ok: parsed.ok ?? null, message: String(parsed.message || '') };
      }
    } catch {
      /* a plain text line is still a line */
    }
    return { step: null, ok: null, message: text };
  });
}

// Whether one progress step succeeded, failed, or is still the latest one seen.
export function stepOutcome(logs, step) {
  let outcome = null;
  for (const line of logLines(logs)) {
    const matches = line.step ? line.step === step : line.message.toLowerCase().includes(step.replace('_', ' '));
    if (!matches) continue;
    outcome = line.ok === false ? 'failed' : line.ok === true ? 'done' : 'running';
  }
  return outcome;
}

// Whether a node status means "joined, waiting for an administrator to accept it".
export function isPendingValidation(status) {
  return String(status || '').toLowerCase() === 'pending_validation';
}

// The four facts that say a join worked, in the order they become true.
//
// `summary` is `GET /nodes/{id}/summary`: the node row proves the token was traded, its
// tunnel state and load prove the path and the runner, and `hardware.known` proves the
// probe stored a profile. A row with no evidence yet is `waiting`, never `done`.
export function joinStatuses({ job, logs, summary, attach = 'wireguard', role = 'sandbox' } = {}) {
  const finished = jobFinished(job);
  const failed = Boolean(job && job.status === 'failed');
  const node = summary?.node || null;
  const joined = Boolean(node) || stepOutcome(logs, 'join') === 'done';
  const load = summary?.load ?? null;
  const tunnel = summary?.tunnel || null;
  const hardware = summary?.hardware || null;
  const rows = [];

  rows.push({
    id: 'token',
    label: JOIN_LABELS.token,
    state: joined ? 'done' : failed ? 'failed' : 'active',
    note: joined
      ? 'The machine traded its one-time token for an identity.'
      : 'Waiting for the machine to run the command.',
  });

  if (attach === 'lan') {
    rows.push({
      id: 'lan',
      label: JOIN_LABELS.lan,
      state: load ? 'done' : joined ? 'active' : 'waiting',
      note: load ? 'The runner answered on the LAN.' : 'Waiting for the runner to answer on its LAN address.',
    });
  } else {
    rows.push({
      id: 'tunnel',
      label: JOIN_LABELS.tunnel,
      state: tunnel?.state === 'up' ? 'done' : joined ? 'active' : 'waiting',
      note: tunnel?.state === 'up'
        ? 'The gateway has a handshake with this node.'
        : tunnel ? `The gateway reports the tunnel as ${tunnel.state}.` : 'No handshake yet.',
    });
  }

  if (role !== 'gateway') {
    rows.push({
      id: 'runner',
      label: JOIN_LABELS.runner,
      state: load ? 'done' : joined ? 'active' : 'waiting',
      note: load ? 'The runner answered with its host load.' : 'Waiting for the runner to answer.',
    });
    rows.push({
      id: 'hardware',
      label: JOIN_LABELS.hardware,
      state: hardware?.known ? 'done' : joined ? 'active' : 'waiting',
      note: hardware?.known
        ? `Measured${Array.isArray(hardware?.gpus) && hardware.gpus.length ? `: ${hardware.gpus.length} card(s)` : ''}.`
        : 'No measurement stored yet.',
    });
  }

  // A finished job that never produced a node is a failure the log already explains.
  if (finished && failed) {
    for (const row of rows) if (row.state === 'active') row.state = 'waiting';
  }
  return rows;
}

// Whether every join status row is settled (done or failed), so the page can stop asking.
export function joinStatusesDone(rows) {
  return (rows || []).every((row) => row.state === 'done' || row.state === 'failed');
}

// The state of each progress step from the job and its log messages.
// A step is `done` when a later step appeared or the job finished, `active` while it is the
// latest one seen, `failed` on the active step of a failed job, else `waiting`.
export function progressStates(job, logs, withModel) {
  const ids = PROGRESS_STEPS.map((s) => s.id).filter((id) => withModel || id !== 'install_model');
  let latest = -1;
  for (const row of logs || []) {
    const text = String(row.message || '').toLowerCase();
    ids.forEach((id, i) => {
      if (i > latest && (text.includes(id) || text.includes(id.replace('_', ' ')))) latest = i;
    });
  }
  const status = job?.status;
  const finished = status === 'completed' || status === 'succeeded';
  const failed = status === 'failed';
  return ids.map((id, i) => {
    let state = 'waiting';
    if (finished || i < latest) state = 'done';
    else if (i === latest) state = failed ? 'failed' : id === 'done' ? 'done' : 'active';
    else if (i === latest + 1 && latest < 0 && !failed && i === 0) state = 'active';
    return { id, label: PROGRESS_STEPS.find((s) => s.id === id).label, state };
  });
}

// Whether a job status means no more progress will come.
export function jobFinished(job) {
  return ['completed', 'succeeded', 'failed', 'cancelled'].includes(job?.status);
}

// A models list reduced to the ones with an artifact (those can be deployed to a node).
export function deployableModels(items) {
  return (items || []).filter((m) => m.artifact_ref).sort((a, b) => String(a.name || a.key).localeCompare(String(b.name || b.key)));
}

// The storage key of the site scope of one data center.
export function scopeStorageKey(environmentId) {
  return `${SCOPE_KEY}:${environmentId || ''}`;
}

// The site this console was last scoped to, or '' when nothing is remembered.
export function readScopedSite(environmentId) {
  try {
    if (typeof localStorage === 'undefined') return '';
    return localStorage.getItem(scopeStorageKey(environmentId)) || '';
  } catch {
    return '';
  }
}

// Remember the site scope and tell the switcher in the topbar, which is already mounted.
export function writeScopedSite(environmentId, siteId) {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(scopeStorageKey(environmentId), siteId || '');
  } catch {
    /* storage is optional; the wizard still works without it */
  }
  try {
    if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
      window.dispatchEvent(new CustomEvent(SCOPE_EVENT, { detail: { environmentId, siteId } }));
    }
  } catch {
    /* an environment without a window has nothing listening */
  }
}
