// A modal question with named answers.
//
// The caller supplies the buttons, because "turn everything off" and "delete this
// rule" need different words, and the component must not guess a verb.
//
// With `askReason` the dialog also offers one optional sentence of why. It is
// handed to every answer (`onClick(reason)`), so a destructive action can write
// it into the audit without a second dialog. An empty answer is the same as none.

import { createEffect, createSignal, For, onCleanup, Show } from 'solid-js';

import '../styles/controls.css';

const REASON_LIMIT = 500;

export default function ConfirmDialog(props) {
  const [reason, setReason] = createSignal('');

  // Every opening starts with an empty field: a note from an earlier question
  // recorded on this one would be a lie.
  createEffect(() => {
    if (props.open) setReason('');
  });

  createEffect(() => {
    if (!props.open) return;
    const onKey = (event) => {
      if (event.key === 'Escape') props.onClose?.();
    };
    window.addEventListener('keydown', onKey);
    onCleanup(() => window.removeEventListener('keydown', onKey));
  });

  return (
    <Show when={props.open}>
      <div class="nb-dialog-backdrop" onClick={() => props.onClose?.()} />
      <div class="nb-dialog" role="dialog" aria-modal="true">
        <h3>{props.title}</h3>
        <div class="nb-dialog-body">
          {props.children}
          <Show when={props.askReason}>
            <label class="field">
              <span>Reason (optional)</span>
              <textarea
                class="input"
                rows="2"
                maxLength={REASON_LIMIT}
                placeholder="Why? It is kept in the audit."
                value={reason()}
                onInput={(event) => setReason(event.currentTarget.value)}
              />
              <small class="muted">
                {reason().length}/{REASON_LIMIT} characters, stored in the audit entry.
              </small>
            </label>
          </Show>
        </div>
        <div class="nb-dialog-actions">
          <For each={props.actions || []}>
            {(action) => (
              <button
                type="button"
                class={action.tone || 'secondary'}
                disabled={Boolean(action.disabled)}
                onClick={() => action.onClick?.(reason().trim())}
              >
                {action.label}
              </button>
            )}
          </For>
        </div>
      </div>
    </Show>
  );
}
