// AlertStack: mounted once by the Shell. Starts the shared alert polling, shows up to three
// pop-ups top-right (older ones live only in the dock's Alerts tab).
//
// Pop-ups are presentation only (U05): muting them renders nothing, and a hidden card goes quiet
// for ten minutes (ui.alerts.isQuiet) — in this window and after a reload. Neither touches
// `alerts.open()`, so the bell keeps counting the refusals that are still waiting. One card stands
// for one sandbox and destination, with the number of attempts on it (alertCards.js), and "Hide
// all" clears the whole stack in one click. Each card also leaves by itself after 12 s.
import { For, Show, createSignal, createEffect, on, onCleanup, onMount } from 'solid-js';
import '../../styles/dock.css';
import AlertPopup from '../../components/AlertPopup.jsx';
import { navigate, parsePath, paths } from '../../routing.js';
import { useUi } from '../../state/ui.jsx';
import { useAlerts } from './useAlerts.js';

/** How long one pop-up card stays before it hides itself, in milliseconds. */
export const HIDE_AFTER_MS = 12000;

/** Routes that show a picture or a prompt: a card in their corner is in the way. */
const WORK_SURFACES = new Set(['admin', 'box', 'desktop', 'terminal']);

export default function AlertStack() {
  const ui = useUi();
  const alerts = useAlerts({ run: true });
  const [fresh, setFresh] = createSignal(new Set());
  // A pop-up over the desktop is what made the console unusable: the operator was
  // reading a screen, not a table. On those routes the bell still counts and flashes,
  // and the list is one click away.
  const [kind, setKind] = createSignal(parsePath(window.location.pathname).kind);
  onMount(() => {
    const read = () => setKind(parsePath(window.location.pathname).kind);
    window.addEventListener('popstate', read);
    onCleanup(() => window.removeEventListener('popstate', read));
  });
  const shown = () =>
    ui.alerts.popups() === 'off' || WORK_SURFACES.has(kind())
      ? []
      : alerts.cards().filter((alert) => !ui.alerts.isQuiet(alert)).slice(0, 3);

  // A newly seen alert plays the 600 ms flash once.
  let seen = new Set();
  createEffect(on(shown, (list) => {
    const added = list.filter((a) => !seen.has(a.id)).map((a) => a.id);
    seen = new Set(list.map((a) => a.id));
    if (added.length && seen.size > added.length) {
      setFresh(new Set(added));
      setTimeout(() => setFresh(new Set()), 700);
    }
  }));

  // Every visible card hides itself after 12 s, and a card hidden that way stays quiet for ten
  // minutes: without the quiet mark the next poll would put it straight back, all evening.
  // The timer dies with the card or the component.
  const hideTimers = new Map();
  createEffect(on(shown, (list) => {
    const visible = new Set(list.map((alert) => alert.id));
    for (const [id, timer] of hideTimers) {
      if (!visible.has(id)) {
        clearTimeout(timer);
        hideTimers.delete(id);
      }
    }
    for (const alert of list) {
      if (hideTimers.has(alert.id)) continue;
      const timer = setTimeout(() => {
        hideTimers.delete(alert.id);
        ui.alerts.quietOne(alert);
      }, HIDE_AFTER_MS);
      hideTimers.set(alert.id, timer);
    }
  }));
  onCleanup(() => {
    for (const timer of hideTimers.values()) clearTimeout(timer);
    hideTimers.clear();
  });

  return (
    <div class="alert-stack" aria-live="polite">
      <Show when={shown().length > 0}>
        <button
          class="secondary tiny"
          title="Hide every pop-up for ten minutes; the bell keeps counting"
          onClick={() => alerts.hideAll()}
        >
          Hide all
        </button>
      </Show>
      <For each={shown()}>
        {(alert) => (
          <div classList={{ 'alert-flash': fresh().has(alert.id) }}>
            <AlertPopup
              alert={alert}
              busy={!!alerts.busy()[alert.id]}
              result={alerts.done()[alert.id]}
              onAllowNow={() => alerts.answer(alert, 'now')}
              onAllowFor={(minutes) => alerts.answer(alert, String(minutes))}
              onDraft={() => alerts.answer(alert, 'draft')}
              onIgnore={() => alerts.answer(alert, 'ignore')}
              onOpenSandbox={() => navigate(paths.sandbox(alert.sandbox_id))}
              onHide={() => ui.alerts.quietOne(alert)}
            />
          </div>
        )}
      </For>
    </div>
  );
}
