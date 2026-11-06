// How to reach one sandbox from your own machine.
//
// One read of `GET /sandboxes/{id}/connect`: the node's address and hostname
// (what a client dials, never the container address), every published port, the
// SSH key state, and the commands already filled in. Used by the Access tab and
// by the Connect drawer in the list, so the two can never disagree.

import { For, Show, createResource, createSignal } from 'solid-js';
import * as sandboxes from '../../api/sandboxes.js';
import * as nodes from '../../api/nodes.js';
import * as nodeAccessApi from '../../api/nodeAccess.js';
import SshAccessSection from './SshAccessSection.jsx';
import NodeWays from '../inventory/NodeWays.jsx';
import { useSession } from '../../state/session.jsx';
import '../../styles/connect.css';

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

function CopyButton(props) {
  const [done, setDone] = createSignal(false);
  return (
    <button
      class="tiny"
      title={`Copy ${props.what || 'to the clipboard'}`}
      onClick={async () => {
        if (await copy(props.text)) {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        }
      }}
    >
      {done() ? 'Copied' : 'Copy'}
    </button>
  );
}

const PURPOSE = { ssh: 'SSH', agent: 'Agent', custom: 'Custom' };
const KIND = { ssh: 'terminal', web: 'browser', api: 'client program', tcp: 'tcp' };

// What the port is doing right now, from the runner's two facts. The database's
// `state` only says a port was reserved; these say whether it answers.
function portState(port) {
  if (port.listening === true && port.target_up === true) return { tone: 'ok', word: 'up' };
  if (port.listening === true) return { tone: 'warn', word: 'open, nothing running behind it' };
  if (port.listening === false) return { tone: 'bad', word: 'closed' };
  return { tone: 'muted', word: port.state };
}

export default function ConnectPanel(props) {
  const session = useSession();
  const isAdmin = () => session.identity()?.role === 'admin';
  const [info, { refetch }] = createResource(() => props.sandboxId, sandboxes.connect);
  const [nodeInfo, { refetch: refetchNode }] = createResource(() => info()?.node_id, (id) => nodeAccessApi.nodeAccess(id));
  const [message, setMessage] = createSignal(null);
  const [failure, setFailure] = createSignal(null);

  async function run(action, done) {
    setFailure(null);
    setMessage(null);
    try {
      await action();
      if (done) setMessage(done);
      await refetch();
    } catch (error) {
      setFailure(error.message);
    }
  }

  // The private key is shown once; saving it as a file is the one chance, so the
  // file is offered straight away instead of being displayed on screen. `ppk`
  // asks for the same key in PuTTY's format, which is also a one-time download.
  function downloadKey(format) {
    const what = format === 'ppk' ? 'PuTTY key' : 'private key';
    return run(async () => {
      const key = await sandboxes.downloadSshKey(props.sandboxId, format);
      const text = format === 'ppk' ? key.putty_key : key.private_key_pem;
      const blob = new Blob([text], {
        type: format === 'ppk' ? 'application/octet-stream' : 'application/x-pem-file',
      });
      const link = document.createElement('a');
      link.href = URL.createObjectURL(blob);
      link.download = key.filename || `nestbox-${info()?.sandbox_name}`;
      link.click();
      URL.revokeObjectURL(link.href);
    }, `The ${what} was downloaded. It cannot be downloaded again; rotate it if you lose it.`);
  }

  function rotateKey() {
    if (!window.confirm('Rotate the SSH key? The old key stops working and a new one can be downloaded once.')) return;
    return run(() => sandboxes.rotateSshKey(props.sandboxId), 'A new key is ready to download.');
  }

  // A port on a node behind a gateway is not reachable from outside by itself. Mapping it asks
  // the gateway for one public port; the gateway applies the rule on its next sync.
  function mapPort(port) {
    const where = nodeInfo()?.gateway?.name || 'the gateway';
    return run(async () => {
      await nodeAccessApi.ensureForwardPort(info().node_id, port.forward_id);
      await refetchNode();
    }, `Port ${port.public_port} is mapped on ${where}. It applies on the gateway's next sync.`);
  }

  const [address, setAddress] = createSignal('');
  const [hostname, setHostname] = createSignal('');
  function saveEndpoint(event) {
    event.preventDefault();
    return run(
      () => nodes.setEndpoint(info().node_id, { public_address: address(), public_hostname: hostname() }),
      'Saved. Ports published before this keep the binding they were made with.',
    );
  }

  const identity = () => `~/.ssh/nestbox-${info()?.sandbox_name}`;

  return (
    <div class="connect">
      <Show when={info.error}>
        <p class="error">{info.error.message}</p>
      </Show>
      <Show when={failure()}><p class="error">{failure()}</p></Show>
      <Show when={message()}><p class="notice">{message()}</p></Show>

      <Show when={info()} fallback={<p class="muted">Reading how to reach this sandbox…</p>}>
        {(data) => (
          <>
            <section class="connect-host">
              <span class="label">Connect to</span>
              <Show
                when={data().host}
                fallback={<span class="mono muted">no address set on {data().node_name}</span>}
              >
                <span class="mono big">{data().host}</span>
                <CopyButton text={data().host} what="the host" />
              </Show>
              <small class="muted">
                Node {data().node_name}
                <Show when={data().hostname}> · hostname <span class="mono">{data().hostname}</span></Show>
                <Show when={data().address}> · address <span class="mono">{data().address}</span></Show>
              </small>
            </section>

            <Show when={data().summary}>
              <p class="connect-summary">{data().summary}</p>
            </Show>

            <Show when={nodeInfo()?.ways?.length > 0}>
              <section class="connect-block">
                <h3>Reach the node behind this sandbox</h3>
                <p class="muted small">
                  The ways to <span class="mono">{nodeInfo().node_name}</span>, from the node's own
                  Access tab. The ports below are published on that node, so these are how they are
                  reached from outside it.
                </p>
                <NodeWays ways={nodeInfo().ways} />
                <Show when={nodeInfo().gateway && !nodeInfo().gateway.is_hub}>
                  <p class="muted small">
                    This node sits behind gateway <span class="mono">{nodeInfo().gateway.name}</span>.
                    A port on the node is reachable from outside through that gateway; map it below
                    or use the gateway way.
                  </p>
                </Show>
              </section>
            </Show>

            <Show when={data().forwarding === 'unknown' && data().ports.length > 0}>
              <p class="muted small">The runner did not answer, so whether these ports are open is not known right now.</p>
            </Show>

            <Show when={data().hint}>
              <div class="notice warn">
                <p>{data().hint}</p>
                <Show when={!data().host || data().hint.includes('127.0.0.1')}>
                  <form class="connect-endpoint" onSubmit={saveEndpoint}>
                    <label class="field">
                      <span>Address clients dial</span>
                      <input
                        placeholder="192.168.1.20"
                        value={address()}
                        onInput={(e) => setAddress(e.currentTarget.value)}
                      />
                    </label>
                    <label class="field">
                      <span>Hostname (optional)</span>
                      <input
                        placeholder="box.example.net"
                        value={hostname()}
                        onInput={(e) => setHostname(e.currentTarget.value)}
                      />
                    </label>
                    <button class="primary" type="submit">Save for {data().node_name}</button>
                  </form>
                </Show>
              </div>
            </Show>

            <Show when={data().ports.length > 0}>
              <h3>Ports on {data().node_name}</h3>
              <div class="table-scroll">
                <table>
                  <thead>
                    <tr><th>What it is</th><th>Connect with</th><th>Dial</th><th>State</th><th /></tr>
                  </thead>
                  <tbody>
                    <For each={data().ports}>
                      {(port) => (
                        <tr>
                          <td>
                            <b>{port.label || PURPOSE[port.purpose] || port.purpose}</b>
                            <Show when={port.description}><small class="muted block">{port.target_up ? port.description.replace(/\s*Nothing answers until[^.]*\./, '') : port.description}</small></Show>
                            <small class="muted block">inside the sandbox: <span class="mono">{port.target_port}</span></small>
                          </td>
                          <td class="small">{KIND[port.kind] || port.kind}</td>
                          <td class="mono small">
                            {port.dial || <span class="muted">:{port.public_port}</span>}
                          </td>
                          <td class="small">
                            <span class={`badge ${portState(port).tone}`}><i />{portState(port).word}</span>
                            <Show when={port.problem}><small class="muted block">{port.problem}</small></Show>
                          </td>
                          <td class="actions">
                            <Show when={port.url}>
                              <a class="button primary tiny" href={port.url} target="_blank" rel="noopener noreferrer">Open</a>
                            </Show>
                            <Show when={port.dial}><CopyButton text={port.dial} what="host:port" /></Show>
                            <Show when={isAdmin() && nodeInfo()?.gateway}>
                              <button
                                class="tiny"
                                title={`Map this port on ${nodeInfo().gateway.name}`}
                                onClick={() => mapPort(port)}
                              >
                                Map on {nodeInfo().gateway.name}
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

            <Show when={(nodeInfo()?.port_maps || []).length > 0}>
              <h3>Mapped on the gateway</h3>
              <p class="muted small">A public port on the node's gateway that forwards to the node.</p>
              <ul class="connect-notes small">
                <For each={nodeInfo().port_maps}>
                  {(map) => (
                    <li>
                      <span class="mono">{map.dial || `port ${map.public_port}`}</span>
                      {' → '}
                      {map.label || map.purpose} <span class="mono">:{map.target_port}</span>
                    </li>
                  )}
                </For>
              </ul>
            </Show>

            <For each={data().ports.filter((port) => port.command)}>
              {(port) => (
                <section class="connect-block">
                  <h3>SSH</h3>
                  <pre class="mono">{port.command}</pre>
                  <CopyButton text={port.command} what="the ssh command" />
                </section>
              )}
            </For>

            <For each={data().commands}>
              {(entry) => (
                <section class="connect-block">
                  <h3>{entry.label}</h3>
                  <p class="muted small">{entry.description}</p>
                  <pre class="mono">{entry.command}</pre>
                  <CopyButton text={entry.command} what="the command" />
                </section>
              )}
            </For>

            <Show when={data().notes.length > 0}>
              <ul class="connect-notes muted small">
                <For each={data().notes}>{(note) => <li>{note}</li>}</For>
              </ul>
            </Show>

            <Show when={data().ssh_config}>
              <section class="connect-block">
                <h3>~/.ssh/config</h3>
                <p class="muted small">
                  With this, <span class="mono">ssh {data().sandbox_name}</span> works in any client that reads your SSH
                  config. (VS Code Remote-SSH does not: it runs its server through a tunnel, and this door refuses
                  local port forwards.)</p>
                <pre class="mono">{data().ssh_config}</pre>
                <CopyButton text={data().ssh_config} what="the SSH config block" />
              </section>
            </Show>

            <SshAccessSection sandboxId={props.sandboxId} info={data()} onChanged={refetch} />

            <section class="connect-block">
              <h3>SSH key</h3>
              <Show
                when={data().key}
                fallback={<p class="muted">No key exists for this sandbox yet.</p>}
              >
                {(key) => (
                  <>
                    <p class="small">
                      Fingerprint <span class="mono">{key().fingerprint}</span>
                    </p>
                    <Show
                      when={key().downloadable}
                      fallback={
                        <p class="muted small">
                          Already downloaded. Save it as <span class="mono">{identity()}</span>. Lost
                          it? Rotate to get a new one.
                        </p>
                      }
                    >
                      <p class="small">
                        Download it once, in either format, save it as <span class="mono">{identity()}</span>, then run{' '}
                        <span class="mono">chmod 600 {identity()}</span>. The PuTTY file is the same key, written as a
                        v3 <span class="mono">.ppk</span> so PuTTY and WinSCP can read it without PuTTYgen.
                      </p>
                      <div class="controls">
                        <button class="primary" onClick={() => downloadKey()}>Download private key (.pem)</button>
                        <button class="secondary" onClick={() => downloadKey('ppk')}>Download PuTTY key (.ppk)</button>
                      </div>
                    </Show>
                    <button class="secondary" onClick={rotateKey}>Rotate key</button>
                  </>
                )}
              </Show>
            </section>
          </>
        )}
      </Show>
    </div>
  );
}
