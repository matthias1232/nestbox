// The alert pop-up mute, as pure functions (no DOM, no signals).
//
// `alertPopups` in uiPrefs is 'on', 'off', or { until: <ms epoch> }. The default is 'off': a
// refusal counts, the bell flashes once, and nothing covers the screen the operator is reading.
// The object is "on until then", so a demonstration or a debugging hour ends by itself instead of
// leaving pop-ups on forever. The counter is not part of this file: hiding a pop-up, or leaving
// pop-ups off, leaves `open().length` and the bell untouched.

/**
 * Resolve a stored `alertPopups` value to 'on' or 'off' at `now` (ms epoch).
 *
 * 'on' is on, `{ until }` is on until that moment, and everything else — including a malformed
 * value — is off, because the counter is the default and an unreadable preference must not start
 * covering the workspace.
 */
export function resolvePopups(value, now = Date.now()) {
  if (value === 'on') return 'on';
  if (value && typeof value === 'object' && Number.isFinite(value.until)) {
    return value.until > now ? 'on' : 'off';
  }
  return 'off';
}

/**
 * The moment a live "on until then" ends (ms epoch), or null.
 *
 * The Alerts tab names that moment ("on until 15:40"); an untimed setting and a moment that
 * already passed answer null, so the tab says "off" or "on" instead of a time in the past.
 */
export function popupsUntil(value, now = Date.now()) {
  if (value && typeof value === 'object' && Number.isFinite(value.until) && value.until > now) {
    return value.until;
  }
  return null;
}
