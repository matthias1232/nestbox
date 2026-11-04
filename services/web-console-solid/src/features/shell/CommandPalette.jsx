// Jump to any screen, guide, or record with Ctrl/Cmd+K.
//
// Three filters, and they combine: what kind of thing (screen, guide, sandbox,
// node, model, policy), which state it is in, and the words typed. Screens and
// guides come from the bundle, so they answer before the first request. Records
// come from `GET /search`, which reads only the lists the caller may see.
//
// The palette promises a jump list, not full-text search: a hit is always
// something the console can open.

import { For, Show, createMemo, createSignal, createEffect, on, onCleanup, onMount } from 'solid-js';
import { DOCS } from '../docs/content.js';
import { useRecordSearch } from './useRecordSearch.js';
import { entriesFor, routeEntry } from './paletteEntries.js';

const TYPES = [
  { id: 'all', label: 'Everything' },
  { id: 'screens', label: 'Screens & guides' },
  { id: 'sandbox', label: 'Sandboxes' },
  { id: 'node', label: 'Nodes' },
  { id: 'model', label: 'Models' },
  { id: 'policy', label: 'Policies' },
];

// A state belongs to a kind. Showing "online" while searching sandboxes would
// offer a filter that can only return nothing.
const STATUSES = {
  all: [{ id: '', label: 'Any state' }, { id: 'running', label: 'Running' }, { id: 'installed', label: 'Installed' }],
  screens: [],
  sandbox: [
    { id: '', label: 'Any state' },
    { id: 'running', label: 'Running' },
    { id: 'stopped', label: 'Stopped' },
    { id: 'failed', label: 'Failed' },
  ],
  node: [
    { id: '', label: 'Any state' },
    { id: 'online', label: 'Online' },
    { id: 'degraded', label: 'Degraded' },
    { id: 'offline', label: 'Offline' },
  ],
  model: [
    { id: '', label: 'Any state' },
    { id: 'installed', label: 'Installed' },
    { id: 'installing', label: 'Installing' },
    { id: 'failed', label: 'Failed' },
  ],
  policy: [{ id: '', label: 'Any state' }],
};

export default function CommandPalette(props) {
  const [query, setQuery] = createSignal('');
  const [cursor, setCursor] = createSignal(0);
  const [type, setType] = createSignal('all');
  const [status, setStatus] = createSignal('');
  const records = useRecordSearch(query, type, status);

  const handlers = () => ({
    openRoute: props.onPick,
    openDocs: props.onOpenDocs,
    openSandbox: props.onOpenSandbox,
    openNode: props.onOpenNode,
    openModel: props.onOpenModel,
  });

  const screenRoutes = createMemo(() => (props.routes || []).map(routeEntry));
  const docs = createMemo(() => DOCS.map((doc) => ({
    kind: 'docs',
    id: doc.slug,
    label: doc.title,
    hint: 'Documentation',
    run: (target) => target.openDocs(doc.slug),
  })));
  const statuses = createMemo(() => STATUSES[type()] || []);

  const entries = createMemo(() => entriesFor({
    routes: screenRoutes(),
    docs: docs(),
    hits: records.items(),
    query: query(),
    type: type(),
  }));

  // Reopening is a fresh search, not the previous one with a new word appended.
  createEffect(on(() => props.open, (open) => {
    if (!open) return;
    setQuery('');
    setCursor(0);
    setType('all');
    setStatus('');
  }));

  function chooseType(id) {
    setType(id);
    setStatus('');
    setCursor(0);
  }

  function move(delta) {
    const count = entries().length;
    if (count === 0) return;
    setCursor((cursor() + delta + count) % count);
  }

  function choose(entry) {
    if (!entry) return;
    props.onClose();
    entry.run(handlers());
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
            aria-label="Search screens, guides, and records"
            placeholder="Jump to a screen, a guide, or a record…"
            value={query()}
            onInput={(event) => {
              setQuery(event.currentTarget.value);
              setCursor(0);
            }}
          />

          <div class="palette-filters">
            <div class="palette-chips" role="group" aria-label="Filter by kind">
              <For each={TYPES}>
                {(option) => (
                  <button
                    class="palette-chip"
                    aria-pressed={type() === option.id}
                    onClick={() => chooseType(option.id)}
                  >
                    {option.label}
                  </button>
                )}
              </For>
            </div>
            <Show when={statuses().length > 1}>
              <div class="palette-chips" role="group" aria-label="Filter by state">
                <For each={statuses()}>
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
                {records.loading()
                  ? 'Searching…'
                  : query().trim().length < 2 && type() !== 'screens'
                    ? 'Type at least two characters to search records.'
                    : `Nothing matches “${query()}”.`}
              </li>
            </Show>
            <Show when={records.error()}>
              <li class="palette-empty muted small">Search unavailable: {records.error()}</li>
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
