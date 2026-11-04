// Jump to any screen, guide, or sandbox with Ctrl/Cmd+K.
//
// The palette is a filtered list, not a search engine. Screens and guides come
// from the menu and the shipped documentation, so a hit is always something the
// console can open without a request. Sandboxes come from the same paged
// endpoint the list uses, read once when the palette opens, so typing never
// turns into a request per letter.
//
// Type and status are two independent filters: narrowing to "sandboxes" and
// "running" is the common way to find the box a person means.

import { For, Show, createMemo, createSignal, createEffect, on, onCleanup, onMount } from 'solid-js';
import { DOCS } from '../docs/content.js';
import { usePaletteSearch, filterSandboxes } from './usePaletteSearch.js';

const TYPES = [
  { id: 'all', label: 'Everything' },
  { id: 'screens', label: 'Screens & guides' },
  { id: 'sandboxes', label: 'Sandboxes' },
];

const STATUSES = [
  { id: '', label: 'Any state' },
  { id: 'running', label: 'Running' },
  { id: 'stopped', label: 'Stopped' },
];

export default function CommandPalette(props) {
  const search = usePaletteSearch();
  const [query, setQuery] = createSignal('');
  const [cursor, setCursor] = createSignal(0);
  const [type, setType] = createSignal('all');
  const [status, setStatus] = createSignal('');

  createEffect(on(() => props.open, (open) => {
    if (open) {
      setQuery('');
      setCursor(0);
      search.load();
    }
  }));

  const screenEntries = createMemo(() => {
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
    return [...routes, ...docs];
  });

  const sandboxEntries = createMemo(() => filterSandboxes(search.items(), query(), status())
    .map((box) => ({
      kind: 'sandbox',
      id: box.id,
      label: box.name,
      hint: box.status || 'sandbox',
      run: () => props.onOpenSandbox(box.id),
    })));

  const entries = createMemo(() => {
    const needle = query().trim().toLowerCase();
    const screens = type() === 'sandboxes'
      ? []
      : screenEntries().filter((entry) => !needle || `${entry.label} ${entry.hint}`.toLowerCase().includes(needle));
    const boxes = type() === 'screens' ? [] : sandboxEntries();
    return [...screens, ...boxes];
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
            aria-label="Search screens, guides, and sandboxes"
            placeholder="Jump to a screen, a guide, or a sandbox…"
            value={query()}
            onInput={(event) => {
              setQuery(event.currentTarget.value);
              setCursor(0);
            }}
          />

          <div class="palette-filters">
            <div class="palette-chips" role="group" aria-label="Filter by type">
              <For each={TYPES}>
                {(option) => (
                  <button
                    class="palette-chip"
                    aria-pressed={type() === option.id}
                    onClick={() => { setType(option.id); setCursor(0); }}
                  >
                    {option.label}
                  </button>
                )}
              </For>
            </div>
            <Show when={type() !== 'screens'}>
              <div class="palette-chips" role="group" aria-label="Filter by state">
                <For each={STATUSES}>
                  {(option) => (
                    <button
                      class="palette-chip"
                      aria-pressed={status() === option.id}
                      onClick={() => { setStatus(option.id); setCursor(0); }}
                    >
                      {option.label}
                    </button>
                  )}
                </For>
              </div>
            </Show>
          </div>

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
              <li class="palette-empty muted small">
                {search.loading() ? 'Reading sandboxes…' : `Nothing matches “${query()}”.`}
              </li>
            </Show>
            <Show when={search.error()}>
              <li class="palette-empty muted small">Sandboxes unavailable: {search.error()}</li>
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
