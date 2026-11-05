// The alert pop-up mute, as pure functions (no DOM, no signals).
//
// `alertPopups` in uiPrefs is 'on', 'off', or { until: <ms epoch> }. The default is 'off': a
// refusal counts, the bell flashes once, and nothing covers the screen the operator is reading.
// The object is "on until then", so a demonstration or a debugging hour ends by itself instead of
// leaving pop-ups on forever. The counter is not part of this file: hiding a pop-up, or leaving
// pop-ups off, leaves `open().length` and the bell untouched.
//
// The second half is the quiet destinations: one destination of one sandbox that was hidden,
// ignored or allowed stays quiet for ten minutes, in this window and after a reload. Both are
// presentation only, and both are the same question — "may this card cover the screen right
// now?" — so they live together.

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

/**
 * The account's stored `alertPopups` in the shape this console stores, or null when the account
 * has none yet.
 *
 * The server row (migration 0091) is the truth and `localStorage` is only its cache, so after
 * sign-in the console adopts whatever the account says. An absent key means "never chosen": the
 * caller keeps its cached choice and publishes it once, instead of overwriting a preference the
 * operator had before the server kept one. A value the server should not have written is treated
 * the same way as an absent one.
 */
export function popupsFromServer(value) {
  if (value === 'on' || value === 'off') return value;
  if (value && typeof value === 'object' && Number.isFinite(value.until)) return { until: value.until };
  return null;
}

// ---- quiet destinations ------------------------------------------------------------------
//
// Answering a refusal, hiding one card, or pressing "Hide all" makes that destination quiet for
// ten minutes: the operator has seen it or dealt with it, and the next poll must not put the same
// card back on the screen. The map is a view preference in `localStorage['nestbox:alert-quiet']`
// — a destination and a moment, never a credential — so a reload does not undo the choice. It is
// a separate key from `nestbox:ui` because a quiet destination is a fact about a refusal that
// expires by itself, not a setting a person picked.

/** The localStorage key of the quiet destinations. */
export const QUIET_KEY = 'nestbox:alert-quiet';

/** How long a destination stays quiet after it was hidden, ignored or allowed, in milliseconds. */
export const QUIET_MS = 10 * 60 * 1000;

/**
 * The key of one destination of one sandbox: `sandbox|host|port`.
 *
 * Two alerts of the same destination share it whatever their id, which is how a retried refusal
 * stays one card with one quiet mark. An alert without a sandbox or a host has no key at all, so
 * a malformed item can never silence a destination it does not name.
 */
export function destinationKey(alert) {
  if (!alert || typeof alert !== 'object') return null;
  const sandbox = alert.sandbox_id;
  const host = alert.host;
  if (!sandbox || !host) return null;
  return `${sandbox}|${host}|${alert.port ?? ''}`;
}

/**
 * The quiet entries that still count at `now`, with every malformed one dropped.
 *
 * A key without a finite moment, a moment that already passed, and anything that is not an
 * object are all "not quiet": a broken preference must not hide a destination forever.
 */
export function pruneQuiet(map, now = Date.now()) {
  const live = {};
  if (!map || typeof map !== 'object' || Array.isArray(map)) return live;
  for (const [key, until] of Object.entries(map)) {
    if (typeof key !== 'string' || key === '') continue;
    if (!Number.isFinite(until) || until <= now) continue;
    live[key] = until;
  }
  return live;
}

/**
 * The quiet map a stored text holds at `now`.
 *
 * An empty, foreign or broken text is an empty map, for the same reason the mute falls back to
 * the counter: an unreadable preference must never silence an alert the operator never saw.
 */
export function readQuiet(text, now = Date.now()) {
  if (typeof text !== 'string' || text === '') return {};
  try {
    return pruneQuiet(JSON.parse(text), now);
  } catch {
    return {};
  }
}

/** The text to store for a quiet map, pruned at `now`; null when nothing is quiet any more. */
export function writeQuiet(map, now = Date.now()) {
  const live = pruneQuiet(map, now);
  return Object.keys(live).length ? JSON.stringify(live) : null;
}

/**
 * Whether `key` is quiet at `now`.
 *
 * A key is `destinationKey(alert)`. An empty key answers false: an alert without a destination
 * is never quiet, it is simply not a card.
 */
export function isQuiet(map, key, now = Date.now()) {
  if (!key || !map || typeof map !== 'object') return false;
  const until = map[key];
  return Number.isFinite(until) && until > now;
}

/** The map with `key` quiet until `QUIET_MS` from `now`; the other entries are kept as they are. */
export function quietFor(map, key, now = Date.now(), ms = QUIET_MS) {
  if (!key) return pruneQuiet(map, now);
  return { ...pruneQuiet(map, now), [key]: now + ms };
}

/** The earliest moment a quiet entry ends (ms epoch), or null when nothing is quiet at `now`. */
export function nextQuietExpiry(map, now = Date.now()) {
  let earliest = null;
  for (const until of Object.values(pruneQuiet(map, now))) {
    if (earliest === null || until < earliest) earliest = until;
  }
  return earliest;
}
