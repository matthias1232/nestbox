// The denial stream and the two writes the pop-up offers.
//
// The stream is opened once per mounted stack, not per screen. A denied request
// is shown as the server reported it; the console does not retry it, because a
// retry is the sandbox's decision, not the operator's.

import { createSignal, onCleanup, onMount } from 'solid-js';
import * as telemetry from '../../api/telemetry.js';
import * as policies from '../../api/policies.js';
import { addAlert, deniedToAlert, isSnoozed, removeAlert } from './denied.js';

const MUTE_KEY = 'nestbox.alerts.mutedUntil';
/** How long a dismissed or allowed destination stays quiet. */
const DISMISS_QUIET_MS = 10 * 60 * 1000;
const ALLOW_QUIET_MS = 20 * 60 * 1000;
/** A mute lasts an hour unless the person says otherwise (0 = until switched on). */
export const MUTE_CHOICES = [
  { label: '1 hour', ms: 60 * 60 * 1000 },
  { label: '8 hours', ms: 8 * 60 * 60 * 1000 },
  { label: 'Until I switch on', ms: -1 },
];

function readMutedUntil() {
  try {
    const value = Number(window.localStorage.getItem(MUTE_KEY) || 0);
    return Number.isFinite(value) ? value : 0;
  } catch {
    return 0;
  }
}

function writeMutedUntil(value) {
  try {
    window.localStorage.setItem(MUTE_KEY, String(value));
  } catch {
    /* a blocked storage only means the choice does not survive a reload */
  }
}

const isMuted = (until) => until === -1 || until > Date.now();

export function useDeniedAlerts(options = {}) {
  const [alerts, setAlerts] = createSignal([]);
  const [mutedUntil, setMutedUntil] = createSignal(readMutedUntil());
  const muted = () => isMuted(mutedUntil());
  // Collapsed: only a small count is shown, so the work area stays free.
  const [collapsed, setCollapsed] = createSignal(false);
  // Destination key -> until when it stays quiet.
  let snoozed = {};
  const [busyId, setBusyId] = createSignal(null);
  const [notice, setNotice] = createSignal(null);
  // The last card a person dismissed, kept for ten seconds so the click is not
  // a one-way door. It is a view decision, not a policy change.
  const [lastDismissed, setLastDismissed] = createSignal(null);
  let undoTimer = null;

  let close = null;

  onMount(() => {
    close = telemetry.stream(null, {
      onOpen: () => options.onStatus?.({ connected: true, last: null }),
      onEvent: (event) => {
        options.onStatus?.({ connected: true, last: event.ts || null });
        if (muted()) return;
        const alert = deniedToAlert(event);
        if (alert && isSnoozed(snoozed, alert.key)) return;
        if (alert) setAlerts((current) => addAlert(current, alert));
      },
      onError: () => options.onStatus?.({ connected: false, last: null }),
    });
  });
  onCleanup(() => {
    close?.();
    clearTimeout(undoTimer);
  });

  function dismiss(id) {
    const alert = alerts().find((entry) => entry.id === id);
    setAlerts((current) => removeAlert(current, id));
    if (!alert) return;
    snoozed[alert.key] = Date.now() + DISMISS_QUIET_MS;
    setLastDismissed(alert);
    setNotice(`${alert.host} stays quiet for 10 minutes.`);
    clearTimeout(undoTimer);
    undoTimer = setTimeout(() => setLastDismissed(null), 10000);
  }

  function undoDismiss() {
    const alert = lastDismissed();
    if (!alert) return;
    delete snoozed[alert.key];
    setAlerts((current) => addAlert(current, alert));
    setLastDismissed(null);
    setNotice(`${alert.host} is back.`);
  }

  /** Close every card at once; each destination stays quiet for ten minutes. */
  function dismissAll() {
    const until = Date.now() + DISMISS_QUIET_MS;
    for (const alert of alerts()) snoozed[alert.key] = until;
    setAlerts([]);
    setLastDismissed(null);
    setNotice('All closed. Those destinations stay quiet for 10 minutes; the Alerts screen still lists them.');
  }

  /** Stop pop-ups for a while (`ms`), or until switched on (`-1`). */
  function mute(ms) {
    const until = ms === -1 ? -1 : Date.now() + ms;
    setMutedUntil(until);
    writeMutedUntil(until);
    setAlerts([]);
    setNotice('Pop-ups muted. The Alerts screen still records every denial.');
  }

  function unmute() {
    setMutedUntil(0);
    writeMutedUntil(0);
    setNotice('Pop-ups on.');
  }

  /** Allow one destination for fifteen minutes, then close its card. */
  async function allow(alert) {
    setBusyId(alert.id);
    setNotice(null);
    try {
      await policies.quickAllow(alert.sandboxId, alert.host, alert.port, 15);
      snoozed[alert.key] = Date.now() + ALLOW_QUIET_MS;
      setAlerts((current) => removeAlert(current, alert.id));
      setNotice(`${alert.host} is open for 15 minutes.`);
    } catch (failure) {
      setNotice(`Could not allow ${alert.host}: ${failure.message}`);
    } finally {
      setBusyId(null);
    }
  }

  return {
    alerts,
    muted,
    mutedUntil,
    collapsed,
    setCollapsed,
    busyId,
    notice,
    lastDismissed,
    allow,
    dismiss,
    undoDismiss,
    dismissAll,
    mute,
    unmute,
  };
}
