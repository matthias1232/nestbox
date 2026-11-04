// The records behind the palette: one debounced request, cancelled when the
// query or the filters change again.
//
// A request per keystroke would make the palette the busiest client in the
// console. The debounce is short enough to feel live and long enough that a
// typed word is one call. A kind filter of "screens" never reaches the server,
// because the menu and the guides are already in the bundle.

import { createEffect, createSignal, onCleanup } from 'solid-js';
import * as api from '../../api/search.js';

const DELAY_MS = 220;
const MIN_LENGTH = 2;

export function useRecordSearch(query, type, status) {
  const [items, setItems] = createSignal([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal(null);

  createEffect(() => {
    const needle = query().trim();
    const kind = type();
    const state = status();

    if (kind === 'screens' || needle.length < MIN_LENGTH) {
      setItems([]);
      setError(null);
      setLoading(false);
      return;
    }

    let cancelled = false;
    const timer = setTimeout(async () => {
      setLoading(true);
      setError(null);
      try {
        const page = await api.search({
          q: needle,
          types: kind === 'all' ? undefined : kind,
          status: state,
          limit: 20,
        });
        if (!cancelled) setItems(page.items || []);
      } catch (failure) {
        if (!cancelled) {
          setItems([]);
          setError(failure.message);
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    }, DELAY_MS);

    onCleanup(() => {
      cancelled = true;
      clearTimeout(timer);
    });
  });

  return { items, loading, error };
}
