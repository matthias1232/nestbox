// Gateways: the network gateways of this data center (ADR 0072).
//
// This page is the foundation's placeholder. It renders the structure the operator will
// use — a list, one row per gateway — and says plainly that the actions are still being
// built. G06 replaces the body in place.

export default function GatewaysPage() {
  return (
    <section class="page">
      <p class="eyebrow">Setup</p>
      <h1>Gateways</h1>
      <p class="muted">
        A network gateway is a node that hubs its own nodes over its own overlay. The
        control plane is the first one, named <span class="mono">hub</span>.
      </p>
      <p class="notice">Being built. The list, the add wizard and the peer table land with the gateways package.</p>
    </section>
  );
}
