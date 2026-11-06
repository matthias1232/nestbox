// One gateway: its WireGuard settings, its peers with their state, the nodes that chose
// it, its port maps, and the three ways a node can attach to it (ADR 0072).
//
// The page reads what the server answers and nothing else. A number that is not in the
// answer is named as missing; the peers table is built from the node tunnels and the
// client profiles, so it is never a table of guesses.

import { For, Show, createEffect, createSignal } from 'solid-js';

import { navigate, paths } from '../../routing.js';
import { useSession } from '../../state/session.jsx';
import GatewayHelp from './GatewayHelp.jsx';
import {
  ageText,
  endpointProblem,
  endpointText,
  isHub,
  isNotBuilt,
  lanProblem,
  nodeCountText,
  notBuiltText,
  overlayText,
  parseLanCidrs,
  peerRows,
  peerTone,
  portMaps,
  portProblem,
  siteText,
  stateTone,
  statusTone,
  transferText,
} from './gatewayModel.js';
import { useGatewayDetail } from './useGateways.js';
import '../../styles/gateways.css';

const KIND_LABEL = {
  node: 'node',
  uplink: 'to the hub',
  client: 'client profile',
};

/** An ISO timestamp as the local zone shows it, for a detail view. */
function absolute(iso) {
  if (!iso) return 'never';
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? String(iso) : date.toLocaleString();
}

/** What the Nodes section can say about attachment: the hub's rule, or a missing count. */
function nodesNote(gateway) {
  if (isHub(gateway)) {
    return 'Every node of this data center that names no other gateway belongs to the hub.';
  }
  return `The nodes attached to this gateway are not reported yet; ${nodeCountText(gateway)}.`;
}

export default function GatewayPage(props) {
  const session = useSession();
  const state = useGatewayDetail(() => props.id);
  const [editing, setEditing] = createSignal(false);
  const [form, setForm] = createSignal({ endpoint: '', port: '', lanCidrs: '' });
  const [editError, setEditError] = createSignal(null);
  const [editNotBuilt, setEditNotBuilt] = createSignal(false);
  const [editNotice, setEditNotice] = createSignal(null);

  // Changing the endpoint, port or LANs is NetworkGatewayWrite: admin work (ADR 0072).
  const isAdmin = () => session.identity()?.role === 'admin';
  const gateway = () => state.gateway();
  const rows = () => peerRows(gateway(), state.tunnels(), state.clientPeers());
  const maps = () => portMaps(gateway());

  createEffect(() => {
    if (props.id) state.load();
  });

  function openEdit() {
    const current = gateway();
    if (!current) return;
    setForm({
      endpoint: current.public_endpoint || '',
      port: String(current.wg_listen_port ?? ''),
      lanCidrs: (current.lan_cidrs || []).join(', '),
    });
    setEditError(null);
    setEditNotBuilt(false);
    setEditNotice(null);
    setEditing(true);
  }

  function closeEdit() {
    setEditing(false);
    setEditError(null);
    setEditNotBuilt(false);
  }

  /** Save the three operator fields; a 501 is "not built yet" and never a saved form. */
  async function saveEdit() {
    const draft = form();
    const problem = endpointProblem(draft.endpoint) || portProblem(draft.port) || lanProblem(draft.lanCidrs);
    if (problem) {
      setEditError(problem);
      return;
    }
    setEditError(null);
    setEditNotBuilt(false);
    setEditNotice(null);
    const result = await state.save({
      public_endpoint: String(draft.endpoint || '').trim() || null,
      wg_listen_port: Number(draft.port),
      lan_cidrs: parseLanCidrs(draft.lanCidrs),
    });
    if (result.ok) {
      setEditNotice('Saved.');
      setEditing(false);
    } else if (isNotBuilt(result.error)) {
      setEditNotBuilt(true);
    } else {
      setEditError(result.error?.message || 'The settings could not be saved.');
    }
  }

  return (
    <section class="page">
      <header class="page-head">
        <div>
          <p class="eyebrow">Setup · Gateways</p>
          <h1>{gateway()?.name || 'Gateway'}</h1>
          <Show when={gateway()}>
            <p class="muted gw-title-line">
              <span class={`badge ${statusTone(gateway().status)}`}><i />{gateway().status}</span>
              <Show when={isHub(gateway())}>
                <span class="badge info"><i />hub</span>
              </Show>
              <span>{siteText(gateway(), state.byId())}</span>
            </p>
          </Show>
        </div>
        <div class="controls">
          <button class="secondary" onClick={() => navigate(paths.menu('gateways'))}>All gateways</button>
          <button class="secondary" onClick={() => state.load()} disabled={state.loading()}>
            {state.loading() ? 'Refreshing…' : 'Refresh'}
          </button>
          <Show when={isAdmin() && gateway()}>
            <button class="primary" onClick={openEdit}>Edit settings</button>
          </Show>
        </div>
      </header>

      <Show when={state.error()}>
        <p class="error">{state.error()}</p>
      </Show>
      <Show when={!gateway() && !state.error()}>
        <p class="muted loading">Loading…</p>
      </Show>
      <For each={state.warnings()}>{(warning) => <p class="muted small">{warning}</p>}</For>
      <Show when={editNotice()}><p class="muted small">{editNotice()}</p></Show>

      <Show when={gateway()}>
        <Show when={editing()}>
          <section class="gw-edit">
            <h2>Edit settings</h2>
            <Show when={isHub(gateway())}>
              <p class="muted small">
                This is the control plane's own gateway. Its address is the installation's; the
                LAN list and the UDP port are still editable here.
              </p>
            </Show>
            <div class="gw-grid">
              <label class="gw-field">
                <span>Public endpoint</span>
                <input
                  type="text"
                  value={form().endpoint}
                  placeholder="gw.example.com"
                  autocomplete="off"
                  onInput={(event) => setForm((current) => ({ ...current, endpoint: event.currentTarget.value }))}
                />
              </label>
              <label class="gw-field">
                <span>WireGuard UDP port</span>
                <input
                  type="text"
                  inputmode="numeric"
                  value={form().port}
                  onInput={(event) => setForm((current) => ({ ...current, port: event.currentTarget.value }))}
                />
              </label>
            </div>
            <label class="gw-field">
              <span>LAN CIDRs behind it</span>
              <textarea
                rows="2"
                value={form().lanCidrs}
                placeholder="192.168.10.0/24, 10.0.0.0/8"
                onInput={(event) => setForm((current) => ({ ...current, lanCidrs: event.currentTarget.value }))}
              />
            </label>
            <Show when={editError()}><p class="error">{editError()}</p></Show>
            <Show when={editNotBuilt()}>
              <div class="gw-not-built">
                <strong>Not built yet</strong>
                <p>{notBuiltText('Editing a gateway')}</p>
              </div>
            </Show>
            <div class="actions">
              <button class="primary" onClick={saveEdit} disabled={state.saving()}>
                {state.saving() ? 'Saving…' : 'Save settings'}
              </button>
              <button class="secondary" onClick={closeEdit} disabled={state.saving()}>Cancel</button>
            </div>
          </section>
        </Show>

        <h2>WireGuard</h2>
        <dl class="facts gw-facts">
          <dt>Site</dt>
          <dd>{siteText(gateway(), state.byId())}</dd>
          <dt>Overlay</dt>
          <dd class="mono">{overlayText(gateway())}</dd>
          <dt>Interface</dt>
          <dd class="mono">nb0 · UDP {gateway().wg_listen_port}</dd>
          <dt>Public endpoint</dt>
          <dd class="mono">{endpointText(gateway())}</dd>
          <dt>Public key</dt>
          <dd class="mono gw-key">{gateway().wg_public_key || 'reported on the first sync'}</dd>
          <dt>LANs behind it</dt>
          <dd class="mono">{(gateway().lan_cidrs || []).length ? gateway().lan_cidrs.join(', ') : 'none'}</dd>
          <dt>Nodes</dt>
          <dd>{nodeCountText(gateway())}</dd>
          <dt>Last seen</dt>
          <dd>{absolute(gateway().last_seen_at)}</dd>
        </dl>

        <h2>Peers</h2>
        <p class="muted small">
          One row per WireGuard endpoint this gateway holds: the hub above it, the nodes that
          chose it, and the personal profiles issued for it.
        </p>
        <div class="gw-peers-section">
          <Show
            when={rows().length > 0}
            fallback={<p class="muted">No peer has been reported yet.</p>}
          >
            <div class="table-scroll">
              <table class="gw-peers">
                <thead>
                  <tr>
                    <th>Peer</th>
                    <th>Kind</th>
                    <th>Endpoint</th>
                    <th>Allowed IPs</th>
                    <th>Handshake</th>
                    <th>Transfer</th>
                    <th>State</th>
                  </tr>
                </thead>
                <tbody>
                  <For each={rows()}>
                    {(row) => (
                      <tr>
                        <td class="mono">{row.name}</td>
                        <td class="small">{KIND_LABEL[row.kind] || row.kind}</td>
                        <td class="mono small">{row.endpoint || <span class="muted">—</span>}</td>
                        <td class="mono small">{row.allowed || <span class="muted">—</span>}</td>
                        <td class="mono small">
                          {row.kind === 'client'
                            ? `expires ${absolute(row.expiresAt)}`
                            : (ageText(row.age) ? `${ageText(row.age)} ago` : <span class="muted">—</span>)}
                        </td>
                        <td class="mono small">
                          {row.rx === null || row.rx === undefined
                            ? <span class="muted">—</span>
                            : transferText(Number(row.rx || 0) + Number(row.tx || 0))}
                        </td>
                        <td>
                          <span class={`badge ${row.kind === 'client' ? peerTone(row.state) : stateTone(row.state)}`}>
                            <i />{row.state}
                          </span>
                        </td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
          </Show>
        </div>
        <Show when={state.clientNote()}>
          <p class="muted small">{state.clientNote()}</p>
        </Show>

        <h2>Nodes</h2>
        <Show
          when={Array.isArray(gateway().nodes) && gateway().nodes.length > 0}
          fallback={
            <p class="muted small">
              {nodesNote(gateway())}{' '}
              <button class="link" onClick={() => navigate(paths.menu('nodes'))}>Open the Nodes page</button>
              {' '}to see every machine of this data center.
            </p>
          }
        >
          <div class="table-scroll">
            <table class="gw-nodes">
              <thead>
                <tr>
                  <th>Node</th>
                  <th>Address</th>
                  <th>Attachment</th>
                  <th>Direction</th>
                </tr>
              </thead>
              <tbody>
                <For each={gateway().nodes}>
                  {(node) => (
                    <tr>
                      <td>
                        <button
                          class="link"
                          onClick={() => navigate(paths.node(node.id))}
                        >
                          {node.display_name || node.name}
                        </button>
                      </td>
                      <td class="mono small">{node.lan_address || node.overlay_ip || '—'}</td>
                      <td class="small">{node.attach || '—'}</td>
                      <td class="small">{node.dial_direction || '—'}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        </Show>

        <h2>Port maps</h2>
        <Show
          when={maps().length > 0}
          fallback={
            <p class="muted small">
              No port map yet. Node access creates one when an SSH or sandbox port is mapped
              through this gateway.
            </p>
          }
        >
          <div class="table-scroll">
            <table class="gw-maps">
              <thead>
                <tr>
                  <th>Public port</th>
                  <th>Protocol</th>
                  <th>Target</th>
                  <th>Purpose</th>
                </tr>
              </thead>
              <tbody>
                <For each={maps()}>
                  {(map) => (
                    <tr>
                      <td class="mono">{map.publicPort}</td>
                      <td class="small">{map.protocol}</td>
                      <td class="mono small">{map.target}</td>
                      <td class="small">{map.purpose}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        </Show>

        <GatewayHelp />
      </Show>
    </section>
  );
}
