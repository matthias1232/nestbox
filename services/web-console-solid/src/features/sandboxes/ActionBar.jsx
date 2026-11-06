// The Admin Center action bar: lifecycle, console, allow-all, and shortcuts to the Policies tab
// and the Workbox. It sits in the sticky page header, so it never scrolls away.
//
// The bar owns its busy state and its calls; the parent only learns what changed through
// `onChanged` (re-read the sandbox) and `onControl` (the control summary the quick call answers).
//
// Three rules this bar keeps:
//   * a recipe sandbox offers "Update image", because "Recreate" is refused by the API (409) for
//     a container whose entrypoint the build generated; a pack sandbox keeps "Recreate";
//   * the actions that change a container or remove one take an optional reason, which lands in
//     the audit entry: Stop/Restart when they are asked for through the More menu, Recreate and
//     Delete always through their dialog;
//   * every action ends in a toast that says what happened, success or refusal.
import { For, Show, createSignal } from 'solid-js';
import * as api from '../../api/sandboxes.js';
import * as quick from '../../api/quick.js';
import { query, request } from '../../api/client.js';
import ConfirmDialog from '../../components/ConfirmDialog.jsx';
import Countdown from '../../components/Countdown.jsx';
import MoveDialog from '../workbox/MoveDialog.jsx';
import { stripState, undoAction } from '../workbox/controlStrip.js';
import { useUi } from '../../state/ui.jsx';
import { navigate, paths } from '../../routing.js';

const LIVE = ['running', 'starting', 'provisioning'];
const RESTING = ['stopped', 'failed', 'pending'];
const ALLOW_MINUTES = 15;

// The agent sessions that are working right now, from the control summary.
function busySessions(control) {
  const agents = Array.isArray(control?.agents) ? control.agents : [];
  return agents.flatMap((agent) => (agent.sessions || []).filter((session) => session.busy));
}

// Props: sandbox, control (summary or null), role, onChanged(), onControl(summary), onTab(id), onConsole(mode).
export default function ActionBar(props) {
  const ui = useUi();
  const [busy, setBusy] = createSignal(false);
  // Which dialog is open: 'stop' | 'restart' | 'recreate' | 'delete' | null.
  const [dialog, setDialog] = createSignal(null);
  // The delete answer about the sandbox's persistent files: kept unless asked otherwise.
  const [keepData, setKeepData] = createSignal(true);
  const [moving, setMoving] = createSignal(false);
  const [menu, setMenu] = createSignal(false); // the console chooser (existing ▾)
  const [more, setMore] = createSignal(false); // the More menu: reason and delete

  const id = () => props.sandbox?.id;
  const status = () => props.sandbox?.status || '';
  const live = () => LIVE.includes(status());
  const resting = () => RESTING.includes(status());
  const allowAll = () => Boolean(props.control?.allow_all);
  const lastMode = () => ui?.console.mode(id()) || 'shell';
  const toast = (tone, text) => ui?.toast.show({ tone, text });

  // Run one call with the bar disabled; say what happened in a toast. `extra`
  // adds the toast's own options (an undo, a longer life) for the calls that
  // can be put back for ten seconds.
  async function run(work, done, extra = {}) {
    if (busy()) return;
    setBusy(true);
    try {
      const answer = await work();
      ui.toast.show({ tone: 'ok', text: done, ...extra });
      props.onChanged?.();
      return answer;
    } catch (failure) {
      toast('bad', failure?.message || 'The action failed.');
    } finally {
      setBusy(false);
    }
  }

  // A lifecycle call with the operator's optional reason. The reason travels in
  // the body; an empty one is left out rather than sent as "".
  const lifecycle = (action, word, reason) =>
    run(
      () =>
        request(`sandboxes/${id()}/actions`, {
          method: 'POST',
          body: reason ? { action, reason } : { action },
        }),
      `${props.sandbox?.name}: ${word}.`,
    );

  function askStop() {
    if (busySessions(props.control).length > 0) setDialog('stop');
    else lifecycle('stop', 'stopped');
  }

  // Recreate and delete are refused or accepted by the server; the dialog collects the
  // reason (optional), and delete also the answer about the files.
  function recreate(reason) {
    setDialog(null);
    run(
      () =>
        request(`sandboxes/${id()}/recreate${reason ? query({ reason }) : ''}`, { method: 'POST' }),
      `${props.sandbox?.name}: recreated.`,
    );
  }

  async function destroy(reason) {
    setDialog(null);
    const name = props.sandbox?.name;
    let gone = false;
    await run(async () => {
      await request(`sandboxes/${id()}${query({ reason, keep_data: keepData() })}`, {
        method: 'DELETE',
      });
      gone = true;
    }, `${name}: deleted.`);
    // The page it was on no longer exists; the list is the honest place to land.
    // A refusal keeps the page where it is, so the toast can be read next to it.
    if (gone) navigate(paths.menu('sandboxes'));
  }

  function confirmed(reason) {
    const what = dialog();
    if (what === 'stop') {
      setDialog(null);
      lifecycle('stop', 'stopped', reason);
    } else if (what === 'restart') {
      setDialog(null);
      lifecycle('restart', 'restarted', reason);
    } else if (what === 'recreate') {
      recreate(reason);
    } else if (what === 'delete') {
      destroy(reason);
    }
  }

  async function toggleAllowAll() {
    // Capture the control before the click, so the toast can put it back: a
    // running allow-all keeps the minutes it had left, a quiet one stays quiet.
    const before = stripState(props.control || {});
    const wasOn = allowAll();
    const action = wasOn
      ? { what: 'allow_all', value: false, minutes: null }
      : { what: 'allow_all', value: true, minutes: ALLOW_MINUTES };
    const undo = undoAction(before, action);
    const answer = await run(
      () => quick.set(id(), 'allow_all', action.value, action.minutes),
      wasOn ? 'Allow-all was closed.' : `Everything is allowed for ${ALLOW_MINUTES} min.`,
      undo
        ? {
            ms: 10000,
            undo: () => {
              quick
                .set(id(), 'allow_all', undo.value, undo.minutes)
                .then(() => {
                  props.onChanged?.();
                  toast('ok', 'Allow-all is back where it was.');
                })
                .catch((failure) => toast('bad', failure?.message || 'The undo failed.'));
            },
          }
        : {},
    );
    if (answer && typeof answer === 'object') props.onControl?.(answer);
  }

  function openConsole(mode) {
    setMenu(false);
    props.onConsole?.(mode);
  }

  const busyCount = () => busySessions(props.control).length;
  // The image a recipe sandbox was built from; the recipe built a newer one when the
  // runtime says so. Only a recipe sandbox has an image to move to — a pack sandbox is
  // recreated from its reference instead, which is the button it keeps.
  const isRecipe = () => String(props.sandbox?.image || '').startsWith('nestbox-recipe/');
  const updateAvailable = () =>
    isRecipe() &&
    Boolean(props.sandbox?.image_update_available ?? props.sandbox?.runtime?.image_update_available);

  const dialogTitle = () => {
    const name = props.sandbox?.name;
    if (dialog() === 'delete') return `Delete ${name}?`;
    if (dialog() === 'recreate') return `Recreate ${name}?`;
    if (dialog() === 'restart') return `Restart ${name}?`;
    return `Stop ${name}?`;
  };

  const dialogAction = () => {
    const name = props.sandbox?.name;
    if (dialog() === 'delete') return `Delete ${name}`;
    if (dialog() === 'recreate') return `Recreate ${name}`;
    if (dialog() === 'restart') return `Restart ${name}`;
    return `Stop ${name}`;
  };

  return (
    <div class="ac-actionbar" role="toolbar" aria-label="Sandbox actions">
      <Show when={resting()}>
        <button class="primary tiny" disabled={busy()} onClick={() => lifecycle('start', 'started')}>Start</button>
      </Show>
      <button class={live() ? 'primary tiny' : 'secondary tiny'} disabled={busy() || !live()} onClick={askStop}>Stop</button>
      <button class="secondary tiny" disabled={busy() || !live()} onClick={() => lifecycle('restart', 'restarted')}>Restart</button>
      <Show when={isRecipe()}>
        <button
          class="primary tiny"
          title={updateAvailable()
            ? 'Recreate the container on the image the recipe built now'
            : 'This sandbox already runs the image its recipe built; rebuild the recipe to move it'}
          disabled={busy() || !updateAvailable()}
          onClick={() => run(() => api.updateImage(id()), 'updated to the recipe image')}
        >Update image</button>
      </Show>
      <Show when={!isRecipe()}>
        <button class="secondary tiny" disabled={busy()} onClick={() => setDialog('recreate')}>Recreate</button>
      </Show>
      <button class="secondary tiny" disabled={busy()} onClick={() => setMoving(true)}>Move…</button>

      <span class="ac-split">
        <button class="secondary tiny" disabled={!live()} title={lastMode() === 'desktop' ? 'Open the desktop' : 'Open the shell'} onClick={() => openConsole(lastMode())}>
          Console
        </button>
        <button
          class="secondary tiny ac-split-toggle"
          aria-haspopup="menu"
          aria-expanded={menu()}
          aria-label="Choose the console"
          disabled={!live()}
          onClick={() => setMenu(!menu())}
          onKeyDown={(event) => { if (event.key === 'Escape') setMenu(false); }}
        >▾</button>
        <Show when={menu()}>
          <ul class="ac-menu" role="menu" onKeyDown={(event) => { if (event.key === 'Escape') setMenu(false); }}>
            <For each={[['shell', 'Shell'], ['desktop', 'Desktop'], ['ssh', 'SSH command']]}>
              {([mode, label]) => (
                <li role="none"><button role="menuitem" class="ghost tiny" onClick={() => openConsole(mode)}>{label}</button></li>
              )}
            </For>
          </ul>
        </Show>
      </span>

      <span class="ac-split">
        <button
          class="secondary tiny"
          aria-haspopup="menu"
          aria-expanded={more()}
          aria-label="More actions"
          onClick={() => setMore(!more())}
          onKeyDown={(event) => { if (event.key === 'Escape') setMore(false); }}
        >More ▾</button>
        <Show when={more()}>
          <ul class="ac-menu" role="menu" onKeyDown={(event) => { if (event.key === 'Escape') setMore(false); }}>
            <li role="none">
              <button
                role="menuitem"
                class="ghost tiny"
                disabled={!live()}
                title="Stop and write why into the audit"
                onClick={() => { setMore(false); setDialog('stop'); }}
              >Stop with a reason…</button>
            </li>
            <li role="none">
              <button
                role="menuitem"
                class="ghost tiny"
                disabled={!live()}
                title="Restart and write why into the audit"
                onClick={() => { setMore(false); setDialog('restart'); }}
              >Restart with a reason…</button>
            </li>
            <li role="none">
              <button
                role="menuitem"
                class="ghost tiny"
                title="Remove the container and its record; the files can stay"
                onClick={() => { setMore(false); setKeepData(true); setDialog('delete'); }}
              >Delete…</button>
            </li>
          </ul>
        </Show>
      </span>

      <button
        class={allowAll() ? 'danger tiny' : 'secondary tiny'}
        disabled={busy() || !live()}
        aria-pressed={allowAll()}
        onClick={toggleAllowAll}
      >
        <Show when={allowAll()} fallback={`Allow all ${ALLOW_MINUTES} min`}>
          Stop allowing{' '}
          <Show when={props.control?.allow_all_until}>
            (<Countdown until={props.control.allow_all_until}
              onExpire={() => props.onChanged?.()} />)
          </Show>
        </Show>
      </button>

      <button class="ghost tiny" onClick={() => props.onTab?.('policies')}>Policies</button>
      <button class="ghost tiny" onClick={() => navigate(paths.box(id()))}>Workbox</button>

      <ConfirmDialog
        open={dialog() !== null}
        askReason={true}
        title={dialogTitle()}
        onClose={() => setDialog(null)}
        actions={[
          { label: 'Cancel', tone: 'secondary', onClick: () => setDialog(null) },
          { label: dialogAction(), tone: 'danger', onClick: confirmed },
        ]}
      >
        <Show when={dialog() === 'delete'}>
          <p>
            Its container and its record are removed, and open terminals end. With the box
            checked the roots this sandbox uses stay on the node; unchecking it removes them
            from the node too. A root another sandbox also uses always stays.
          </p>
          <label class="field">
            <span>
              <input
                type="checkbox"
                checked={keepData()}
                onChange={(event) => setKeepData(event.currentTarget.checked)}
              />{' '}
              Keep its files on the node
            </span>
          </label>
        </Show>
        <Show when={dialog() === 'recreate'}>
          <p>The container is replaced. Everything on a persistent root stays; anything written elsewhere inside the container is lost, and open terminals end.</p>
        </Show>
        <Show when={dialog() === 'restart'}>
          <p>The container is restarted in place. Its files, mounts and agents stay; running processes end.</p>
        </Show>
        <Show when={dialog() === 'stop'}>
          <Show
            when={busyCount() > 0}
            fallback={<p>The sandbox stops. Its files and mounts stay; running processes end.</p>}
          >
            <p>{busyCount()} agent session{busyCount() === 1 ? ' is' : 's are'} working right now. Stopping ends {busyCount() === 1 ? 'it' : 'them'}.</p>
          </Show>
        </Show>
      </ConfirmDialog>

      <MoveDialog
        open={moving()}
        sandboxId={id()}
        sandboxName={props.sandbox?.name}
        currentNode={props.sandbox?.node_name}
        onClose={() => setMoving(false)}
        onMoved={() => { setMoving(false); props.onChanged?.(); }}
      />
    </div>
  );
}
