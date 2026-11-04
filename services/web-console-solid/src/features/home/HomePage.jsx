// The landing screen: what is happening, what is wrong, and where to go next.
//
// It reads one snapshot of every source and shows the numbers the server
// reports. It does not add totals across sources, and a failed source becomes an
// alert rather than a zero, so an empty panel never looks like calm.

import { For, Show, createMemo, onCleanup, onMount } from 'solid-js';
import PageHeader from '../shell/PageHeader.jsx';
import Panel from '../../components/Panel.jsx';
import StatTile from '../../components/StatTile.jsx';
import TopologyGraph from '../../components/TopologyGraph.jsx';
import Empty from '../../components/Empty.jsx';
import Onboarding from './Onboarding.jsx';
import { useHome, alertsFor } from './useHome.js';
import './home.css';

export default function HomePage(props) {
  const state = useHome(props.role);
  const alerts = createMemo(() => alertsFor(state.data(), state.errors()));
  const healthyNodes = createMemo(
    () => state.data().nodes.filter((node) => node.status === 'online').length,
  );

  onMount(() => {
    state.load();
    const timer = setInterval(state.load, 15000);
    onCleanup(() => clearInterval(timer));
  });

  return (
    <div class="page home-page">
      <PageHeader
        title="Home"
        subtitle="The platform at a glance. Every number is the server's; a source that failed says so."
        actions={
          <>
            <button class="secondary" onClick={() => props.onOpen('docs')}>Getting started</button>
            <button class="primary" onClick={() => props.onOpen('sandboxes')}>New sandbox</button>
          </>
        }
      />

      <Onboarding onOpen={props.onOpen} />

      <div class="stat-row">
        <StatTile
          label="Sandboxes"
          value={state.data().sandboxTotal}
          hint={`${state.data().running} running`}
          onClick={() => props.onOpen('my')}
        />
        <StatTile
          label="Nodes"
          value={state.data().nodes.length}
          hint={`${healthyNodes()} online`}
          onClick={() => props.onOpen('sandboxes')}
        />
        <StatTile
          label="Open windows"
          value={state.data().windows}
          hint="temporary allows"
          tone={state.data().windows > 0 ? 'warn' : undefined}
          onClick={() => props.onOpen('policies')}
        />
        <StatTile
          label="Platform containers"
          value={state.data().components.length}
          hint={`${state.data().components.filter((row) => row.state === 'running').length} running`}
          onClick={() => props.onOpen('system')}
        />
      </div>

      <div class="home-grid">
        <Panel
          title="Alerts"
          subtitle="Act on these first"
          actions={<button class="secondary small" onClick={() => state.load()}>{state.loading() ? 'Refreshing…' : 'Refresh'}</button>}
        >
          <Show
            when={alerts().length > 0}
            fallback={<Empty title="Nothing needs attention" hint="Every source answered and every node and sandbox reports healthy." />}
          >
            <ul class="alert-list">
              <For each={alerts()}>
                {(alert) => (
                  <li class="alert-row" data-tone={alert.tone}>
                    <span class="alert-dot" aria-hidden="true" />
                    <span>
                      <strong>{alert.title}</strong>
                      <span class="muted small">{alert.detail}</span>
                    </span>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </Panel>

        <Panel title="Quick actions" subtitle="The four things people do most">
          <div class="quick-actions">
            <button class="quick-action" onClick={() => props.onOpen('my')}>
              <strong>Open my sandboxes</strong>
              <span class="muted small">Start, stop, and watch your own work.</span>
            </button>
            <button class="quick-action" onClick={() => props.onOpen('models')}>
              <strong>Deploy a model</strong>
              <span class="muted small">Pick a node that fits, then wait for ready.</span>
            </button>
            <button class="quick-action" onClick={() => props.onOpen('policies')}>
              <strong>Write a policy</strong>
              <span class="muted small">Allow one destination, or review the default.</span>
            </button>
            <button class="quick-action" onClick={() => props.onOpen('docs')}>
              <strong>Read the guide</strong>
              <span class="muted small">Recipes for the first hour and the first incident.</span>
            </button>
          </div>
        </Panel>
      </div>

      <Panel
        title="Topology"
        subtitle="Gateways, supervisors, sandboxes, and the destinations in the last 15 minutes"
        actions={<button class="secondary small" onClick={() => props.onOpen('cluster')}>Cluster health</button>}
      >
        <Show
          when={state.data().topology.nodes.length > 0}
          fallback={<Empty title="No topology yet" hint="Add a node and start a sandbox; the graph draws itself from what runs." />}
        >
          <TopologyGraph
            nodes={state.data().topology.nodes.slice(0, 80)}
            edges={state.data().topology.edges}
            onDestination={() => props.onOpen('policies')}
          />
        </Show>
      </Panel>
    </div>
  );
}
