// The shortcut sheet, opened with "?" from anywhere.
//
// It is a sheet rather than a page so the operator does not lose the screen they
// were reading. `Escape` closes it; the sheet says so, because a modal that does
// not name its way out is a trap.

import { For, Show, createEffect, onCleanup } from 'solid-js';
import { SHORTCUTS } from './shortcuts.js';

export default function ShortcutsSheet(props) {
  createEffect(() => {
    if (!props.open) return;
    const onKey = (event) => {
      if (event.key === 'Escape') props.onClose();
    };
    window.addEventListener('keydown', onKey);
    onCleanup(() => window.removeEventListener('keydown', onKey));
  });

  return (
    <Show when={props.open}>
      <div class="palette-backdrop" onClick={props.onClose}>
        <div
          class="shortcut-sheet"
          role="dialog"
          aria-modal="true"
          aria-label="Keyboard shortcuts"
          onClick={(event) => event.stopPropagation()}
        >
          <header class="shortcut-sheet-head">
            <h2>Keyboard shortcuts</h2>
            <button class="secondary tiny" onClick={props.onClose}>Close</button>
          </header>
          <ul class="shortcut-list">
            <For each={SHORTCUTS}>
              {(row) => (
                <li>
                  <span class="shortcut-keys">
                    <For each={row.keys}>
                      {(key, index) => (
                        <>
                          {index() > 0 ? ' ' : ''}
                          <kbd>{key}</kbd>
                        </>
                      )}
                    </For>
                  </span>
                  <span>{row.what}</span>
                </li>
              )}
            </For>
          </ul>
        </div>
      </div>
    </Show>
  );
}
