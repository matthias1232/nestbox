// The records the command palette can find.
//
// The palette is first a jump list over screens and guides, which needs no
// network. This hook adds the one record type the console can search cheaply:
// sandboxes, through the same paged endpoint the list uses. It reads on open,
// not on every keystroke, so typing never turns into a request per letter.

import { createSignal } from 'solid-js';
import * as sandboxes from '../../api/sandboxes.js';

export function usePaletteSearch() {
  const [items, setItems] = createSignal([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal(null);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const page = await sandboxes.list({ limit: 50 });
      setItems(page.items || []);
    } catch (failure) {
      setItems([]);
      setError(failure.message);
    } finally {
      setLoading(false);
    }
  }

  return { items, loading, error, load };
}

/** Filter the loaded sandboxes by name, optionally by lifecycle state. */
export function filterSandboxes(items, query, status) {
  const needle = (query || '').trim().toLowerCase();
  return (items || [])
    .filter((box) => !status || box.status === status)
    .filter((box) => !needle || String(box.name || '').toLowerCase().includes(needle))
    .slice(0, 20);
}
