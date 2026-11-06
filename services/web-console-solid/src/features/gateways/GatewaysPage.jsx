// Gateways: the network gateways of this data center (ADR 0072).
//
// One row per gateway: where it stands, whether its tunnel is up, what moved over it,
// how many nodes it holds and the address other nodes dial. The control plane is always
// the first gateway, named `hub`; this page is not the OpenShell gateway on the Cluster
// health page, and says so once.
//
// The list is a summary, not a measurement: every number is the server's answer, and a
// column nobody reported reads "not reported" instead of a zero.

import { For, Show, createSignal, onMount } from 'solid-js';

import Empty from '../../components/Empty.jsx';
import { navigate, paths } from '../../routing.js';
import { useSession } from '../../state/session.jsx';
import GatewayWizard from './GatewayWizard.jsx';
import {
  endpointText,
  isHub,
  nodeCount,
  nodeCountText,
  overlayText,
  siteText,
  statusTone,
  transferSummary,
  tunnelSummary,
} from './gatewayModel.js';
import { useGateways } from './useGateways.js';
import '../../styles/gateways.css';

export default function GatewaysPage(props) {
  const session = useSession();
  const state = useGateways();
  const [adding, setAdding] = createSignal(false);

  // Adding a gateway is NetworkGatewayWrite, which is admin work (ADR 0072). The server
  // enforces it; hiding the button only keeps the page from offering a refusal.
  const isAdmin = () => props.role === 'admin' || session.identity()?.role === 'admin';

  onMount(() => {
    state.load();
    // `?add=1` opens the wizard, the way the palette and a link can ask for it.
    if (new URLSearchParams(window.location.search).get('add') === '1' && isAdmin()) {
      setAdding(true);
    }
  });

  const hub = () => state.items().find((gateway) => isHub(gateway)) || null;

  return (
    <section class="page">
      <header class="page-head">
        <div>
          <p class="eyebrow">Setup</p>
          <h1>Gateways</h1>
          <p class="muted">
            {state.items().length} gateway{state.items().length === 1 ? '' : 's'}
            {hub() ? ` · ${hub().name} is the control plane` : ''}
          </p>
        </div>
        <div class="controls">
          <Show when={isAdmin()}>
            <button class="primary" onClick={() => setAdding(true)}>Add gateway</button>
          </Show>
          <button class="secondary" onClick={() => state.load()} disabled={state.loading()}>
            {state.loading() ? 'Refreshing…' : 'Refresh'}
          </button>
        </div>
      </header>

      <p class="muted small gw-intro">
        A network gateway is a node that hubs its own nodes over its own /24. This is a
        different object from the NVIDIA OpenShell gateway on the Cluster health page.
      </p>

      <Show when={state.error()}><p class="error">{state.error()}</p></Show>
      <For each={state.warnings()}>{(warning) => <p class="muted small">{warning}</p>}</For>

      <Show when={state.items().length > 0}>
        <div class="table-scroll">
          <table class="gw-table">
            <colgroup>
              <col class="col-gw-name" />
              <col class="col-gw-site" />
              <col class="col-gw-status" />
              <col class="col-gw-tunnel" />
              <col class="col-gw-transfer" />
              <col class="col-gw-nodes" />
              <col class="col-gw-endpoint" />
              <col class="col-gw-overlay" />
            </colgroup>
            <thead>
              <tr>
                <th class="col-gw-name">Gateway</th>
                <th class="col-gw-site">Site</th>
                <th class="col-gw-status">Status</th>
                <th class="col-gw-tunnel">Tunnel handshake</th>
                <th class="col-gw-transfer">Transfer</th>
                <th class="col-gw-nodes">Nodes</th>
                <th class="col-gw-endpoint">Endpoint</th>
                <th class="col-gw-overlay">Overlay</th>
              </tr>
            </thead>
            <tbody>
              <For each={state.items()}>
                {(gateway) => {
                  const tunnel = () => tunnelSummary(gateway, state.tunnels());
                  const transfer = () => transferSummary(gateway, state.tunnels());
                  return (
                    <tr>
                      <td class="col-gw-name">
                        <div class="gw-name-line">
                          <button
                            class="link gw-name"
                            title={`Open gateway ${gateway.name}`}
                            onClick={() => navigate(paths.gateway(gateway.id))}
                          >
                            {gateway.name}
                          </button>
                          <Show when={isHub(gateway)}>
                            <span class="badge info" title="The control plane is always the first gateway.">
                              <i />hub
                            </span>
                          </Show>
                        </div>
                        <div class="muted small mono" title={gateway.id}>{gateway.overlay_ip}</div>
                      </td>
                      <td class="col-gw-site small">{siteText(gateway, state.byId())}</td>
                      <td class="col-gw-status">
                        <span class={`badge ${statusTone(gateway.status)}`}><i />{gateway.status}</span>
                      </td>
                      <td class="col-gw-tunnel small mono" title={tunnel().title}>{tunnel().text}</td>
                      <td class="col-gw-transfer small mono" title={transfer().title}>
                        {transfer().text || <span class="muted">—</span>}
                      </td>
                      <td class="col-gw-nodes small mono" title={nodeCount(gateway) === null
                        ? 'The server does not report a node count for this gateway yet.'
                        : nodeCountText(gateway)}>
                        {nodeCount(gateway) === null ? <span class="muted">—</span> : nodeCount(gateway)}
                      </td>
                      <td class="col-gw-endpoint small mono" title={endpointText(gateway)}>
                        {endpointText(gateway)}
                      </td>
                      <td class="col-gw-overlay small mono" title={overlayText(gateway)}>
                        {gateway.overlay_cidr || 'not allocated'}
                      </td>
                    </tr>
                  );
                }}
              </For>
            </tbody>
          </table>
        </div>
        <p class="muted small gw-footnote">
          Tunnel handshake and transfer are what the peers of this gateway last reported.
          A gateway that has not pushed its state yet says so; the hub reads its peers from
          the tunnel table instead.
        </p>
      </Show>

      <Show when={state.loaded() && state.items().length === 0}>
        <Empty
          title="No gateway yet"
          hint="A gateway is a machine whose job is to be the meeting point of other nodes: it holds their WireGuard tunnel or their LAN, forwards their traffic to the control plane, and keeps sandboxes reachable when a site is behind NAT. The control plane is always the first gateway, named hub. Add one when a site should keep its traffic local or when its machines cannot reach the control plane directly."
          action={isAdmin()
            ? <button class="primary" onClick={() => setAdding(true)}>Add gateway</button>
            : <p class="muted small">Ask an administrator to add the first gateway.</p>}
        />
      </Show>

      <Show when={adding()}>
        <GatewayWizard
          sites={state.sites()}
          onClose={() => setAdding(false)}
          onDone={() => state.load()}
        />
      </Show>
    </section>
  );
}
