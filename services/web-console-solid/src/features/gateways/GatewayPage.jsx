// One gateway: peers, nodes, endpoint and the "how to use this" note (ADR 0072).
//
// The foundation renders the shell of the page so the route and the menu are real. G06
// replaces the body in place.

import { navigate, paths } from '../../routing.js';

export default function GatewayPage(props) {
  return (
    <section class="page">
      <p class="eyebrow">Setup · Gateways</p>
      <h1>Gateway {props.id}</h1>
      <p class="muted">
        Peers, nodes and the three attachment patterns are shown on this page once the
        gateways package lands.
      </p>
      <p class="notice">Being built.</p>
      <button type="button" class="secondary" onClick={() => navigate(paths.menu('gateways'))}>
        All gateways
      </button>
    </section>
  );
}
