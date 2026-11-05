// The list under the bell: what is being refused right now, and the answer to each destination.
//
// The bell used to open the dock, which is a screen away from the tab the operator is reading and
// which covers the bottom of the window. This popover opens under the bell, top right, and covers
// nothing else: one row per sandbox and destination with every answer a refusal has (A15).
//
// Each answer is the same call the Alerts tab makes — allow the site, allow exactly, allow for
// 15 minutes or an hour (a quick allow: a normal rule with an end, which the expiry job deletes),
// deny, draft a rule — plus the two that leave the popover: "Open policy" opens the wizard with
// this destination already in the allow list, and the sandbox link opens its traffic tab.
//
// Only when there are no refusals to answer does it say so, and the footer line counts what an
// open window let through although the policy would have blocked it (P5's number), because a
// quiet list inside a bypass window looks like "nothing is being blocked".
import { For, Show, createResource, createSignal } from 'solid-js';

import { ageOf, allowBody, denyBody, draftEvent } from '../../components/alertAnswers.js';
import * as policies from '../../api/policies.js';
import * as trafficApi from '../../api/traffic.js';
import { navigate, paths } from '../../routing.js';
import { useUi } from '../../state/ui.jsx';
import { useAlerts } from './useAlerts.js';
import '../../styles/dock.css';

/** How many rows the popover shows; the dock tab has the whole list. */
const MAX_ROWS = 6;

// The panel hugs the top right corner under the bar and scrolls inside itself: it must never cover
// the work area, only the corner the operator pointed at.
const PANEL = {
  position: 'fixed',
  top: 'calc(var(--topbar-height) + 6px)',
  right: '8px',
  width: 'min(560px, calc(100vw - 16px))',
  'max-height': 'min(70vh, 620px)',
  overflow: 'auto',
  'z-index': '41',
  background: 'var(--bg-raised)',
  border: '1px solid var(--border-strong)',
  'box-shadow': '0 8px 24px rgb(0 0 0 / 45%)',
  padding: 'var(--space-3)',
  display: 'flex',
  'flex-direction': 'column',
  gap: 'var(--space-2)',
};

/** One row, separated from the next by the one-pixel rule the design system uses. */
const ROW = {
  'border-top': '1px solid var(--border)',
  'padding-top': 'var(--space-2)',
  display: 'flex',
  'flex-direction': 'column',
  gap: 'var(--space-1)',
};

/** "example.org:443", or the port-less form a DNS refusal has. */
export function destinationText(alert) {
  const port = Number(alert?.port);
  return Number.isFinite(port) && port > 0 ? `${alert.host}:${port}` : String(alert?.host || '');
}

export default function AlertPopover(props) {
  const ui = useUi();
  const alerts = useAlerts();
  const [busy, setBusy] = createSignal({});
  const [error, setError] = createSignal(null);
  // P5's number: what an open window let through although the policy would have refused it. The
  // alert list is empty in that mode, which would otherwise read as "nothing is blocked".
  const [decisions] = createResource(() => trafficApi.decisions({ window: '15m' }));
  const wouldBlocked = () =>
    (decisions()?.items || [])
      .filter((row) => row.observed_only)
      .reduce((sum, row) => sum + (Number(row.denials) || 0), 0);
  const rows = () => alerts.cards();

  async function answer(alert, choice) {
    setError(null);
    if (choice === 'policy') {
      // Loaded on demand: the wizard is a page of its own, and this popover is part of the
      // shell's bundle. Both callers of a blocked row ask the wizard where it lives, so the
      // address is built once, there.
      const { policyWizardPath } = await import('../policies/PolicyWizard.jsx');
      props.onClose?.();
      navigate(policyWizardPath(alert.sandbox_id, {
        host: alert.host,
        port: alert.port,
        protocol: alert.protocol,
      }));
      return;
    }
    if (choice === 'open') {
      props.onClose?.();
      navigate(paths.sandbox(alert.sandbox_id, 'traffic'));
      return;
    }
    setBusy((map) => ({ ...map, [alert.id]: true }));
    try {
      if (choice === 'site') {
        await policies.allowDestination(alert.sandbox_id, { ...allowBody(alert), cover: 'site' });
      } else if (choice === 'exact') {
        // The API's word for "this destination only": `host` keeps the exact port, `site` widens
        // to every host under the domain.
        await policies.allowDestination(alert.sandbox_id, { ...allowBody(alert), cover: 'host' });
      } else if (choice === '15' || choice === '60') {
        const minutes = choice === '15' ? 15 : 60;
        await policies.quickAllow(alert.sandbox_id, alert.host, alert.port || null, minutes);
      } else if (choice === 'deny') {
        await policies.denyDestination(alert.sandbox_id, denyBody(alert));
      } else if (choice === 'draft') {
        await policies.draftFromEvent(draftEvent(alert), alert.sandbox_id);
      }
      // Answered: this row leaves at once and the bell falls, exactly as the stack's answers do.
      ui.alerts.quietOne(alert);
      ui.alerts.ignore(alert.id);
      ui.toast.show({
        tone: choice === 'deny' ? 'info' : 'ok',
        text: `${choice === 'deny' ? 'Denied' : 'Answered'} ${destinationText(alert)}`,
      });
    } catch (failure) {
      setError(failure.message || 'The answer failed.');
    } finally {
      setBusy((map) => {
        const next = { ...map };
        delete next[alert.id];
        return next;
      });
    }
  }

  return (
    <div class="alert-popover" role="dialog" aria-label="Refused destinations" style={PANEL}>
      <div class="alert-head">
        <strong class="mono small">REFUSED · {rows().length}</strong>
        <button class="ghost tiny" aria-label="Close the alert list" onClick={() => props.onClose?.()}>✕</button>
      </div>
      <Show
        when={rows().length > 0}
        fallback={(
          <p class="muted small">
            Nothing is waiting for an answer in the last 15 minutes. The bell counts the refusals
            that are still open; this list is where they are answered.
          </p>
        )}
      >
        <For each={rows().slice(0, MAX_ROWS)}>
          {(alert) => (
            <article style={ROW}>
              <div class="alert-head">
                <span class="mono small">{destinationText(alert)}</span>
                <span class="badge bad"><i />{Number(alert.count) || 1}×</span>
              </div>
              <p class="muted small">
                {alert.sandbox_name || 'unknown sandbox'} · {alert.channel || 'proxy'} ·{' '}
                {ageOf(alert.last_at)}
              </p>
              <div class="alert-actions">
                <button class="tiny primary" disabled={busy()[alert.id]} onClick={() => answer(alert, 'site')}>Allow site</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, 'exact')}>Allow exactly</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, '15')}>15 min</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, '60')}>1 h</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, 'deny')}>Deny</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, 'draft')}>Draft rule</button>
                <button class="tiny secondary" disabled={busy()[alert.id]} onClick={() => answer(alert, 'policy')}>Open policy</button>
              </div>
              <button class="link tiny" onClick={() => answer(alert, 'open')}>
                Open {alert.sandbox_name || 'the sandbox'} →
              </button>
            </article>
          )}
        </For>
        <Show when={rows().length > MAX_ROWS}>
          <button class="ghost tiny" onClick={() => { ui.dock.setTab('alerts'); ui.dock.setOpen(true); }}>
            {rows().length - MAX_ROWS} more in the Alerts tab
          </button>
        </Show>
      </Show>
      <Show when={error()}>
        <p class="error small">{error()}</p>
      </Show>
      <div class="alert-head">
        <Show when={wouldBlocked() > 0}>
          <span class="muted small">
            would have blocked: <span class="mono">{wouldBlocked()}</span>
          </span>
        </Show>
        <button class="ghost tiny" onClick={() => { ui.dock.setTab('alerts'); ui.dock.setOpen(true); }}>
          Alerts tab →
        </button>
      </div>
    </div>
  );
}
