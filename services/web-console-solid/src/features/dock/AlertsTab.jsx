// Alerts tab of the dock: every open refused destination as a row with its answers.
//
// The head line names the pop-up state (on / muted until 15:40 / muted) with a toggle, because
// the tab is what is left when the pop-ups are silent: the rows keep listing every open alert,
// muted or not, and the bell keeps its count. A row stands for one sandbox and destination with
// its attempts on it (alertCards.js), and "Show pop-ups again" undoes "Hide all" — the
// destinations that were hidden, ignored or allowed come back before their ten minutes are up.
import { For, Show } from 'solid-js';
import AlertPopup from '../../components/AlertPopup.jsx';
import { navigate, paths } from '../../routing.js';
import { useUi } from '../../state/ui.jsx';
import { useAlerts } from './useAlerts.js';

/** The clock time of a timed mute, or '' when the moment is missing. */
function clockTime(ms) {
  if (!Number.isFinite(ms)) return '';
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

export default function AlertsTab() {
  const ui = useUi();
  const alerts = useAlerts();
  const muted = () => ui.alerts.popups() === 'off';
  const state = () => {
    const until = ui.alerts.popupEnds();
    if (until) return `on until ${clockTime(until)}`;
    return ui.alerts.popups() === 'on' ? 'on' : 'off';
  };
  return (
    <>
      <div class="dock-tools alert-popup-state">
        <span class="muted small">Pop-ups: <span class="mono">{state()}</span></span>
        <span class="alert-actions">
          <Show when={ui.alerts.quietCount() > 0}>
            <button
              class="ghost tiny"
              title="Bring back the destinations you hid, ignored or allowed"
              onClick={() => alerts.showAll()}
            >
              Show pop-ups again · {ui.alerts.quietCount()}
            </button>
          </Show>
          <button
            class="ghost tiny"
            onClick={() => ui.alerts.setPopups(muted() ? { until: Date.now() + 60 * 60 * 1000 } : 'off')}
          >
            {muted() ? 'Pop-ups on for an hour' : 'Pop-ups off'}
          </button>
        </span>
      </div>
      <Show
        when={alerts.cards().length}
        fallback={<p class="muted">No refused connections are waiting. Blocked destinations appear here; the bell counts them, and pop-ups are opt-in.</p>}
      >
        <div class="dock-tools">
          <span class="muted small">{alerts.cards().length} open</span>
          <button class="ghost tiny" onClick={() => alerts.ignoreAll()}>Ignore all for this session</button>
        </div>
        <table class="dock-table">
          <thead><tr><th>Destination</th><th>Sandbox</th><th>Channel</th><th>Seen</th><th>Answer</th></tr></thead>
          <tbody>
            <For each={alerts.cards()}>
              {(alert) => (
                <AlertPopup
                  inline
                  alert={alert}
                  busy={!!alerts.busy()[alert.id]}
                  result={alerts.done()[alert.id]}
                  onAllowNow={() => alerts.answer(alert, 'now')}
                  onAllowFor={(minutes) => alerts.answer(alert, String(minutes))}
                  onDraft={() => alerts.answer(alert, 'draft')}
                  onIgnore={() => alerts.answer(alert, 'ignore')}
                  onOpenSandbox={() => navigate(paths.sandbox(alert.sandbox_id))}
                />
              )}
            </For>
          </tbody>
        </table>
      </Show>
    </>
  );
}
