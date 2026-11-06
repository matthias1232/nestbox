// Add a node: one wizard that asks the questions a join really needs.
//
// Source, then the site and the name, then what the machine is for, then the four join
// fields of ADR 0072 — gateway, attachment, who dials whom, and how an administrator
// reaches its SSH. The review states the call, the exact line and, for a tunnel, the
// profile the node writes. Nothing is written before Finish; Finish makes one call,
// `POST /nodes/quick`, and the page then follows the job and proves the four join facts.
//
// Props: onClose(), onDone() (called when the job ends well).
import { For, Show, createMemo, createSignal, onMount } from 'solid-js';
import Wizard from '../../components/Wizard.jsx';
import { usePolling } from '../../components/Poll.js';
import { navigate, paths } from '../../routing.js';
import { getEnvironment } from '../../api/client.js';
import * as gatewaysApi from '../../api/gateways.js';
import * as hosting from '../../api/hosting.js';
import * as models from '../../api/models.js';
import * as nodeOps from '../../api/nodeOps.js';
import * as nodesApi from '../../api/nodes.js';
import * as tenancy from '../../api/tenancy.js';
import JobProgress from './JobProgress.jsx';
import {
  ATTACHMENTS,
  DEFAULT_WG_PORT,
  DIRECTIONS,
  LOCKS,
  NAME_LIMIT,
  ROLES,
  RUNNER_PORT,
  SOURCES,
  SSH_PATHS,
  blankState,
  bodyFor,
  chosenGateway,
  defaultGatewayId,
  deployableModels,
  firstProblem,
  gatewayChoices,
  isHub,
  isPendingValidation,
  joinCommand,
  joinStatuses,
  joinStatusesDone,
  jobFinished,
  readScopedSite,
  reviewLines,
  steps,
  validate,
  wireguardProfile,
  writeScopedSite,
} from './nodeWizard.js';

const money = (milli) => (milli ? `${(milli / 1000).toFixed(2)}/h` : '');
const MARK = { done: '✓', active: '…', failed: '✕', waiting: '·' };
const WORD = { done: 'done', active: 'waiting for it', failed: 'failed', waiting: 'not yet' };
const STATUS_TONE = { done: 'ok', active: 'info', failed: 'bad', waiting: 'muted' };
// The node page is polled while the join runs; the API's own rule is never below 2 s.
const JOIN_POLL_MS = 4000;

export default function NodeWizard(props) {
  const [state, setState] = createSignal(blankState());
  const [step, setStep] = createSignal('source');
  const [sites, setSites] = createSignal([]);
  const [gateways, setGateways] = createSignal([]);
  const [accounts, setAccounts] = createSignal([]);
  const [types, setTypes] = createSignal([]);
  const [catalog, setCatalog] = createSignal([]);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal(null);
  const [started, setStarted] = createSignal(null);
  const [finished, setFinished] = createSignal(null);

  const patch = (change) => setState({ ...state(), ...change });
  const patchIn = (key, change) => setState({ ...state(), [key]: { ...state()[key], ...change } });
  const stepList = createMemo(() => steps(state().source));
  const problem = () => validate(step(), state());
  const chosenType = () => types().find((t) => t.name === state().rent.hostType);
  const choices = () => gatewayChoices(gateways(), state().siteId, state().role);
  const gateway = () => chosenGateway(gateways(), state());
  const siteName = () => sites().find((s) => s.id === state().siteId)?.name;
  const dialsNode = () => state().attach === 'wireguard' && state().direction === 'gateway_dials';

  // A new site or a new role changes which gateway is the right default.
  function resetGateway(next) {
    const id = defaultGatewayId(gateways(), next.siteId, next.role);
    patch({ ...next, gatewayId: id });
  }

  onMount(async () => {
    try {
      const list = (await tenancy.sites()).items || [];
      setSites(list);
      // The switcher remembers the site this console was scoped to; the wizard starts there.
      const remembered = readScopedSite(activeEnvironment()) || '';
      const first = list.find((site) => site.id === remembered) || list[0];
      if (first) patch({ siteId: first.id });
    } catch (failure) { setError(failure.message); }
    // The gateway list is a convenience; without it the control plane's hub is still a target.
    try { setGateways((await gatewaysApi.list()).items || []); } catch { setGateways([]); }
    patch({ gatewayId: defaultGatewayId(gateways(), state().siteId, state().role) });
    // Renting and models are optional extras: a failure there must not block adding by script.
    try { setAccounts((await hosting.accounts()).items || []); } catch { setAccounts([]); }
    try {
      const answer = await models.catalog();
      setCatalog(deployableModels(answer.items || answer.models || []));
    } catch { setCatalog([]); }
  });

  // The data center the console is on; the site scope is remembered per one.
  function activeEnvironment() {
    return getEnvironment() || '';
  }

  async function pickAccount(id) {
    patchIn('rent', { accountId: id, hostType: '', location: '' });
    setTypes([]);
    if (!id) return;
    try { setTypes((await hosting.types(id)).items || []); } catch (failure) { setError(failure.message); }
  }

  const names = () => ({
    site: siteName(),
    account: accounts().find((a) => a.id === state().rent.accountId)?.name,
    model: catalog().find((m) => m.key === state().modelKey)?.name,
    gateways: gateways(),
  });

  function origin() {
    return typeof window === 'undefined' ? '' : window.location.origin;
  }

  async function finish() {
    const found = firstProblem(state());
    if (found) { setStep(found.step); setError(found.message); return; }
    setBusy(true);
    setError(null);
    try {
      const answer = await nodeOps.quick(bodyFor(state()));
      setStarted({ jobId: answer.job_id, joinCommand: answer.join_command || null, name: state().name.trim() });
      // The site the node went into is the scope the console now works in.
      writeScopedSite(activeEnvironment(), state().siteId);
    } catch (failure) {
      setError(failure.message);
    } finally {
      // A credential leaves the page as soon as the request is answered.
      patchIn('connect', { password: '', privateKey: '' });
      setBusy(false);
    }
  }

  return (
    <section class="page node-wizard">
      <header class="page-head">
        <div>
          <h1>Add node</h1>
          <p class="muted">
            Three ways in, then the four questions that decide how the node lives on the network.
            Nothing is created before the last step.
          </p>
        </div>
        <div class="controls"><button class="secondary" onClick={() => props.onClose?.()}>Close</button></div>
      </header>

      <Show when={!started()} fallback={
        <div class="card">
          <h2>Adding {started().name}</h2>
          <JobProgress jobId={started().jobId} joinCommand={started().joinCommand}
                       withModel={Boolean(state().modelKey)}
                       onFinished={(job) => { setFinished(job); if (job.status !== 'failed') props.onDone?.(); }} />
          <JoinStatus nodeName={started().name} job={finished()} attach={state().attach} role={state().role} />
        </div>
      }>
        <Wizard steps={stepList()} step={step()} onStep={(id) => { setError(null); setStep(id); }}
                canNext={() => !problem()} onFinish={finish} busy={busy()}
                finishLabel={`Add node ${state().name.trim()}`}>
          <Show when={step() === 'source'}>
            <div class="form-grid" role="radiogroup" aria-label="Source">
              <For each={SOURCES}>
                {(source) => (
                  <label class="draft-card" classList={{ selected: state().source === source.id }}>
                    <input type="radio" name="node-source" checked={state().source === source.id}
                           disabled={source.id === 'rent' && accounts().length === 0}
                           onChange={() => patch({ source: source.id })} />{' '}
                    <strong>{source.title}</strong>
                    <p class="muted small">{source.text}</p>
                    <Show when={source.id === 'rent' && accounts().length === 0}>
                      <p class="muted small">Add a provider account under Rented machines first.</p>
                    </Show>
                  </label>
                )}
              </For>
            </div>
          </Show>

          <Show when={step() === 'placement'}>
            <div class="form-grid">
              <label class="field"><span>Site</span>
                <select value={state().siteId}
                        onChange={(e) => resetGateway({ ...state(), siteId: e.currentTarget.value })}>
                  <For each={sites()}>{(s) => <option value={s.id}>{s.name} ({s.kind})</option>}</For>
                </select>
                <small class="muted">The site decides which gateway the next steps offer.</small>
              </label>
              <label class="field"><span>Node name</span>
                <input maxlength={NAME_LIMIT} value={state().name} placeholder="gpu-21"
                       onInput={(e) => patch({ name: e.currentTarget.value })} />
                <small class="muted">Lowercase letters, digits and dashes; at most {NAME_LIMIT} characters (OpenShell limit).</small>
              </label>
            </div>
            <Show when={sites().length === 0}>
              <p class="warn-note">
                This data center has no site yet.{' '}
                <button type="button" class="link" onClick={() => navigate(paths.menu('tenants'))}>Create a site first</button>.
              </p>
            </Show>
          </Show>

          <Show when={step() === 'role'}>
            <div class="form-grid" role="radiogroup" aria-label="Role">
              <For each={ROLES}>
                {(role) => (
                  <label class="draft-card" classList={{ selected: state().role === role.id }}>
                    <input type="radio" name="node-role" checked={state().role === role.id}
                           onChange={() => resetGateway({ ...state(), role: role.id })} />{' '}
                    <strong>{role.title}</strong>
                    <p class="muted small">{role.text}</p>
                  </label>
                )}
              </For>
            </div>
            <Show when={state().role === 'gateway' && choices().site.length + choices().others.length === 0}>
              <p class="warn-note">
                No gateway is waiting for a machine here: every gateway of this data center already
                runs on one, or none exists yet. Create a gateway row first, then come back.
                {' '}
                <button type="button" class="link" onClick={() => navigate(paths.menu('gateways'))}>Open Gateways</button>
              </p>
            </Show>
          </Show>

          <Show when={step() === 'gateway'}>
            <label class="field">
              <span>{state().role === 'gateway' ? 'The gateway this machine runs' : 'Gateway this node attaches to'}</span>
              <select value={state().gatewayId} onChange={(e) => patch({ gatewayId: e.currentTarget.value })}>
                <option value="">{state().role === 'gateway' ? 'Choose a gateway' : "The control plane's hub"}</option>
                <Show when={choices().site.length > 0}>
                  <optgroup label="In this site">
                    <For each={choices().site}>{(g) => <option value={g.id}>{g.name}</option>}</For>
                  </optgroup>
                </Show>
                <Show when={choices().others.length > 0}>
                  <optgroup label="Elsewhere in this data center">
                    <For each={choices().others}>{(g) => <option value={g.id}>{g.name}</option>}</For>
                  </optgroup>
                </Show>
                <Show when={choices().hub.length > 0}>
                  <optgroup label="Control plane">
                    <For each={choices().hub}>{(g) => <option value={g.id}>{g.name} (its own overlay)</option>}</For>
                  </optgroup>
                </Show>
              </select>
              <small class="muted">
                {state().role === 'gateway'
                  ? 'A gateway node needs the gateway row it runs. This machine then becomes that gateway.'
                  : "The site's own gateway is offered first; without one the node attaches to the control plane's hub."}
              </small>
            </label>
            <Show when={gateway()}>
              <ul class="node-gateway-facts">
                <li><span class="eyebrow">Overlay</span> <span class="mono">{gateway().overlay_cidr}</span></li>
                <li>
                  <span class="eyebrow">Endpoint</span>{' '}
                  <span class="mono">{gateway().public_endpoint || 'none — it dials the control plane'}</span>
                </li>
                <li>
                  <span class="eyebrow">WireGuard</span>{' '}
                  <span class="mono">{gateway().wg_public_key ? 'key on file' : 'key read at join'}</span>
                  {' '}on UDP {gateway().wg_listen_port || 51821}
                </li>
                <Show when={(gateway().lan_cidrs || []).length > 0}>
                  <li><span class="eyebrow">LANs</span> <span class="mono">{gateway().lan_cidrs.join(', ')}</span></li>
                </Show>
              </ul>
            </Show>
            <Show when={gateway() && !isHub(gateway()) && (gateway().node_count === 0)}>
              <p class="warn-note">
                This gateway has no machine yet. Nodes can be attached to it once its own
                machine has joined.
              </p>
            </Show>
          </Show>

          <Show when={step() === 'connection'}>
            <div class="form-grid" role="radiogroup" aria-label="How the node reaches its gateway">
              <For each={ATTACHMENTS}>
                {(choice) => (
                  <label class="draft-card" classList={{ selected: state().attach === choice.id }}>
                    <input type="radio" name="wiz-attach" checked={state().attach === choice.id}
                           onChange={() => patch({ attach: choice.id })} />{' '}
                    <strong>{choice.title}</strong>
                    <p class="muted small">{choice.text}</p>
                  </label>
                )}
              </For>
            </div>

            <Show when={state().attach === 'lan'}>
              <div class="form-grid">
                <label class="field"><span>Node address in the gateway LAN</span>
                  <input value={state().lanAddress} placeholder="192.168.10.21" autocomplete="off"
                         onInput={(e) => patch({ lanAddress: e.currentTarget.value })} />
                  <small class="muted">
                    The gateway reaches the node's runner on this address, port {RUNNER_PORT};
                    every other host in the LAN is refused. It can be filled in later if the
                    machine gets its address from DHCP.
                  </small>
                </label>
              </div>
              <p class="muted small">
                No tunnel: this node has to sit in a network the gateway routes. Its traffic
                leaves here unless the egress lock says otherwise.
              </p>
            </Show>

            <Show when={state().attach === 'wireguard'}>
              <div class="form-grid" role="radiogroup" aria-label="Who dials whom">
                <For each={DIRECTIONS}>
                  {(direction) => (
                    <label class="draft-card" classList={{ selected: state().direction === direction.id }}>
                      <input type="radio" name="wiz-direction" checked={state().direction === direction.id}
                             onChange={() => patch({ direction: direction.id })} />{' '}
                      <strong>{direction.title}</strong>
                      <p class="muted small">{direction.text}</p>
                    </label>
                  )}
                </For>
              </div>
              <Show when={dialsNode()}>
                <div class="form-grid">
                  <label class="field"><span>UDP port the node listens on</span>
                    <input type="number" min="1" max="65535" value={state().listenPort}
                           disabled={state().source !== 'connect'}
                           onInput={(e) => patch({ listenPort: e.currentTarget.value })} />
                    <small class="muted">
                      {state().source === 'connect'
                        ? 'The node opens this one UDP port; nothing else has to be reachable.'
                        : `Fixed at ${DEFAULT_WG_PORT} for this source: the machine opens that one port.`}
                    </small>
                  </label>
                </div>
              </Show>
            </Show>

            <div class="form-grid" role="radiogroup" aria-label="Where this node's traffic leaves">
              <For each={LOCKS}>
                {(lock) => (
                  <label class="draft-card" classList={{ selected: state().lock === lock.id }}>
                    <input type="radio" name="wiz-lock" checked={state().lock === lock.id}
                           disabled={state().role === 'gateway'}
                           onChange={() => patch({ lock: lock.id })} />{' '}
                    <strong>{lock.title}</strong>
                    <p class="muted small">{lock.text}</p>
                  </label>
                )}
              </For>
            </div>
            <Show when={state().role === 'gateway'}>
              <p class="muted small">
                A gateway always exits locally: it is the place the nodes behind it leave by, so a
                tunnel of its own would carry all of them through the control plane.
              </p>
            </Show>
          </Show>

          <Show when={step() === 'details' && state().source === 'connect'}>
            <div class="form-grid">
              <label class="field"><span>Address</span>
                <input value={state().connect.address} placeholder="203.0.113.10"
                       onInput={(e) => patchIn('connect', { address: e.currentTarget.value })} />
              </label>
              <label class="field"><span>SSH user</span>
                <input value={state().connect.sshUser} onInput={(e) => patchIn('connect', { sshUser: e.currentTarget.value })} />
              </label>
              <label class="field"><span>SSH port</span>
                <input type="number" min="1" max="65535" value={state().connect.sshPort}
                       onInput={(e) => patchIn('connect', { sshPort: e.currentTarget.value })} />
              </label>
            </div>
            <div class="form-grid" role="radiogroup" aria-label="Sign in with">
              <label class="draft-card"><input type="radio" name="wiz-cred" checked={state().connect.credential === 'password'}
                onChange={() => patchIn('connect', { credential: 'password' })} /> Password</label>
              <label class="draft-card"><input type="radio" name="wiz-cred" checked={state().connect.credential === 'key'}
                onChange={() => patchIn('connect', { credential: 'key' })} /> Private key</label>
            </div>
            <Show when={state().connect.credential === 'password'} fallback={
              <label class="field"><span>Private key</span>
                <textarea rows="6" class="mono" value={state().connect.privateKey} placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"
                          onInput={(e) => patchIn('connect', { privateKey: e.currentTarget.value })} />
              </label>
            }>
              <label class="field"><span>Password</span>
                <input type="password" autocomplete="off" value={state().connect.password}
                       onInput={(e) => patchIn('connect', { password: e.currentTarget.value })} />
              </label>
            </Show>
            <p class="muted small">Used once to install the node, never stored.</p>
          </Show>

          <Show when={step() === 'details' && state().source === 'rent'}>
            <div class="form-grid">
              <label class="field"><span>Account</span>
                <select value={state().rent.accountId} onChange={(e) => pickAccount(e.currentTarget.value)}>
                  <option value="">Choose…</option>
                  <For each={accounts()}>{(a) => <option value={a.id}>{a.name} ({a.kind})</option>}</For>
                </select>
              </label>
              <label class="field"><span>Machine type</span>
                <select value={state().rent.hostType} onChange={(e) => patchIn('rent', { hostType: e.currentTarget.value, location: '' })}>
                  <option value="">Choose…</option>
                  <For each={types()}>
                    {(t) => <option value={t.name}>{t.name} · {t.cores} cores, {Math.round(t.memory_mb / 1024)} GiB
                      {t.hourly_milli ? ` · ${money(t.hourly_milli)}` : ' · no published price'}</option>}
                  </For>
                </select>
              </label>
              <Show when={chosenType()?.locations?.length > 0}>
                <label class="field"><span>Location</span>
                  <select value={state().rent.location} onChange={(e) => patchIn('rent', { location: e.currentTarget.value })}>
                    <option value="">Provider default</option>
                    <For each={chosenType().locations}>{(l) => <option value={l}>{l}</option>}</For>
                  </select>
                </label>
              </Show>
              <label class="field"><span>Hand back after (minutes)</span>
                <input type="number" min="15" max="10080" value={state().rent.ttlMinutes}
                       onInput={(e) => patchIn('rent', { ttlMinutes: e.currentTarget.value })} />
              </label>
              <label class="field"><span>…or when empty for (minutes, 0 = never)</span>
                <input type="number" min="0" max="10080" value={state().rent.idleMinutes}
                       onInput={(e) => patchIn('rent', { idleMinutes: e.currentTarget.value })} />
              </label>
            </div>
            <p class="muted small">
              Budget line: up to {Math.round(Number(state().rent.ttlMinutes) / 60 * 100) / 100} h
              {chosenType()?.hourly_milli ? ` × ${money(chosenType().hourly_milli)} = ${((chosenType().hourly_milli * Number(state().rent.ttlMinutes)) / 60000).toFixed(2)}` : ''}.
            </p>
          </Show>

          <Show when={step() === 'ssh'}>
            <div class="form-grid" role="radiogroup" aria-label="How administrators reach this node">
              <For each={SSH_PATHS}>
                {(path) => (
                  <label class="draft-card" classList={{ selected: state().sshPath === path.id }}>
                    <input type="radio" name="wiz-ssh" checked={state().sshPath === path.id}
                           onChange={() => patch({ sshPath: path.id })} />{' '}
                    <strong>{path.title}</strong>
                    <p class="muted small">{path.text}</p>
                  </label>
                )}
              </For>
            </div>
            <p class="muted small">
              This is the way the platform reaches the machine afterwards; it is not the login
              the installer used. A node behind NAT is reached through its gateway.
            </p>
          </Show>

          <Show when={step() === 'model'}>
            <label class="field"><span>Deploy a model when the node is online (optional)</span>
              <select value={state().modelKey} onChange={(e) => patch({ modelKey: e.currentTarget.value })}>
                <option value="">None</option>
                <For each={catalog()}>{(m) => <option value={m.key}>{m.name || m.key}</option>}</For>
              </select>
              <small class="muted">
                Whether it fits is checked after the probe, not now.
                {state().role === 'gateway' ? ' A gateway runs no models: this will be refused.' : ''}
              </small>
            </label>
          </Show>

          <Show when={step() === 'review'}>
            <p class="eyebrow">This will happen</p>
            <ul>
              <For each={reviewLines(state(), names())}>{(line) => <li>{line}</li>}</For>
            </ul>

            <Show when={joinCommand({ origin: origin(), state: state() })}>
              <p class="muted small">The line the machine runs. The token is issued when you press Finish: one use, 15 minutes.</p>
              <pre class="mono small node-wizard-command">{joinCommand({ origin: origin(), state: state() })}</pre>
            </Show>

            <Show when={wireguardProfile(state(), names())}>
              {(profile) => (
                <>
                  <p class="muted small">
                    The WireGuard profile the node writes for gateway {profile().gateway}. Values that
                    are not known yet are marked: the node's overlay address is allocated when it
                    trades its token, and its private key is made on the machine.
                  </p>
                  <pre class="mono small node-wizard-profile">{profile().text}</pre>
                </>
              )}
            </Show>

            <Show when={state().attach === 'lan'}>
              <p class="muted small">
                No WireGuard profile: this node is reached at its LAN address, runner port {RUNNER_PORT}.
              </p>
            </Show>

            <p class="muted small">The call this makes:</p>
            <pre class="mono small">POST /api/v1/nodes/quick{'\n'}{JSON.stringify(bodyFor(state(), true), null, 2)}</pre>
          </Show>

          <Show when={error()}><p class="error">{error()}</p></Show>
          <Show when={problem() && step() !== 'source'}><p class="muted small">{problem()}</p></Show>
        </Wizard>
      </Show>
    </section>
  );
}

// The four facts that say the join worked: token used, tunnel up, runner healthy,
// hardware measured. Each row is read from the node itself, never assumed, so a row that
// is still `waiting` is a fact too. A node the installation holds back stays
// `pending_validation` here until an administrator accepts it.
function JoinStatus(props) {
  const [summary, setSummary] = createSignal(null);
  const [failure, setFailure] = createSignal(null);
  const [accepting, setAccepting] = createSignal(false);
  const [acceptError, setAcceptError] = createSignal(null);
  let paused = false;

  async function load() {
    const rows = (await nodesApi.list()).items || [];
    const found = rows.find((node) => node.name === props.nodeName);
    if (!found) return null;
    return nodeOps.summary(found.id);
  }

  const poll = usePolling(load, {
    everyMs: JOIN_POLL_MS,
    onData: (answer) => {
      setSummary(answer);
      setFailure(null);
      // Once the job has ended and every row is settled, asking again only costs requests.
      if (!paused && jobFinished(props.job) && joinStatusesDone(rows())) {
        paused = true;
        poll.toggle();
      }
    },
    onError: (error) => setFailure(error.message),
  });

  const rows = () => joinStatuses({ job: props.job, logs: [], summary: summary(), attach: props.attach, role: props.role });
  const node = () => summary()?.node || null;
  const pending = () => isPendingValidation(node()?.status);

  async function accept() {
    setAccepting(true);
    setAcceptError(null);
    try {
      await nodeOps.accept(node().id);
      await poll.refresh();
      props.onAccepted?.();
    } catch (error) {
      setAcceptError(error.message);
    } finally {
      setAccepting(false);
    }
  }

  return (
    <div class="node-join-status">
      <p class="eyebrow">Join</p>
      <ol class="job-steps node-join-rows">
        <For each={rows()}>
          {(row) => (
            <li class={`job-step ${row.state}`} data-join-step={row.id}>
              <span class="mono" aria-hidden="true">{MARK[row.state]}</span>{' '}
              <span class={`badge ${STATUS_TONE[row.state] || 'muted'}`}><i />{row.label}</span>{' '}
              <span class="muted small">{row.note}</span>{' '}
              <span class="muted small">{WORD[row.state]}</span>
            </li>
          )}
        </For>
      </ol>

      <Show when={pending()}>
        <div class="notice">
          <p>
            Node {props.nodeName} has joined and is held in <span class="mono">pending_validation</span>:
            this installation does not use a new node until an administrator accepts it.
          </p>
          <div class="actions">
            <button type="button" class="primary" disabled={accepting()} onClick={accept}>
              {accepting() ? 'Accepting…' : `Accept node ${props.nodeName}`}
            </button>
          </div>
          <Show when={acceptError()}><p class="error">{acceptError()}</p></Show>
        </div>
      </Show>

      <Show when={!pending() && node()?.status === 'online' && joinStatusesDone(rows())}>
        <p class="muted small">Node {props.nodeName} is online and ready for this role.</p>
      </Show>
      <Show when={failure()}><p class="muted small">Could not read the node yet: {failure()}</p></Show>
    </div>
  );
}
