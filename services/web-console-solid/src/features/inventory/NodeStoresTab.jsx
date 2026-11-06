// The data stores of one node: where its persistent roots live, and how full each one is
// (ADR 0073).
//
// The foundation shows the tab so the node page's structure is visible. D05 replaces the
// body in place with the used/free bars and the move action.

export default function NodeStoresTab(props) {
  return (
    <div class="inv-tab">
      <p class="muted">
        Every node has at least one data store, <span class="mono">default</span>, at today's
        persistent base. A second disk becomes a second store without recreating the runner.
      </p>
      <p class="notice">Being built.</p>
      {props.nodeName ? <p class="muted small">Node: <span class="mono">{props.nodeName}</span></p> : null}
    </div>
  );
}
