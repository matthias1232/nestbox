// The home screen's data: one read of every source, composed into the numbers
// and the alerts the page shows.
//
// The reads run together and each may fail alone: a broken traffic stream must
// not blank the sandbox count. Every failure is kept as an alert, so "the source
// is down" is visible instead of looking like a zero.

import { createSignal } from 'solid-js';
import * as sandboxes from '../../api/sandboxes.js';
import * as nodesApi from '../../api/nodes.js';
import * as systemApi from '../../api/system.js';
import * as cluster from '../../api/cluster.js';
import * as control from '../../api/control.js';
import { RANK } from '../../navigation.js';

const EMPTY = {
  sandboxes: [],
  sandboxTotal: 0,
  running: 0,
  nodes: [],
  components: [],
  topology: { nodes: [], edges: [] },
  windows: 0,
};

export function useHome(role) {
  const [data, setData] = createSignal(EMPTY);
  const [loading, setLoading] = createSignal(false);
  const [errors, setErrors] = createSignal([]);

  // The system containers are operator-only in the menu. Asking for them as a
  // viewer would turn a permission into an alert, which is noise, not a fault.
  const maySeeSystem = () => (RANK[role] ?? 0) >= RANK.operator;

  async function load() {
    setLoading(true);
    const [boxes, nodeList, components, graph, summaries] = await Promise.allSettled([
      sandboxes.list({ limit: 50 }),
      nodesApi.list(),
      maySeeSystem() ? systemApi.components() : Promise.resolve({ items: [] }),
      cluster.topology('15m'),
      control.overview(),
    ]);

    const failures = [];
    const value = (result, name, fallback) => {
      if (result.status === 'fulfilled') return result.value;
      failures.push(`${name}: ${result.reason?.message || 'unavailable'}`);
      return fallback;
    };

    const boxPage = value(boxes, 'Sandboxes', { items: [], total_estimate: 0 });
    const nodePage = value(nodeList, 'Nodes', { items: [] });
    const componentPage = value(components, 'System containers', { items: [] });
    const graphPage = value(graph, 'Topology', { nodes: [], edges: [] });
    const summaryList = value(summaries, 'Sandbox control', []);

    const items = boxPage.items || [];
    const nodeItems = nodePage.items || [];
    const componentItems = componentPage.items || [];
    // The endpoint answers a bare array; a proxy or an older server may answer
    // the collection envelope. Accept both rather than crash on the difference.
    const summaryRows = Array.isArray(summaryList) ? summaryList : (summaryList?.items || []);
    const windows = summaryRows.reduce(
      (sum, entry) => sum + (entry.windows || []).length,
      0,
    );

    setData({
      sandboxes: items,
      sandboxTotal: boxPage.total_estimate ?? items.length,
      running: items.filter((box) => box.status === 'running').length,
      nodes: nodeItems,
      components: componentItems,
      topology: { nodes: graphPage.nodes || [], edges: graphPage.edges || [] },
      windows,
    });
    setErrors(failures);
    setLoading(false);
  }

  return { data, loading, errors, load };
}

/**
 * The alerts the home screen shows, in the order a person should act on them.
 *
 * A source that failed is an alert of its own; then offline nodes, then
 * unhealthy sandboxes, then platform containers that are not running. The list
 * is capped so the panel stays a summary and never pages.
 */
export function alertsFor(data, errors) {
  const alerts = [];

  for (const message of errors || []) {
    alerts.push({ tone: 'bad', title: 'A source could not be read', detail: message });
  }
  for (const node of data.nodes || []) {
    if (node.status === 'offline' || node.status === 'degraded') {
      alerts.push({
        tone: node.status === 'offline' ? 'bad' : 'warn',
        title: `Node ${node.name} is ${node.status}`,
        detail: node.kind ? `${node.kind} node` : 'no node kind reported',
      });
    }
  }
  for (const box of data.sandboxes || []) {
    if (box.health && box.health !== 'healthy') {
      alerts.push({
        tone: box.health === 'unhealthy' ? 'bad' : 'warn',
        title: `Sandbox ${box.name} reports ${box.health}`,
        detail: box.node_name ? `on ${box.node_name}` : 'placement unknown',
      });
    }
  }
  for (const component of data.components || []) {
    if (component.state && component.state !== 'running') {
      alerts.push({
        tone: 'warn',
        title: `Container ${component.name || component.service} is ${component.state}`,
        detail: component.health || 'the platform container is not running',
      });
    }
  }

  return alerts.slice(0, 12);
}
