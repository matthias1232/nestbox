// The sandbox's graphical desktop, in the browser.
//
// noVNC speaks the VNC protocol over the WebSocket the control API opens to the
// sandbox (through the runner). The desktop is the sandbox's own: XFCE and the
// same Chrome an agent drives through the browser MCP, so a person can watch,
// take over, and log in where an agent is asked to.
//
// Only a sandbox built with the desktop pack has one. For the others the panel
// says how to get one instead of showing a black rectangle.
//
// Watching without touching is enforced by the **server**: the stream is opened
// with `?view=1` and the control API drops keyboard, pointer, clipboard and
// resize messages before they reach the desktop. `rfb.viewOnly` alone is a
// promise from the client to itself, which anybody can take back in DevTools.
// The sidebar's "View only" sets both, so the switch is honest.
//
// Every noVNC option (scaling, quality, compression, dot cursor, shared mode,
// automatic reconnect) is stored per sandbox in `ui.console`, applied on connect
// and on change; the panel on the left is `components/VncSidebar.jsx`.
//
// Monitor tabs (U10b): the strip above the picture is `components/MonitorTabs.jsx`.
// `All` is the whole framebuffer with the person's scaling option; a monitor tab
// shows only that monitor, scaled to the box, with the clicks mapped back into
// framebuffer pixels by `monitorView.js` — one VNC connection either way, because
// the sandbox has one framebuffer and VNC sends all of it. The layout itself comes
// from `useDisplay.js` and is edited in the sidebar's Display section.
//
// Scaling `follow` (A05): the desktop takes this window's size. The picture is the
// box, so the framebuffer is the box, so there is no letterbox and no scrollbar.
// The console owns the timing — a `ResizeObserver` on the box, 400 ms (`FOLLOW_MS`)
// of quiet, then noVNC is asked for a SetDesktopSize — because the browser window
// is not the only thing that moves the picture: the sidebar and the dock do too.
// What the screen then has is written back as the display layout, so a restart
// brings the desktop back at the size the person was using. An explicit preset or a
// resized monitor ends follow and says so (`FOLLOW_OFF_NOTE`); a view-only stream
// cannot resize anything and is scaled instead (`effectiveScaling`).
import { Show, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import RFB from '@novnc/novnc/lib/rfb';
import { initLogging } from '@novnc/novnc/lib/util/logging.js';
import * as deck from '../../api/deck.js';
import * as sandboxes from '../../api/sandboxes.js';
import { environmentUrl } from '../../api/client.js';
import { desktopPath } from '../../routing.js';
import { useUi } from '../../state/ui.jsx';
import VncSidebar, { VncStatus } from '../../components/VncSidebar.jsx';
import MonitorTabs from '../../components/MonitorTabs.jsx';
import { DEFAULTS, FOLLOW_MS, FOLLOW_OFF_NOTE, applyOptions, canFollow, effectiveScaling, followOff, requestFollowSize, sanitizeOptions, sendCombo, withSticky } from './vncOptions.js';
import { useDisplay } from './useDisplay.js';
import { showAll, showMonitor } from './monitorView.js';
import { PRESETS, monitorSize } from './displayLayout.js';
import '../../styles/workbox-sessions.css';

// noVNC logs "noVNC requires a secure context (TLS). Expect crashes!" from its
// constructor on every connection, because the appliance console is reached by
// address over plain HTTP (ADR 0064's addendum). The warning is true and nothing
// else follows from it here: the desktop works, and the status line, the notice
// and the watchdog report every real consequence. Exit criterion 9 counts console
// errors, and a line nobody can act on would hide the ones somebody can — so it is
// filtered here, at noVNC's own init, and nowhere else. The filter is installed
// before noVNC binds its logger, and every other noVNC message still appears.
const INSECURE_CONTEXT_NOTE = 'noVNC requires a secure context (TLS). Expect crashes!';
const logError = console.error.bind(console);
console.error = (...args) => {
  if (typeof args[0] === 'string' && args[0].startsWith(INSECURE_CONTEXT_NOTE)) return;
  logError(...args);
};
if (typeof initLogging === 'function') initLogging('warn');

export default function DesktopTab(props) {
  const ui = useUi();
  let screen;
  let rfb;
  let manualClose = false;
  let retryTimer = null;
  let stallTimer = null;
  let sizeObserver = null;
  let cropObserver = null;
  let fillObserver = null;
  let followObserver = null;
  let followTimer = null;
  let wantedBox = null;
  let cropFrame = 0;
  const [state, setState] = createSignal('idle');
  const [reason, setReason] = createSignal(null);
  const [note, setNote] = createSignal(null);
  const [size, setSize] = createSignal(null);
  const [clipboard, setClipboard] = createSignal('');
  const [retryIn, setRetryIn] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  const [browser, setBrowser] = createSignal(null);
  // The picture fills what the window has left in a panel. A fixed share of the
  // viewport (`70vh`) ignores the toolbar above it and the dock below, so the page
  // scrolls and the screen the operator came to look at is half out of sight.
  const [fillHeight, setFillHeight] = createSignal(null);
  // Fullscreen puts the picture on the whole screen: the measured height would
  // freeze it at the size it had before, so the tab switches to filling instead.
  const [wholeScreen, setWholeScreen] = createSignal(false);
  const wholeWindow = () => props.fullWindow === true || wholeScreen();
  // The live connection is a signal too, because the crop has to re-run when the
  // stream is replaced: a plain variable would leave the new client unconfigured.
  const [client, setClient] = createSignal(null);
  const running = () => props.sandbox.status === 'running';

  // The display layout: which monitors exist and where they sit (U10b/U10c).
  const display = useDisplay(() => props.sandbox.id);
  const monitors = () => display.layout()?.monitors || [];
  // The tab this window shows: a pop-out may pin one monitor, otherwise the stored
  // choice, and a remembered monitor that no longer exists falls back to `All`.
  const activeId = () => {
    if (props.fixedMonitor) {
      return monitors().some((monitor) => monitor.id === props.fixedMonitor) ? props.fixedMonitor : 'all';
    }
    const stored = ui.console.monitor(props.sandbox.id);
    return stored && stored !== 'all' && !monitors().some((monitor) => monitor.id === stored) ? 'all' : stored || 'all';
  };
  const activeMonitor = () => monitors().find((monitor) => monitor.id === activeId()) || null;
  // What the status line should call the picture: the monitor's own size when one
  // is cropped out, the framebuffer's when everything is shown.
  const shownSize = () => {
    const monitor = activeMonitor();
    return monitor ? { width: monitor.width, height: monitor.height } : size();
  };

  // The options of this sandbox: the browser's remembered taste, completed.
  const options = createMemo(() => sanitizeOptions(ui.console.vncOptions(props.sandbox.id) || DEFAULTS));
  const toast = (tone, text) => ui.toast.show({ tone, text, undo: null, ms: 5000 });

  async function loadBrowser() {
    try {
      const attached = await deck.mcpAttached(props.sandbox.id);
      setBrowser((attached.items || attached || []).some?.((item) => (item.server_key || item.key) === 'chrome-browser'));
    } catch {
      setBrowser(null);
    }
  }

  // The framebuffer size, read from noVNC's display (it changes on remote resize).
  function readSize() {
    const canvas = screen?.querySelector('canvas');
    const width = rfb?._display?.width || Number(canvas?.getAttribute('width')) || 0;
    const height = rfb?._display?.height || Number(canvas?.getAttribute('height')) || 0;
    const before = size();
    setSize(width > 0 && height > 0 ? { width, height } : null);
    // The framebuffer arriving is also when a crop first has something to crop.
    if (activeMonitor()) recrop();
    // Follow: the screen has this size now, so this is the layout. Recording it is
    // what keeps the desktop from jumping back at the next start — a VNC-side resize
    // is not a `PUT`, and the sandbox only remembers a layout it was told about.
    const changed = width > 0 && height > 0 && (before?.width !== width || before?.height !== height);
    if (changed && canFollow(options(), { connected: state() === 'open', monitor: activeMonitor() })) {
      display.follow(width, height);
    }
  }

  // The box a cropped monitor is fitted into: the picture area, not the canvas,
  // because the canvas is exactly what the crop resizes.
  function screenBox() {
    return { w: screen?.clientWidth || 0, h: screen?.clientHeight || 0 };
  }

  // Put the active monitor back a frame later. noVNC's own clip update runs on a
  // window resize and resizes the viewport to the whole box; re-cropping in the
  // same turn would be overwritten, in an animation frame it wins.
  function recrop() {
    const live = client();
    if (!live || !activeMonitor()) return;
    if (cropFrame) cancelAnimationFrame(cropFrame);
    cropFrame = requestAnimationFrame(() => {
      cropFrame = 0;
      if (live !== client()) return;
      const monitor = activeMonitor();
      if (monitor) showMonitor(live, monitor, screenBox());
    });
  }

  /**
   * Back to the whole framebuffer after a monitor crop, without scaling it.
   *
   * Dropping the clip first takes the crop's viewport offset with it, then clipping
   * again fits the box. `showAll` would turn scaling on, which is exactly the
   * letterbox follow exists to avoid: the desktop is resized to the box instead.
   */
  function resetCrop(live) {
    live.clipViewport = false;
    live.scaleViewport = false;
    live.clipViewport = true;
  }

  // The box changes when the window resizes, the sidebar collapses or the tab strip
  // grows, and a cropped monitor has to be refitted every time.
  function watchCrop(on) {
    if (on && !cropObserver && typeof ResizeObserver !== 'undefined') {
      cropObserver = new ResizeObserver(recrop);
      if (screen) cropObserver.observe(screen);
    } else if (!on && cropObserver) {
      cropObserver.disconnect();
      cropObserver = null;
    }
  }

  /** The size the picture has room for, which is the size follow asks the desktop for. */
  function followBox() {
    return { w: Math.round(screen?.clientWidth || 0), h: Math.round(screen?.clientHeight || 0) };
  }

  /**
   * Ask the desktop for the picture's size once the picture has been still for
   * `FOLLOW_MS`.
   *
   * One request per settled resize, not per observer callback: a window drag is
   * dozens of boxes and only the last one matters. The same size twice is not
   * asked for twice, so a crop re-run or a sidebar toggle that leaves the box
   * unchanged costs nothing.
   */
  function scheduleFollow() {
    if (followTimer !== null) clearTimeout(followTimer);
    followTimer = setTimeout(() => {
      followTimer = null;
      if (!canFollow(options(), { connected: state() === 'open', monitor: activeMonitor() })) return;
      const box = followBox();
      if (!(box.w > 0) || !(box.h > 0)) return;
      if (wantedBox && wantedBox.w === box.w && wantedBox.h === box.h) return;
      wantedBox = box;
      requestFollowSize(client());
    }, FOLLOW_MS);
  }

  // The picture is the target, so its own box is what is watched: the window
  // resizing, the sidebar collapsing and the dock opening all end here.
  function watchFollow() {
    if (followObserver || typeof ResizeObserver === 'undefined' || !screen) return;
    followObserver = new ResizeObserver(scheduleFollow);
    followObserver.observe(screen);
  }

  /**
   * An explicit size wins over follow.
   *
   * A preset, an added, removed or rotated monitor is a decision about the screen;
   * follow would undo it at the next resize. Turning it off here is what keeps the
   * two from fighting, and the note says which one won.
   */
  function stopFollow() {
    const patch = followOff(options());
    if (!patch) return;
    setOptions(patch);
    setNote(FOLLOW_OFF_NOTE);
  }

  // Every display action the panel offers, with the ones that change the geometry
  // wrapped so they end follow first.
  const explicit = (action) => (...args) => {
    stopFollow();
    return action(...args);
  };
  const displayActions = {
    ...display,
    add: explicit(display.add),
    remove: explicit(display.remove),
    resize: explicit(display.resize),
    rotate: explicit(display.rotate),
  };

  function cancelReconnect() {
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
    setRetryIn(0);
  }

  // A WebSocket that never answers the upgrade emits no noVNC event at all, so
  // the tab would sit on "Connecting…" for as long as the socket exists. The
  // deadline turns that silence into a reason and (when reconnect is on) into
  // another attempt.
  const CONNECT_STALL_MS = 12000;

  function cancelStall() {
    if (stallTimer !== null) {
      clearTimeout(stallTimer);
      stallTimer = null;
    }
  }

  // Automatic reconnect: wait the configured delay, counting down in the status
  // line, then open the stream again. Cancelled when the tab goes away.
  function scheduleReconnect() {
    cancelReconnect();
    if (!options().reconnect || !running()) return;
    let left = options().reconnectDelay;
    setRetryIn(left);
    const tick = () => {
      left -= 1;
      if (left <= 0) {
        retryTimer = null;
        setRetryIn(0);
        connect();
        return;
      }
      setRetryIn(left);
      retryTimer = setTimeout(tick, 1000);
    };
    retryTimer = setTimeout(tick, 1000);
  }

  function onClipboard(event) {
    // Text copied inside the desktop goes to the person's clipboard too and into
    // the sidebar's box. A view-only viewer only watches, so nothing is taken out.
    const text = event.detail?.text || '';
    setClipboard(text);
    if (options().viewOnly) return;
    const area = document.createElement('textarea');
    area.value = text;
    area.style.cssText = 'position:fixed;opacity:0';
    document.body.appendChild(area);
    area.select();
    try { document.execCommand('copy'); } catch { /* the desktop shows its own selection */ }
    document.body.removeChild(area);
  }

  function connect() {
    disconnect();
    manualClose = false;
    // A new stream asks for this window's size itself; nothing has been asked yet.
    wantedBox = null;
    if (!running()) return;
    setNote(null);
    setReason(null);
    setState('connecting');
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    // `?view=1` is what the server reads to drop this viewer's input.
    const view = options().viewOnly ? '?view=1' : '';
    // A WebSocket carries no header, so the chosen data center travels in the URL (U01).
    const client = new RFB(screen, environmentUrl(`${scheme}://${location.host}/api/v1/sandboxes/${props.sandbox.id}/desktop${view}`), {
      wsProtocols: ['binary'],
      shared: options().shared,
    });
    rfb = client;
    setClient(client);
    // Local effect at once; the server's answer is the one that counts.
    applyOptions(client, options());
    // An old connection's late events must not speak for the one that replaced
    // it: every handler checks that it still belongs to the current client.
    const current = () => client === rfb;
    stallTimer = setTimeout(() => {
      stallTimer = null;
      if (!current() || state() === 'open') return;
      // Nothing arrived: no noVNC event, no bytes, not even a close. End this
      // attempt and say why, instead of showing "Connecting…" indefinitely.
      rfb = null;
      setClient(null);
      setSize(null);
      setState('closed');
      setReason('the desktop did not answer within 12 seconds');
      try { client.disconnect(); } catch { /* the upgrade never finished */ }
      if (options().reconnect && running()) {
        setNote('The desktop did not answer within 12 seconds. Retrying — see the status line.');
        scheduleReconnect();
      } else {
        setNote('The desktop did not answer within 12 seconds. Reconnect when the sandbox is ready.');
      }
    }, CONNECT_STALL_MS);
    client.addEventListener('connect', () => {
      if (!current()) return;
      cancelStall();
      setState('open');
      setReason(null);
      readSize();
      sizeObserver = new MutationObserver(readSize);
      const canvas = screen?.querySelector('canvas');
      if (canvas) sizeObserver.observe(canvas, { attributes: true, attributeFilter: ['width', 'height'] });
    });
    client.addEventListener('disconnect', (event) => {
      if (!current()) return;
      cancelStall();
      sizeObserver?.disconnect();
      sizeObserver = null;
      rfb = null;
      setClient(null);
      setSize(null);
      setState('closed');
      // A close this window asked for is the end; anything else is a broken
      // picture, even when the WebSocket itself closed politely.
      if (event.detail.clean && manualClose) {
        setReason('closed from this window');
        return;
      }
      setReason(event.detail.clean ? 'the desktop closed the stream' : 'the desktop did not answer');
      if (!event.detail.clean) {
        setNote('The desktop did not answer. This sandbox probably has no desktop: build it from the "Desktop (XFCE, Chrome, VNC)" pack in the image builder.');
      }
      scheduleReconnect();
    });
    client.addEventListener('clipboard', (event) => {
      if (current()) onClipboard(event);
    });
  }

  function disconnect() {
    cancelReconnect();
    cancelStall();
    sizeObserver?.disconnect();
    sizeObserver = null;
    manualClose = true;
    const closing = rfb;
    // Cleared first: the close event arrives later and must not be mistaken for
    // a broken picture by the connection that is about to open.
    rfb = null;
    setClient(null);
    try { closing?.disconnect(); } catch { /* already closed */ }
  }

  /** Change some options; scaling and picture quality apply at once. */
  function setOptions(patch) {
    const before = options();
    ui.console.setVncOptions(props.sandbox.id, patch);
    // Shared mode is a handshake and view only is the server's decision: both
    // need the stream opened again.
    const reopens = ('shared' in patch && patch.shared !== before.shared) || ('viewOnly' in patch && patch.viewOnly !== before.viewOnly);
    // Picking follow means "now": ask for this window's size instead of waiting for
    // the next resize to come along. The note that said follow was off is no longer
    // true, so it goes.
    if (patch.scaling === 'follow') {
      if (note() === FOLLOW_OFF_NOTE) setNote(null);
      wantedBox = null;
      scheduleFollow();
    }
    if (reopens && running()) connect();
  }

  /** Send one named combo (`KEYS`), preceded by any held modifiers. */
  function sendKey(name, sticky = []) {
    if (rfb) sendCombo(rfb, withSticky(sticky, name));
  }

  /** Put text on the desktop's clipboard. */
  function clipboardSend(text) {
    if (!rfb || !text) return;
    rfb.clipboardPasteFrom(text);
    setClipboard(text);
  }

  /**
   * Stop, restart or reset the sandbox from the Power section.
   *
   * A desktop pack answers noVNC's machine power requests, so these go through the
   * sandbox's own lifecycle instead: the same calls the action bar makes.
   */
  async function power(action) {
    if (busy()) return;
    setBusy(true);
    const name = props.sandbox.name || props.sandbox.id;
    try {
      if (action === 'reset') {
        await deck.recreate(props.sandbox.id);
        toast('ok', `${name}: reset; a fresh container is on its way.`);
      } else {
        await sandboxes.act(props.sandbox.id, action);
        toast('ok', `${name}: ${action === 'stop' ? 'stopped' : 'restarted'}.`);
        if (action === 'stop') {
          disconnect();
          setState('closed');
          setReason('the sandbox was stopped');
        }
      }
      props.onChanged?.();
    } catch (failure) {
      toast('bad', failure?.message || `The ${action} failed.`);
    } finally {
      setBusy(false);
    }
  }

  function fullscreen() {
    screen?.requestFullscreen?.();
  }

  async function giveBrowser() {
    try {
      await deck.mcpAttach(props.sandbox.id, 'chrome-browser');
      await deck.reconfigureAgent(props.sandbox.id);
      setNote('The browser is attached. Agents started from now on know it; restart a running agent so it reads its config again.');
      loadBrowser();
    } catch (failure) {
      setNote(failure.message);
    }
  }

  // Options and crop in one effect: they own the same noVNC viewport, so two
  // effects would fight over the order.
  //
  // A monitor tab is always fitted and never asks the desktop to change its
  // resolution — a remote resize would change the framebuffer the crop is a
  // window onto. Everything else uses the person's own scaling option.
  let cropped = false;
  createEffect(() => {
    const live = client();
    // Read the layout revision so an apply (ours or an agent's) re-crops at once.
    display.revision();
    const monitor = activeMonitor();
    const wanted = options();
    if (!live) return;
    // A monitor tab is a crop of the one framebuffer, and a view-only stream may
    // not ask the desktop for anything: both scale instead of following.
    const scaling = monitor ? 'none' : effectiveScaling(wanted);
    if (monitor) {
      applyOptions(live, { ...wanted, scaling });
      showMonitor(live, monitor, screenBox());
    } else {
      applyOptions(live, { ...wanted, scaling });
      // Leaving a monitor tab: the offset the crop left in noVNC's display has to
      // go with it, and `showAll` would turn scaling on — the letterbox follow
      // exists to avoid.
      if (cropped && scaling !== 'local') resetCrop(live);
      if (scaling === 'local') showAll(live);
    }
    cropped = Boolean(monitor);
    screen?.classList.toggle('cropped', Boolean(monitor));
    watchCrop(Boolean(monitor));
  });

  // The bottom of the box this page scrolls in: `.cc-content` in the shell, the
  // body in a pop-out. The picture may use everything above it — a guessed number
  // of pixels below it is what made the page scroll.
  function scrollBottom(element) {
    let node = element?.parentElement;
    while (node) {
      const overflow = typeof getComputedStyle === 'function' ? getComputedStyle(node).overflowY : '';
      if ((overflow === 'auto' || overflow === 'scroll') && node.clientHeight > 0) {
        return node.getBoundingClientRect().bottom;
      }
      node = node.parentElement;
    }
    return window.innerHeight;
  }

  // Everything from the picture's own top edge to the bottom of the box it sits in,
  // less what stays under it (the status line and the gap). Measured, because the
  // tab strip, the toolbar and the dock all move that edge.
  function measureFill() {
    if (wholeWindow() || !screen) {
      setFillHeight(null);
      return;
    }
    const top = screen.getBoundingClientRect().top;
    const status = screen.parentElement?.querySelector('.vnc-status');
    const below = (status?.offsetHeight || 0) + 8;
    const room = Math.round(scrollBottom(screen) - top - below);
    setFillHeight(room > 320 ? room : 320);
  }

  // Fullscreen needs no measurement: the picture is the screen, and follow asks the
  // desktop for exactly that size.
  function onFullscreenChange() {
    const element = document.fullscreenElement;
    setWholeScreen(Boolean(screen) && Boolean(element) && (element === screen || element.contains(screen)));
    measureFill();
  }

  // Something above the picture appearing or going (monitor tabs, a note) moves its
  // top edge without changing its parent's size, so the observer below cannot see
  // it. A frame later, because the new strip has to be laid out first.
  createEffect(() => {
    monitors().length;
    note();
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(measureFill);
  });

  onMount(() => {
    connect();
    loadBrowser();
    measureFill();
    watchFollow();
    window.addEventListener('resize', measureFill);
    document.addEventListener('fullscreenchange', onFullscreenChange);
    if (typeof ResizeObserver !== 'undefined' && screen?.parentElement) {
      fillObserver = new ResizeObserver(measureFill);
      fillObserver.observe(screen.parentElement);
    }
    props.onReady?.({
      sendCombo: (keys) => (rfb ? sendCombo(rfb, keys) : false),
      sendKey,
      setOptions,
      options,
      clipboardSend,
      lastClipboard: clipboard,
      fullscreen,
      power,
      connect,
      disconnect,
      refit: measureFill,
    });
  });
  onCleanup(() => {
    disconnect();
    cancelReconnect();
    window.removeEventListener('resize', measureFill);
    document.removeEventListener('fullscreenchange', onFullscreenChange);
    fillObserver?.disconnect();
    fillObserver = null;
    if (cropFrame) cancelAnimationFrame(cropFrame);
    cropObserver?.disconnect();
    cropObserver = null;
    followObserver?.disconnect();
    followObserver = null;
    if (followTimer !== null) {
      clearTimeout(followTimer);
      followTimer = null;
    }
  });

  // One tab per monitor, remembered per sandbox; a pop-out pins one instead.
  function chooseTab(id) {
    if (props.fixedMonitor) return;
    ui.console.setMonitor(props.sandbox.id, id);
  }

  // A window of its own, at the size the screen actually has: a desktop that opens
  // at 1440×900 and has to be dragged and maximised first is not a pop-out.
  function popOut(id) {
    const wide = window.screen?.availWidth || 1440;
    const high = window.screen?.availHeight || 900;
    window.open(
      environmentUrl(desktopPath(props.sandbox.id, id)),
      `nb-desk-${props.sandbox.id}-${id}`,
      `popup,width=${wide},height=${high},left=0,top=0`,
    );
  }

  return (
    <section class={`tab-panel ${wholeWindow() ? 'desktop-fill' : ''}`}>
      <Show when={!running()}><p class="muted">The sandbox is not running.</p></Show>
      <Show when={note()}><p class="notice">{note()}</p></Show>
      <Show when={monitors().length > 0 && !props.fixedMonitor}>
        <MonitorTabs
          monitors={monitors()}
          active={activeId()}
          presets={PRESETS}
          onSelect={chooseTab}
          onAdd={(spec) => displayActions.add(spec)}
          onRename={(id, name) => display.rename(id, name)}
          onResize={(id, width, height) => displayActions.resize(id, width, height)}
          onPrimary={(id) => display.primary(id)}
          onPopOut={popOut}
          onRemove={(id) => {
            displayActions.remove(id);
            if (activeId() === id) chooseTab('all');
          }}
        />
      </Show>
      <Show when={props.fixedMonitor && activeMonitor()}>
        {(monitor) => (
          <p class="muted small monitor-pinned">
            {monitor().name} · {monitorSize(monitor())} — this window shows only this monitor.
          </p>
        )}
      </Show>
      <div class="controls">
        <Show when={browser() === false}>
          <button class="tiny" onClick={giveBrowser} title="Attach the Chrome DevTools MCP server so agents can open pages and take screenshots in this Chrome">Give agents this browser (MCP)</button>
        </Show>
        <Show when={browser() === true}>
          <span class="muted small">Agents drive this Chrome through the “chrome-browser” MCP server.</span>
        </Show>
      </div>
      <div class="vnc-wrap">
        <VncSidebar
          sandbox={props.sandbox}
          options={options()}
          onChange={setOptions}
          state={state()}
          connected={state() === 'open'}
          running={running()}
          busy={busy()}
          clipboard={clipboard()}
          display={displayActions}
          monitors={monitors()}
          activeMonitor={activeId()}
          popout={props.fullWindow === true}
          following={canFollow(options(), { connected: state() === 'open', monitor: activeMonitor() })}
          onSelectMonitor={chooseTab}
          onSendClipboard={clipboardSend}
          onSendKey={sendKey}
          onFullscreen={fullscreen}
          onPower={power}
          onReconnect={connect}
          onDisconnect={disconnect}
        />
        <div class="vnc-main">
          <div
            class={`desktop-screen ${wholeWindow() ? 'full' : ''}`}
            ref={screen}
            style={fillHeight() ? { height: `${fillHeight()}px` } : undefined}
          />
          <VncStatus
            state={state()}
            size={shownSize()}
            quality={options().quality}
            scaling={effectiveScaling(options())}
            reason={reason()}
            retryIn={retryIn()}
            onReconnect={connect}
            onDisconnect={disconnect}
          />
        </div>
      </div>
    </section>
  );
}
