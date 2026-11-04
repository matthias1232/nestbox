// The denial stream and the two writes the pop-up offers.
//
// The stream is opened once per mounted stack, not per screen. A denied request
// is shown as the server reported it; the console does not retry it, because a
// retry is the sandbox's decision, not the operator's.

import { createSignal, onCleanup, onMount } from 'solid-js';
import * as telemetry from '../../api/telemetry.js';
import * as policies from '../../api/policies.js';
import { addAlert, deniedToAlert, removeAlert } from './denied.js';

const MUTE_KEY = 'nestbox.alerts.muted';

function readMuted() {
  try {
    return window.localStorage.getItem(MUTE_KEY) === '1';
  } catch {
    return false;
  }
}

function writeMuted(value) {
  try {
    window.localStorage.setItem(MUTE_KEY, value ? '1' : '0');
  } catch {
    /* a blocked storage only means the choice does not survive a reload */
  }
}

export function useDeniedAlerts(options = {}) {
  const [alerts, setAlerts] = createSignal([]);
  const [muted, setMuted] = createSignal(readMuted());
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
    setLastDismissed(alert);
    setNotice(`Dismissed ${alert.host}.`);
    clearTimeout(undoTimer);
    undoTimer = setTimeout(() => setLastDismissed(null), 10000);
  }

  function undoDismiss() {
    const alert = lastDismissed();
    if (!alert) return;
    setAlerts((current) => addAlert(current, alert));
    setLastDismissed(null);
    setNotice(`${alert.host} is back.`);
  }

  function toggleMute() {
    const next = !muted();
    setMuted(next);
    writeMuted(next);
    setNotice(next ? 'Pop-ups muted. The Alerts screen still records every denial.' : 'Pop-ups on.');
  }

  /** Allow one destination for fifteen minutes, then close its card. */
  async function allow(alert) {
    setBusyId(alert.id);
    setNotice(null);
    try {
      await policies.quickAllow(alert.sandboxId, alert.host, alert.port, 15);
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
    busyId,
    notice,
    lastDismissed,
    allow,
    dismiss,
    undoDismiss,
    toggleMute,
  };
}
