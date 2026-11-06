// One console for a sandbox, like Proxmox's: a split button picks Shell, Desktop or SSH and a
// toolbar carries copy, paste, font size, fullscreen, Ctrl+Alt+Del and pop-out.
//
// Props: sandbox, role?, control?, mode?, onMode?(mode), onPopOut?(mode, tab).
// `mode` is the mode this caller wants (a link, a panel that states its own view); without it
// the frame shows the mode this browser chose for the sandbox last time. A click in the toolbar
// wins over both until the caller states a new one, so a panel that starts on `shell` (the
// Workbox's shared sessions) is still switchable.
// The shared-tab strip (presence dots, +, close for me / for all) stays inside TerminalTab, which
// owns the tab state and the WebSocket; the frame owns the mode, the font and the toolbar.
import { Show, createEffect, createMemo, createSignal, lazy, on, onCleanup, onMount } from 'solid-js';
import Segmented from './Segmented.jsx';
import IconButton from './IconButton.jsx';
import { useUi } from '../state/ui.jsx';
import { useSession } from '../state/session.jsx';
import { terminalPath, desktopPath } from '../routing.js';
const TerminalTab = lazy(() => import('../features/sandboxes/TerminalTab.jsx'));
const DesktopTab = lazy(() => import('../features/sandboxes/DesktopTab.jsx'));
import ConnectPanel from '../features/sandboxes/ConnectPanel.jsx';
import { FONT_DEFAULT, modes, nextFont, pickMode } from './consoleFrame.js';
import '../styles/console.css';
import { environmentUrl } from '../api/client.js';

const LABELS = { shell: 'Shell', desktop: 'Desktop', ssh: 'SSH' };

// The console frame of one sandbox.
export default function ConsoleFrame(props) {
  const ui = useUi();
  const session = useSession();
  let frame;
  const [font, setFont] = createSignal(FONT_DEFAULT);
  const [term, setTerm] = createSignal(null);
  const [desk, setDesk] = createSignal(null);
  const offered = createMemo(() => modes(props.sandbox, props.role || session.identity()?.role));
  // A click in this frame, which defeats the caller's starting mode until the caller states a
  // new one. Without it a panel whose `mode` prop is fixed could never leave that mode.
  const [picked, setPicked] = createSignal(null);
  createEffect(on(() => props.mode, () => setPicked(null), { defer: true }));
  // The caller's mode wins; then a click in this frame; otherwise the last choice for this
  // sandbox; otherwise the first offered.
  const mode = () => pickMode(picked() || props.mode || ui.console.mode(props.sandbox.id), offered());
  // The desktop's view-only switch lives in the sandbox's stored options, so the
  // toolbar and the VNC sidebar can never disagree.
  const viewOnly = () => ui.console.vncOptions(props.sandbox.id)?.viewOnly === true;

  function choose(next) {
    setPicked(next);
    ui.console.setMode(props.sandbox.id, next);
    props.onMode?.(next);
  }

  async function paste() {
    let text = null;
    if (window.isSecureContext && navigator.clipboard?.readText) {
      try { text = await navigator.clipboard.readText(); } catch { text = null; }
    }
    // Plain HTTP has no clipboard read: ask for the text instead.
    if (text === null) text = window.prompt('Paste the text to send to the terminal:');
    if (text) term()?.paste(text);
  }

  function fullscreen() {
    if (mode() === 'desktop' && desk()) desk().fullscreen();
    else frame?.requestFullscreen?.();
  }

  // Going fullscreen changes the box the picture has, and not every browser sends a
  // window resize for it. The desktop measures itself again, so `follow` gets the
  // size the person can actually see (A05).
  const refit = () => desk()?.refit?.();
  onMount(() => document.addEventListener('fullscreenchange', refit));
  onCleanup(() => document.removeEventListener('fullscreenchange', refit));

  function popOut() {
    if (props.onPopOut) return props.onPopOut(mode(), term()?.activeTab?.());
    const id = props.sandbox.id;
    // A desktop that opens at 1440×900 in the corner still has to be dragged and
    // maximised before it is usable; the operator asked for the whole screen, so the
    // window starts at the screen's usable size. A browser may ignore it, which is why
    // the window also fills whatever it gets (P7).
    const wide = window.screen?.availWidth || 1440;
    const high = window.screen?.availHeight || 900;
    if (mode() === 'desktop') {
      // The window shows the monitor this console is showing; `All` is the whole
      // framebuffer. `DesktopTab` renders the same strip inside that window (U10b).
      const monitor = ui.console.monitor(id);
      window.open(environmentUrl(desktopPath(id, monitor)), `nb-desk-${id}-${monitor}`, `popup,width=${wide},height=${high},left=0,top=0`);
    } else {
      const tab = term()?.activeTab?.();
      if (tab) window.open(terminalPath(id, tab), `nb-term-${tab}`, `popup,width=${Math.min(wide, 1600)},height=${high},left=0,top=0`);
    }
  }

  return (
    <section class="console-frame" ref={frame}>
      <div class="console-toolbar" role="toolbar" aria-label="Console">
        <Segmented
          options={offered().map((value) => ({ value, label: LABELS[value] }))}
          value={mode()}
          onChange={choose}
        />
        <Show when={mode() === 'desktop' && viewOnly()}>
          <span class="badge info"><i />view only</span>
        </Show>
        <span class="console-spacer" />
        <Show when={mode() === 'shell'}>
          <IconButton icon="Settings" label="Smaller font" onClick={() => setFont(nextFont(font(), -1))} />
          <span class="mono small" aria-live="polite">{font()} px</span>
          <IconButton icon="Settings" label="Larger font" onClick={() => setFont(nextFont(font(), 1))} />
          <IconButton icon="Copy" label="Copy selection" onClick={() => term()?.copy()} />
          <button type="button" class="tiny" onClick={paste}>Paste</button>
        </Show>
        <Show when={mode() === 'desktop'}>
          <label class="small">
            <input type="checkbox" checked={viewOnly()} onChange={(e) => desk()?.setOptions({ viewOnly: e.currentTarget.checked })} />
            {' '}view only
          </label>
          <button type="button" class="tiny" disabled={viewOnly()} onClick={() => desk()?.sendCombo('ctrlAltDel')}>
            Ctrl+Alt+Del
          </button>
        </Show>
        <Show when={mode() !== 'ssh'}>
          <button type="button" class="tiny" onClick={fullscreen}>Fullscreen</button>
          <IconButton icon="PopOut" label="Pop out" onClick={popOut} />
        </Show>
      </div>
      <div class="console-body">
        <Show when={mode() === 'shell'}>
          <TerminalTab sandbox={props.sandbox} showAll fontSize={font()} onReady={setTerm} />
        </Show>
        <Show when={mode() === 'desktop'}>
          <DesktopTab sandbox={props.sandbox} onReady={setDesk} />
        </Show>
        <Show when={mode() === 'ssh'}>
          <ConnectPanel sandboxId={props.sandbox.id} />
        </Show>
      </div>
    </section>
  );
}
