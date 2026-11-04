// Jump to any screen or documentation page with Ctrl/Cmd+K.
//
// The palette is a filtered list, not a search engine: it matches the labels of
// the menu and the docs, so a hit is always something the console can actually
// open. A real search would need a server endpoint; this is the useful half
// that works offline and cannot promise more than it has.

import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { DOCS } from '../docs/content.js';

export default function CommandPalette(props) {
  const [query, setQuery] = createSignal('');
  const [cursor, setCursor] = createSignal(0);

  const entries = createMemo(() => {
    const routes = (props.routes || []).map((route) => ({
      kind: 'route',
      id: route.id,
      label: route.label,
      hint: route.group,
      run: () => props.onPick(route.id),
    }));
    const docs = DOCS.map((doc) => ({
      kind: 'docs',
      id: doc.slug,
      label: doc.title,
      hint: 'Documentation',
      run: () => props.onOpenDocs(doc.slug),
    }));
    const all = [...routes, ...docs];
    const needle = query().trim().toLowerCase();
    if (!needle) return all;
    return all.filter((entry) =>
      `${entry.label} ${entry.hint}`.toLowerCase().includes(needle),
    );
  });

  function move(delta) {
    const count = entries().length;
    if (count === 0) return;
    setCursor((cursor() + delta + count) % count);
  }

  function choose(entry) {
    if (!entry) return;
    props.onClose();
    entry.run();
  }

  function onKey(event) {
    if (!props.open) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      props.onClose();
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      move(1);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      move(-1);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      choose(entries()[cursor()]);
    }
  }

  onMount(() => window.addEventListener('keydown', onKey));
  onCleanup(() => window.removeEventListener('keydown', onKey));

  return (
    <Show when={props.open}>
      <div class="palette-backdrop" onClick={props.onClose}>
        <div
          class="palette"
          role="dialog"
          aria-modal="true"
          aria-label="Command palette"
          onClick={(event) => event.stopPropagation()}
        >
          <input
            class="palette-input"
            autofocus
            placeholder="Jump to a screen or a guide…"
            value={query()}
            onInput={(event) => {
              setQuery(event.currentTarget.value);
              setCursor(0);
            }}
          />
          <ul class="palette-list" role="listbox">
            <For each={entries()}>
              {(entry, index) => (
                <li
                  role="option"
                  aria-selected={index() === cursor()}
                  class="palette-entry"
                  classList={{ active: index() === cursor() }}
                  onMouseEnter={() => setCursor(index())}
                  onClick={() => choose(entry)}
                >
                  <span>{entry.label}</span>
                  <span class="palette-hint">{entry.hint}</span>
                </li>
              )}
            </For>
            <Show when={entries().length === 0}>
              <li class="palette-empty muted small">Nothing matches “{query()}”.</li>
            </Show>
          </ul>
          <p class="palette-foot muted small">
            <kbd>↑</kbd> <kbd>↓</kbd> move · <kbd>Enter</kbd> open · <kbd>Esc</kbd> close
          </p>
        </div>
      </div>
    </Show>
  );
}
