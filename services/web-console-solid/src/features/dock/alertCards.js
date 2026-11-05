// The cards of the alert stack, as pure functions (the stack only renders the result).
//
// The server already groups one destination per sandbox, but the live stream can deliver the same
// destination again under a fresh id — a new `first_at`, an answer that failed and was retried, a
// second data center's poll landing on top. Two cards for one refusal is how the stack covers the
// work area, so "one card per sandbox and destination, with the number of attempts on it" is
// decided here, where a test can see it without a browser.
import { destinationKey } from '../../state/alertMute.js';

/** The attempts one alert stands for; anything unreadable counts as one. */
function attempts(alert) {
  const count = Number(alert?.count);
  return Number.isFinite(count) && count > 0 ? count : 1;
}

/** The moment of an ISO time in milliseconds, or 0 when it is missing or unreadable. */
function moment(iso) {
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : 0;
}

/** The earlier of two ISO times, keeping the one that exists. */
function earlier(left, right) {
  if (!left) return right ?? null;
  if (!right) return left;
  return moment(right) < moment(left) ? right : left;
}

/** The later of two ISO times, keeping the one that exists. */
function later(left, right) {
  if (!left) return right ?? null;
  if (!right) return left;
  return moment(right) > moment(left) ? right : left;
}

// One card per sandbox and destination: the count of every alert it stands for, the first and the
// last sighting, and the fields of its newest alert (the id, so the answers, the busy flag and the
// result still find their alert). The newest card comes first; an alert without a destination is
// dropped, because it has nothing to name.
export function groupAlerts(list) {
  const cards = new Map();
  for (const alert of Array.isArray(list) ? list : []) {
    const key = destinationKey(alert);
    if (!key) continue;
    const known = cards.get(key);
    if (!known) {
      cards.set(key, { ...alert, count: attempts(alert) });
      continue;
    }
    cards.set(key, {
      ...known,
      count: known.count + attempts(alert),
      first_at: earlier(known.first_at, alert.first_at),
      last_at: later(known.last_at, alert.last_at),
    });
  }
  return [...cards.values()].sort((a, b) => moment(b.last_at) - moment(a.last_at));
}
