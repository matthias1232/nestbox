// The newest blocked requests, as a small stack in the corner.
//
// It is deliberately not a modal: an operator may be in the middle of editing a
// policy when a denial arrives. The card offers the one safe write (a window),
// a way to the traffic screen, and a way to dismiss; it never changes a rule.

import { For, Show } from 'solid-js';
import { destinationLabel } from './denied.js';
import { useDeniedAlerts } from './useDeniedAlerts.js';
import './alerts.css';

export default function AlertStack(props) {
  const state = useDeniedAlerts({ onStatus: props.onStatus });

  return (
    <Show when={state.alerts().length > 0 || state.notice()}>
      <aside class="alert-stack" aria-live="polite" aria-label="Blocked requests">
        <header class="alert-stack-head">
          <strong>Blocked requests</strong>
          <button class="alert-mute" onClick={state.toggleMute}>
            {state.muted() ? 'Pop-ups off' : 'Mute'}
          </button>
        </header>

        <Show when={state.notice()}>
          <p class="alert-notice small">
            {state.notice()}
            <Show when={state.lastDismissed()}>
              {' '}
              <button class="link tiny" onClick={state.undoDismiss}>Undo</button>
            </Show>
          </p>
        </Show>

        <For each={state.alerts()}>
          {(alert) => (
            <article class="alert-card" data-kind={alert.kind}>
              <div class="alert-card-head">
                <span class="alert-kind">{alert.kind}</span>
                <span class="alert-host mono">{destinationLabel(alert)}</span>
              </div>
              <Show when={alert.reason}>
                <p class="alert-reason muted small">{alert.reason}</p>
              </Show>
              <div class="alert-actions">
                <button
                  class="primary tiny"
                  disabled={state.busyId() === alert.id}
                  onClick={() => state.allow(alert)}
                >
                  {state.busyId() === alert.id ? 'Allowing…' : 'Allow 15 min'}
                </button>
                <button class="secondary tiny" onClick={() => props.onOpenTraffic?.()}>Traffic</button>
                <button class="secondary tiny" onClick={() => props.onOpenSandbox?.(alert.sandboxId)}>Sandbox</button>
                <button class="link tiny" onClick={() => state.dismiss(alert.id)}>Dismiss</button>
              </div>
            </article>
          )}
        </For>
      </aside>
    </Show>
  );
}
