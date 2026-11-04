// The pure part of a multi-node model install.
//
// A wizard that installs on twenty nodes is mostly a list of promises. This file
// decides which nodes are selected, what the per-node status means, and how a
// summary reads; the component does the calls and nothing else. Keeping it here
// means the interesting cases — a failed node, a retry, a partial run — are
// testable without a browser.

/** The nodes a selection names, in the order the list showed them. */
export function selectedNodes(nodes, selectedIds) {
  const wanted = new Set(selectedIds || []);
  return (nodes || []).filter((node) => wanted.has(node.name));
}

/** One row per node before anything starts. */
export function planInstall(nodeNames) {
  return (nodeNames || []).map((node) => ({ node, status: 'pending', message: '' }));
}

/** The next row to run: the first one still pending or failed. */
export function nextPending(rows) {
  return (rows || []).find((row) => row.status === 'pending' || row.status === 'failed') || null;
}

/** Turn failed rows back into pending so a retry runs only what failed. */
export function resetFailed(rows) {
  return (rows || []).map((row) => (row.status === 'failed' ? { ...row, status: 'pending', message: '' } : row));
}

/** Mark one node's outcome. A message is kept only when there is one. */
export function applyResult(rows, node, outcome) {
  return (rows || []).map((row) => (
    row.node === node
      ? { ...row, status: outcome.status, message: outcome.message || '' }
      : row
  ));
}

/** How a run reads: how many answered, failed, or are still to do. */
export function summarize(rows) {
  const count = (status) => (rows || []).filter((row) => row.status === status).length;
  return {
    total: (rows || []).length,
    ok: count('ok'),
    failed: count('failed'),
    pending: count('pending') + count('running'),
    done: (rows || []).length > 0 && count('pending') + count('running') === 0,
  };
}

/**
 * A model's install verdict for a node, when the catalogue was classified
 * against a different one.
 *
 * The server decides; this only decides what to say before the call. `unknown`
 * means the catalogue had no answer for that node, which is not a refusal.
 */
export function fitNote(item, nodeName, classifiedFor) {
  if (!item) return 'unknown';
  if (!classifiedFor || classifiedFor === nodeName) {
    return item.fit?.fit || 'unknown';
  }
  return 'unknown';
}
