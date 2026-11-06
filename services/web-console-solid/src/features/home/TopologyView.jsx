// The map on the home page: the infrastructure tree, or the network layer behind it.
//
// Two layers, one drawing surface. "Infrastructure" is the tree the shell already holds
// (data center → site → node → sandbox). "Network" is `GET /topology?layer=network`: the
// gateways, their tunnels with state, handshake age and bytes, the nodes in their LANs and
// the personal client profiles. The switch is a radio group, so the layer on screen is the
// one the colour marks (U06-03).
//
// The network answer is polled only while its layer is shown: a map nobody looks at must not
// keep asking (the poll returns nothing otherwise). Selecting a card fills the canvas panel;
// opening it — double click, or the panel's button — goes to the gateway's or node's page.
import { For, Show, createMemo, createSignal } from 'solid-js';

import Segmented from '../../components/Segmented.jsx';
import StatusBadge from '../../components/StatusBadge.jsx';
import TopologyCanvas from '../../components/TopologyCanvas.jsx';
import { usePolling } from '../../components/Poll.js';
import { fromNetwork } from '../../components/topologyLayout.js';
import * as clusterApi from '../../api/cluster.js';

// The two layers of the map, in the order the switch shows them.
const LAYERS = [
  { value: 'infrastructure', label: 'Infrastructure' },
  { value: 'network', label: 'Network' },
];

// The word a profile's state gets in a badge tone. Expired is the normal end of a profile,
// so it is grey; revoked is a decision against the person, so it is red.
function peerTone(state) {
  if (state === 'active') return 'ok';
  if (state === 'revoked') return 'bad';
  return 'muted';
}

// A date as a person reads it; an unparsable one is a dash, never "Invalid Date".
function day(value) {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? '—' : date.toLocaleDateString();
}

export default function TopologyView(props) {
  const [layer, setLayer] = createSignal('infrastructure');
  const [network, setNetwork] = createSignal(null);
  const [error, setError] = createSignal(null);
  const [selected, setSelected] = createSignal(null);

  // No request while another layer is on screen; the answer is kept when switching back.
  const poll = usePolling(
    () => (layer() === 'network' ? clusterApi.networkTopology() : Promise.resolve(null)),
    {
      everyMs: 15000,
      onData: (answer) => {
        if (!answer) return;
        setNetwork(answer);
        setError(null);
      },
      onError: (failure) => setError(failure?.message || 'The network layer could not be read.'),
    },
  );

  const graph = createMemo(() => (layer() === 'network'
    ? fromNetwork(network())
    : { nodes: props.nodes || [], edges: props.edges || [], layers: props.layers || [] }));

  const peers = () => network()?.client_peers || [];

  const gatewayName = (id) => {
    const card = (network()?.nodes || []).find((node) => node.id === id);
    return card ? card.display_name || card.name : '—';
  };

  const summary = () => {
    const counts = network()?.summary;
    if (!counts) return 'Loading the network…';
    const tunnels = counts.tunnels_up + counts.tunnels_stale + counts.tunnels_down + counts.tunnels_unknown;
    return [
      `${counts.gateways} gateway${counts.gateways === 1 ? '' : 's'}`,
      `${tunnels} tunnel${tunnels === 1 ? '' : 's'} (${counts.tunnels_up} up, ${counts.tunnels_stale} stale, ${counts.tunnels_down} down)`,
      `${counts.lan_nodes} LAN node${counts.lan_nodes === 1 ? '' : 's'}`,
      `${counts.active_client_peers}/${counts.client_peers} profile${counts.client_peers === 1 ? '' : 's'}`,
    ].join(' · ');
  };

  function choose(value) {
    if (value === layer()) return;
    setLayer(value);
    setSelected(null);
    if (value === 'network') poll.refresh();
  }

  function openCard(id) {
    const card = graph().nodes.find((node) => node.id === id);
    if (!card) return;
    // `gw:<uuid>`, `node:<uuid>` and `client:<uuid>` carry the row id after the colon; the
    // host navigates with the bare id.
    const row = String(card.id).replace(/^(?:gw|node|client):/, '');
    props.onOpen?.(card.kind, row);
  }

  return (
    <div class="home-topo">
      <div class="home-topo-head">
        <h2 class="eyebrow" id="topo-layer-label">{layer() === 'network' ? 'Network map' : 'Infrastructure map'}</h2>
        <Segmented labelledby="topo-layer-label" value={layer()} options={LAYERS} onChange={choose} />
      </div>
      <Show when={layer() === 'network'}>
        <p class="muted small home-topo-summary">{summary()}</p>
      </Show>
      <Show when={error()}>
        <p class="error small">{error()}</p>
      </Show>
      <TopologyCanvas
        nodes={graph().nodes}
        edges={graph().edges}
        layers={graph().layers}
        height={props.height || 420}
        selectedId={selected()}
        onSelect={(id) => setSelected(id)}
        onAction={(id, action) => {
          if (action === 'open') openCard(id);
        }}
      />
      <Show when={layer() === 'network'}>
        <Show
          when={peers().length > 0}
          fallback={<p class="muted small">No client profiles yet. A profile is issued on a gateway's page.</p>}
        >
          <div class="select-table-wrap">
            <table class="select-table">
              <thead>
                <tr><th>Profile</th><th>Gateway</th><th>Address</th><th>State</th><th>Expires</th></tr>
              </thead>
              <tbody>
                <For each={peers()}>
                  {(peer) => (
                    <tr>
                      <td>{peer.name}</td>
                      <td class="mono">{gatewayName(peer.gateway_id)}</td>
                      <td class="mono">{peer.overlay_ip}</td>
                      <td><StatusBadge status={peerTone(peer.state)} label={peer.state} /></td>
                      <td class="mono">{day(peer.expires_at)}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        </Show>
      </Show>
    </div>
  );
}
