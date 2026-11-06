// The ways an operator reaches this node: through its gateway, over the overlay with a
// personal WireGuard profile, or on its LAN (ADR 0072, section 3).
//
// Every way comes from `GET /nodes/{id}/access` with commands the API wrote; this tab only
// copies them. Port maps and client profiles are gateway objects: an admin asks for one
// here, the gateway applies it on its next sync, and the list shows when it stops working.

import { For, Show, createResource, createSignal } from 'solid-js';
import { useSession } from '../../state/session.jsx';
import * as accessApi from '../../api/nodeAccess.js';
import * as gateways from '../../api/gateways.js';
import NodeWays from './NodeWays.jsx';
import { qrSvg } from '../../components/qr.js';
import '../../styles/connect.css';

// The route package G05 adds for the admin-only, one-time node key download. It is linked,
// not implemented here, so there is exactly one implementation of that download.
const NODE_KEY_PATH = (nodeId) => `/api/v1/nodes/${nodeId}/ssh-key/download`;

const PURPOSE = { ssh: 'SSH', sandbox: 'Sandbox port', custom: 'Custom' };

function when(value) {
  return value ? new Date(value).toLocaleString() : '—';
}

function peerState(peer) {
  if (peer.revoked_at) return { tone: 'bad', word: 'revoked' };
  if (new Date(peer.expires_at).getTime() <= Date.now()) return { tone: 'warn', word: 'expired' };
  return { tone: 'ok', word: 'active' };
}

export default function NodeAccessTab(props) {
  const session = useSession();
  const isAdmin = () => session.identity()?.role === 'admin';
  const [access, { refetch }] = createResource(() => props.nodeId, (id) => accessApi.nodeAccess(id));
  const gatewayId = () => access()?.gateway?.id;
  const [profiles, { refetch: refetchProfiles }] = createResource(gatewayId, (id) => gateways.peers(id));
  const [failure, setFailure] = createSignal(null);
  const [notice, setNotice] = createSignal(null);
  const [name, setName] = createSignal('');
  const [days, setDays] = createSignal(30);
  const [issued, setIssued] = createSignal(null);

  async function run(action, message) {
    setFailure(null);
    setNotice(null);
    try {
      await action();
      if (message) setNotice(message);
      await refetch();
      if (gatewayId()) await refetchProfiles();
    } catch (error) {
      setFailure(error.message);
    }
  }

  function download(config, filename) {
    const blob = new Blob([config], { type: 'application/x-wireguard-profile' });
    const link = document.createElement('a');
    link.href = URL.createObjectURL(blob);
    link.download = filename || 'nestbox.conf';
    link.click();
    URL.revokeObjectURL(link.href);
  }

  return (
    <div class="inv-tab connect">
      <Show when={access.error}>
        <p class="error">{access.error.message}</p>
      </Show>
      <Show when={failure()}><p class="error">{failure()}</p></Show>
      <Show when={notice()}><p class="notice">{notice()}</p></Show>

      <Show when={access()} fallback={<p class="muted">Reading how to reach this node…</p>}>
        {(data) => (
          <>
            <section class="connect-host">
              <span class="label">Reach {data().node_name}</span>
              <p class="muted small">
                Every command logs in as <span class="mono">{data().ssh_user}</span>
                <Show when={data().gateway}>
                  {' '}through <span class="mono">{data().gateway.name}</span>
                  <Show when={data().gateway.is_hub}> (the control plane's own gateway)</Show>
                </Show>
                .
              </p>
            </section>

            <Show
              when={data().ways.length > 0}
              fallback={
                <div class="notice warn">
                  <p>
                    This node has no reachable way yet. It has no tunnel address and no LAN
                    address, so there is nothing to dial until it has joined.
                  </p>
                </div>
              }
            >
              <NodeWays ways={data().ways} />
            </Show>

            <section class="connect-block">
              <h3>WireGuard profiles</h3>
              <Show when={data().gateway} fallback={<p class="muted small">This node names no gateway.</p>}>
                {(gateway) => (
                  <>
                    <p class="muted small">
                      A profile is one person's key for <span class="mono">{gateway().name}</span>, good
                      for 30 days by default. The private key is in the download exactly once; it is
                      never stored. A revoked profile stops on the gateway's next sync (about 15 s).
                    </p>
                    <Show when={(profiles()?.items || []).length > 0} fallback={<p class="muted small">No profile has been issued for this gateway yet.</p>}>
                      <div class="table-scroll">
                        <table>
                          <thead><tr><th>Name</th><th>Overlay address</th><th>State</th><th>Expires</th><th /></tr></thead>
                          <tbody>
                            <For each={profiles().items}>
                              {(peer) => (
                                <tr>
                                  <td>{peer.name}</td>
                                  <td class="mono small">{peer.overlay_ip}</td>
                                  <td><span class={`badge ${peerState(peer).tone}`}><i />{peerState(peer).word}</span></td>
                                  <td class="small">{when(peer.expires_at)}</td>
                                  <td>
                                    <Show when={isAdmin() && peerState(peer).word === 'active'}>
                                      <button
                                        class="tiny danger"
                                        onClick={() => {
                                          if (!window.confirm(`Revoke the profile for ${peer.name}? It stops working on the next sync.`)) return;
                                          run(
                                            () => gateways.revokePeer(gateway().id, peer.id),
                                            `The profile for ${peer.name} is revoked.`,
                                          );
                                        }}
                                      >
                                        Revoke {peer.name}
                                      </button>
                                    </Show>
                                  </td>
                                </tr>
                              )}
                            </For>
                          </tbody>
                        </table>
                      </div>
                    </Show>

                    <Show
                      when={isAdmin()}
                      fallback={<p class="muted small">Creating a profile is an administrator's action.</p>}
                    >
                      <div class="controls">
                        <label class="field">
                          <span>Profile name</span>
                          <input
                            placeholder="work laptop"
                            value={name()}
                            onInput={(event) => setName(event.currentTarget.value)}
                          />
                        </label>
                        <label class="field">
                          <span>Valid for</span>
                          <select value={days()} onChange={(event) => setDays(Number(event.currentTarget.value))}>
                            <option value="1">1 day</option>
                            <option value="7">7 days</option>
                            <option value="30">30 days</option>
                            <option value="90">90 days</option>
                          </select>
                        </label>
                        <button
                          class="primary"
                          disabled={!name().trim()}
                          onClick={() => run(async () => {
                            const answer = await gateways.createPeer(gateway().id, name(), Number(days()));
                            setIssued({ ...answer, gateway: gateway().name });
                            setName('');
                          })}
                        >
                          Create profile
                        </button>
                      </div>
                    </Show>

                    <Show when={issued()}>
                      <div class="notice warn">
                        <p><b>Shown once.</b> Save the file or scan the code now; the private key cannot be read again.</p>
                        <div class="node-issued">
                          <div class="node-issued-text">
                            <p class="small">
                              Save it as <span class="mono">./nestbox-{issued().gateway}.conf</span>, then run{' '}
                              <span class="mono">wg-quick up ./nestbox-{issued().gateway}.conf</span>.
                            </p>
                            <div class="controls">
                              <button class="primary" onClick={() => download(issued().config, issued().filename)}>
                                Download {issued().filename}
                              </button>
                              <button class="secondary" onClick={() => setIssued(null)}>Hide</button>
                            </div>
                          </div>
                          <div
                            class="node-qr"
                            title={`WireGuard profile for ${issued().peer?.name || 'this person'}`}
                            innerHTML={qrSvg(issued().config, { scale: 4, margin: 2, label: 'WireGuard profile QR code' })}
                          />
                        </div>
                      </div>
                    </Show>
                  </>
                )}
              </Show>
            </section>

            <section class="connect-block">
              <h3>Ports mapped on the gateway</h3>
              <p class="muted small">
                A port on the gateway that forwards to the node. The node keeps no public port of
                its own; a mapped port is ready after the gateway's next sync (about 15 s).
              </p>
              <Show when={(data().port_maps || []).length > 0} fallback={<p class="muted small">No port is mapped to this node yet.</p>}>
                <div class="table-scroll">
                  <table>
                    <thead><tr><th>Port on the gateway</th><th>Target on the node</th><th>Purpose</th><th>Dial</th></tr></thead>
                    <tbody>
                      <For each={data().port_maps}>
                        {(map) => (
                          <tr>
                            <td class="mono">{map.public_port}</td>
                            <td class="mono small">{map.protocol}/{map.target_port}</td>
                            <td class="small">{PURPOSE[map.purpose] || map.purpose}{map.label ? ` · ${map.label}` : ''}</td>
                            <td class="mono small">{map.dial || <span class="muted">needs a public endpoint</span>}</td>
                          </tr>
                        )}
                      </For>
                    </tbody>
                  </table>
                </div>
              </Show>
              <Show when={isAdmin() && data().gateway}>
                <button
                  class="secondary"
                  onClick={() => run(
                    () => accessApi.ensureSshPort(props.nodeId),
                    'An SSH port on the gateway is ready. It applies on the next sync.',
                  )}
                >
                  Map an SSH port on {data().gateway.name}
                </button>
              </Show>
            </section>

            <section class="connect-block">
              <h3>SSH key</h3>
              <p class="small">
                The node also has its own key for installation and emergencies. It is an
                administrator's one-time download; rotating it replaces the file on the node.
              </p>
              <Show when={isAdmin()}>
                <a
                  class="button secondary tiny"
                  href={NODE_KEY_PATH(props.nodeId)}
                  title="One-time download of the node key (package G05)"
                >
                  Download the node key (once)
                </a>
              </Show>
            </section>
          </>
        )}
      </Show>
    </div>
  );
}
