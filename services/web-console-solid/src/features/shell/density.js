// The comfort/compact preference for tables and forms.
//
// It is a display preference, not a credential, so it is the one value the
// console may keep in `localStorage`: losing it on reload would be an
// annoyance, not a security event. Reading is guarded because the storage may
// be blocked by the browser.

const KEY = 'nestbox.density';
const VALUES = ['comfort', 'compact'];

/** The stored density, or `comfort` when nothing usable is stored. */
export function readDensity() {
  try {
    const stored = window.localStorage.getItem(KEY);
    return VALUES.includes(stored) ? stored : 'comfort';
  } catch {
    return 'comfort';
  }
}

/** Apply a density to the document and remember it. Returns the applied value. */
export function applyDensity(value) {
  const next = VALUES.includes(value) ? value : 'comfort';
  document.documentElement.dataset.density = next;
  try {
    window.localStorage.setItem(KEY, next);
  } catch {
    /* a blocked storage only means the choice does not survive a reload */
  }
  return next;
}

/** Flip between the two densities. */
export function toggleDensity(current) {
  return applyDensity(current === 'compact' ? 'comfort' : 'compact');
}
