// What an operator can conclude from a gateway sandbox's egress decisions.
//
// OpenShell's supervisor dials the egress proxy from the host's own network
// namespace, so Envoy sees neither the sandbox's address nor a name it could
// resolve to one. The decision is stored with no sandbox id, no alert is
// raised, and a window or an allow-all (which are keyed by sandbox) does not
// answer it (ADR 0052, amendment 2026-11-05). The page says that in one
// sentence rather than letting a refused row look like a rule that failed.

export const GATEWAY_EGRESS_LIMIT =
  'Egress decisions cannot be attributed to this OpenShell gateway sandbox yet: ' +
  'its connections reach the proxy without a sandbox identity, so a refusal raises ' +
  'no alert and a window or allow-all does not answer it; only a rule in the ' +
  'gateway policy changes what it may reach.';

// The runtime a summary row reports; `openshell` is the gateway.
export function isGatewaySandbox(sandbox) {
  return sandbox?.runtime_kind === 'openshell';
}

// The one sentence for a gateway sandbox, or null for a Docker sandbox.
export function gatewayEgressLimit(sandbox) {
  return isGatewaySandbox(sandbox) ? GATEWAY_EGRESS_LIMIT : null;
}
