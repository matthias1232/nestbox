// The ways an operator reaches this node: via its gateway, over the overlay, or on its LAN
// (ADR 0072, section 3).
//
// The foundation shows the tab so the node page's structure is visible. G08 replaces the
// body in place with the three literal answers and the client-profile download.

export default function NodeAccessTab(props) {
  return (
    <div class="inv-tab">
      <p class="muted">
        This tab answers up to three ways to reach <span class="mono">{props.nodeName || 'this node'}</span>:
        through its gateway, over the overlay with a personal WireGuard profile, or directly
        on its LAN. Every way comes with commands that can be pasted verbatim.
      </p>
      <p class="notice">Being built.</p>
    </div>
  );
}
