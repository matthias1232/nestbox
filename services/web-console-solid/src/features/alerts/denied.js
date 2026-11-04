// The pure part of the denial stack: what counts as an alert, and what the
// stack keeps.
//
// The stream is noisy by nature. A popup for every request would be worse than
// no popup, so only a `deny` with a sandbox is an alert, the same event twice is
// one card, and the stack is capped. All of that is decided here, where a test
// can see it without a browser.

/** The most cards the stack shows at once. */
export const MAX_ALERTS = 3;

/**
 * One telemetry frame as an alert, or `null` when it is not a denial.
 *
 * The frame is coarser than the stored row: a DNS event carries `hostname`, a
 * network event carries `destination` or `host`, and only an MCP event carries
 * `app_protocol`.
 */
export function deniedToAlert(event) {
  if (!event || event.decision !== 'deny' || !event.sandbox_id) return null;

  const isDns = event.kind === 'dns';
  const host = isDns ? event.hostname : event.destination || event.host;
  if (!host) return null;

  return {
    id: event.id || `${event.sandbox_id}:${host}:${event.port ?? ''}:${event.ts ?? ''}`,
    sandboxId: event.sandbox_id,
    host,
    port: isDns ? null : (event.port ?? null),
    kind: isDns ? 'dns' : event.app_protocol === 'mcp' ? 'mcp' : 'network',
    reason: event.reason || (event.rule_name ? `rule ${event.rule_name}` : null),
    ts: event.ts || null,
  };
}

/** Add an alert to the front, drop a duplicate, and keep the stack bounded. */
export function addAlert(alerts, alert, max = MAX_ALERTS) {
  if (!alert) return alerts;
  const without = (alerts || []).filter((entry) => entry.id !== alert.id);
  return [alert, ...without].slice(0, max);
}

/** Remove one card. */
export function removeAlert(alerts, id) {
  return (alerts || []).filter((entry) => entry.id !== id);
}

/** How a destination reads in one line: `host:port`, or `host (dns)`. */
export function destinationLabel(alert) {
  if (!alert) return '';
  if (alert.kind === 'dns') return `${alert.host} (dns)`;
  return alert.port ? `${alert.host}:${alert.port}` : alert.host;
}
