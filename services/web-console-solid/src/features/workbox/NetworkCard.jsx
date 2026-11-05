// The evaluation windows of one sandbox: what is allowed for a while, how long it
// still lasts, and the button that ends it. The proxy mode and the "allow
// everything" choices live in the control strip; this card says in one sentence
// what the current mode does, keeps the list, offers the one switch out of
// "allow everything" that keeps the runtime, and the hint that needs a recreate.

import { For, Show, createSignal } from 'solid-js';

import Countdown from '../../components/Countdown.jsx';
import ConfirmDialog from '../../components/ConfirmDialog.jsx';
import * as deck from '../../api/deck.js';
import * as policies from '../../api/policies.js';
import { blockingSwitch, modeEffect } from './egressMode.js';
import { channelLabel, modeLabel, openWindows } from './network.js';

// The windows card: the mode and its sentence, the open windows, the switch, the hint.
export default function NetworkCard(props) {
  const sandboxId = () => props.sandboxId;
  const control = () => props.control || {};
  const egress = () => control().egress || {};
  const windows = () => openWindows(control());
  const mode = () => modeEffect(egress().mode);
  const blocking = () => blockingSwitch(egress().mode, windows().length);

  const [failure, setFailure] = createSignal(null);
  const [message, setMessage] = createSignal(null);
  const [busy, setBusy] = createSignal(false);
  const [recreateOpen, setRecreateOpen] = createSignal(false);
  const [blockOpen, setBlockOpen] = createSignal(false);

  // One place for the three states a call has: it failed, it worked, it runs.
  async function run(action, done) {
    setFailure(null);
    setMessage(null);
    setBusy(true);
    try {
      await action();
      if (done) setMessage(done);
      props.onChanged?.();
    } catch (error) {
      setFailure(error.message + (error.code ? ` (${error.code})` : ''));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section class="wb-card">
      <h2>Network windows</h2>
      <p class="muted small">
        Proxy mode: <strong>{modeLabel(mode().mode)}</strong>. {mode().sentence}
        <Show when={!blocking()}> Change it in the strip above.</Show>
      </p>

      <Show when={blocking()}>
        <p class="small">
          <button class="secondary tiny" disabled={busy()} onClick={() => setBlockOpen(true)}>
            Start blocking
          </button>{' '}
          <span class="muted">{blocking().runtimeNote}</span>
        </p>
      </Show>

      <Show when={failure()}>
        <p class="error small">{failure()}</p>
      </Show>
      <Show when={message()}>
        <p class="notice small">{message()}</p>
      </Show>

      <Show when={egress().needs_recreate}>
        <div class="warn-note">
          <p>This sandbox was made before live switching; recreate it once so TLS can be opened.</p>
          <button class="secondary tiny" disabled={busy()} onClick={() => setRecreateOpen(true)}>Recreate once</button>
        </div>
      </Show>

      <Show when={windows().length} fallback={<p class="muted small">No window is open; the rules apply.</p>}>
        <ul class="plain">
          <For each={windows()}>
            {(entry) => (
              <li>
                <span class="badge info">
                  <i />
                  {entry.mode === 'bypass' ? 'allowed quietly' : 'allowed and recorded'} · {channelLabel(entry.channel)}
                </span>{' '}
                <Show when={entry.expires_at} fallback={<span class="muted small">until you turn it off</span>}>
                  <Countdown prefix="ends in " until={entry.expires_at} onExpire={() => props.onChanged?.()} />
                </Show>
                {' '}
                <button
                  class="tiny ghost"
                  disabled={busy()}
                  onClick={() => run(() => policies.closeWindow(entry.id), 'The window is closed.')}
                >
                  End
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>

      <ConfirmDialog
        open={recreateOpen()}
        title="Recreate this sandbox once?"
        onClose={() => setRecreateOpen(false)}
        actions={[
          {
            label: 'Recreate',
            tone: 'danger',
            onClick: () => {
              setRecreateOpen(false);
              run(() => deck.recreate(sandboxId()), 'The sandbox was recreated; TLS can be opened now.');
            },
          },
          { label: 'Cancel', tone: 'secondary', onClick: () => setRecreateOpen(false) },
        ]}
      >
        <p>
          The container is made again with the CA mounted. Persistent folders and logins stay;
          anything else inside the container is lost, and open terminals end.
        </p>
      </ConfirmDialog>

      <ConfirmDialog
        open={blockOpen() && Boolean(blocking())}
        title={blocking()?.title || 'Start blocking unknown destinations?'}
        onClose={() => setBlockOpen(false)}
        actions={[
          {
            label: blocking()?.confirmLabel || 'Start blocking',
            onClick: () => {
              setBlockOpen(false);
              run(async () => {
                for (const entry of windows()) await policies.closeWindow(entry.id);
                await policies.setEgressMode(sandboxId(), 'forward_proxy');
              }, 'Blocking is on; unknown destinations are refused and appear as alerts.');
            },
          },
          { label: 'Cancel', tone: 'secondary', onClick: () => setBlockOpen(false) },
        ]}
      >
        <p>{blocking()?.sentence}</p>
        <p class="muted small">{blocking()?.runtimeNote}</p>
      </ConfirmDialog>
    </section>
  );
}
