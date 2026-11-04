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

  const port = isDns ? null : (event.port ?? null);
  return {
    key: alertKey(event.sandbox_id, host, port),
    count: 1,
    id: event.id || `${event.sandbox_id}:${host}:${event.port ?? ''}:${event.ts ?? ''}`,
    sandboxId: event.sandbox_id,
    host,
    port: isDns ? null : (event.port ?? null),
    kind: isDns ? 'dns' : event.app_protocol === 'mcp' ? 'mcp' : 'network',
    reason: event.reason || (event.rule_name ? `rule ${event.rule_name}` : null),
    ts: event.ts || null,
  };
}

/** One destination of one sandbox, whatever the number of attempts. */
export function alertKey(sandboxId, host, port) {
  return `${sandboxId}|${host}|${port ?? ''}`;
}

/**
 * Add an alert to the front and keep the stack bounded.
 *
 * A sandbox retries a refused request, so the same destination arrives again
 * and again. It stays one card with a counter; a second card per attempt is how
 * the stack ends up covering the work area.
 */
export function addAlert(alerts, alert, max = MAX_ALERTS) {
  if (!alert) return alerts;
  const key = alert.key || alert.id;
  const same = (alerts || []).find((entry) => (entry.key || entry.id) === key);
  const without = (alerts || []).filter((entry) => (entry.key || entry.id) !== key);
  const merged = same ? { ...alert, count: (same.count || 1) + (alert.count || 1) } : alert;
  return [merged, ...without].slice(0, max);
}

/** Whether a destination is still in its quiet period. */
export function isSnoozed(snoozed, key, now = Date.now()) {
  const until = snoozed?.[key];
  return typeof until === 'number' && until > now;
}

/** Remove one card. */
export function removeAlert(alerts, id) {
  return (alerts || []).filter((entry) => entry.id !== id);
}

/** How a destination reads in one line: `host:port`, or `host (dns)`. */
export function destinationLabel(alert) {
  if (!alert) return '';
  const base = alert.kind === 'dns'
    ? `${alert.host} (dns)`
    : alert.port ? `${alert.host}:${alert.port}` : alert.host;
  return alert.count > 1 ? `${base} ×${alert.count}` : base;
}
