// The noVNC options of the desktop console, as pure functions.
//
// Proxmox's noVNC sidebar is a thin layer over one object: an `RFB` connection has
// properties for scaling, quality, compression and the cursor, and methods for
// keys and clipboard. Everything that can be decided without a connection lives
// here, so the canvas and the sidebar stay small and this file is testable with
// `node --test`.
import * as keySymModule from '@novnc/novnc/lib/input/keysym.js';

// The keysym table ships as CommonJS. Vite hands its `default` export through the
// namespace, Node wraps it once more; both shapes resolve to the plain table.
const KeySym = [
  keySymModule,
  keySymModule?.default,
  keySymModule?.default?.default,
].find((candidate) => candidate && candidate.XK_F1 !== undefined) || {};

/** One key that is pressed: the X11 keysym the server reads and the DOM code. */
const key = (keysym, code) => Object.freeze({ keysym, code });

const CTRL = key(KeySym.XK_Control_L, 'ControlLeft');
const ALT = key(KeySym.XK_Alt_L, 'AltLeft');
const WIN = key(KeySym.XK_Super_L, 'MetaLeft');
const SHIFT = key(KeySym.XK_Shift_L, 'ShiftLeft');

/** What a fresh desktop viewer starts with: the desktop follows the window. */
export const DEFAULTS = Object.freeze({
  scaling: 'follow',
  viewOnly: false,
  quality: 6,
  compression: 2,
  dotCursor: false,
  shared: true,
  reconnect: true,
  reconnectDelay: 5,
});

/** The three ways the picture meets the window. */
export const SCALINGS = Object.freeze(['follow', 'local', 'none']);

/**
 * The scaling names an older console stored, and what they are called now.
 *
 * `remote` asked the desktop to take the window's size; that is what `follow`
 * does, plus the 400 ms settle and the write-back of the layout. A stored
 * `remote` therefore reads as `follow` instead of falling back to the default.
 */
const RENAMED_SCALINGS = Object.freeze({ remote: 'follow' });

/**
 * How long the picture has to be still before the desktop is asked to match it.
 *
 * A window drag is dozens of sizes; the person wants the last one. 400 ms is
 * short enough to feel immediate and long enough that one drag is one request.
 */
export const FOLLOW_MS = 400;

/**
 * The sentence that says follow lost to an explicit choice.
 *
 * A person who picks a size means it: the window must not undo that at the next
 * resize. The choice is theirs to take back in the sidebar.
 */
export const FOLLOW_OFF_NOTE =
  'Follow is off: the desktop keeps the size you chose. Pick "Follow the window" to let it track this window again.';

/** The key combos the sidebar sends, in the order they are pressed. */
export const KEYS = Object.freeze({
  ctrlAltDel: Object.freeze([CTRL, ALT, key(KeySym.XK_Delete, 'Delete')]),
  ...Object.fromEntries(
    Array.from({ length: 12 }, (_, index) => {
      const n = index + 1;
      return [`ctrlAltF${n}`, Object.freeze([CTRL, ALT, key(KeySym[`XK_F${n}`], `F${n}`)])];
    }),
  ),
  tab: Object.freeze([key(KeySym.XK_Tab, 'Tab')]),
  esc: Object.freeze([key(KeySym.XK_Escape, 'Escape')]),
  ctrl: Object.freeze([CTRL]),
  alt: Object.freeze([ALT]),
  win: Object.freeze([WIN]),
  shift: Object.freeze([SHIFT]),
  printScreen: Object.freeze([key(KeySym.XK_Print, 'PrintScreen')]),
});

/** The sticky modifiers of the Send key section, by the name in `KEYS`. */
export const STICKY = Object.freeze(['ctrl', 'alt', 'win', 'shift']);

// A number the sliders offer: an integer inside the range, or the fallback.
const whole = (value, low, high, fallback) =>
  typeof value === 'number' && Number.isFinite(value)
    ? Math.min(high, Math.max(low, Math.round(value)))
    : fallback;

/**
 * One complete, well-typed option object.
 *
 * A stored value from an older console (or a hand-edited localStorage) must never
 * make the viewer unusable, so every field falls back to its default.
 */
export function sanitizeOptions(raw) {
  const input = raw && typeof raw === 'object' ? raw : {};
  const stored = RENAMED_SCALINGS[input.scaling] || input.scaling;
  return {
    scaling: SCALINGS.includes(stored) ? stored : DEFAULTS.scaling,
    viewOnly: input.viewOnly === true,
    quality: whole(input.quality, 0, 9, DEFAULTS.quality),
    compression: whole(input.compression, 0, 9, DEFAULTS.compression),
    dotCursor: input.dotCursor === true,
    shared: input.shared === false ? false : DEFAULTS.shared,
    reconnect: input.reconnect === false ? false : DEFAULTS.reconnect,
    reconnectDelay: whole(input.reconnectDelay, 1, 60, DEFAULTS.reconnectDelay),
  };
}

/**
 * The scaling that is really applied.
 *
 * A view-only stream is opened with `?view=1` and the control API drops its
 * resize messages, so asking the desktop to take this window's size would leave
 * the picture cropped at one pixel for one pixel. Such a viewer scales instead.
 */
export function effectiveScaling(options) {
  const wanted = options?.scaling;
  return options?.viewOnly === true && wanted === 'follow' ? 'local' : wanted;
}

/**
 * Whether this viewer may ask the desktop to take the window's size right now.
 *
 * `context` is what only the caller knows: whether the stream is open, and
 * whether the window shows a single monitor — a monitor tab is a crop of the one
 * framebuffer, so resizing that framebuffer would move the ground under the crop.
 */
export function canFollow(options, context = {}) {
  if (options?.scaling !== 'follow') return false;
  if (options?.viewOnly === true) return false;
  if (context.connected === false) return false;
  if (context.monitor) return false;
  return true;
}

/**
 * The patch that ends follow when a person picks a size, or null.
 *
 * A preset, an added monitor or a rotation is a decision about the screen. Follow
 * would undo it at the next resize, so the explicit choice wins and switches the
 * scaling to `none`; the caller shows `FOLLOW_OFF_NOTE` so the person knows why
 * the desktop stopped tracking the window.
 */
export function followOff(options) {
  return options?.scaling === 'follow' ? { scaling: 'none' } : null;
}

/**
 * Ask the desktop to take this window's size now.
 *
 * noVNC's `resizeSession` setter sends a SetDesktopSize request as soon as it is
 * given `true`, which is the one public way to trigger it outside noVNC's own
 * 500 ms window-resize timer. The browser window is not the only thing that
 * moves this picture — the sidebar and the dock do too — so the console needs its
 * own trigger, and that trigger is the 400 ms `FOLLOW_MS` in `DesktopTab`.
 *
 * @returns whether a request was started; a view-only stream cannot ask.
 */
export function requestFollowSize(rfb) {
  if (!rfb) return false;
  if (rfb.viewOnly === true) return false;
  rfb.resizeSession = true;
  return true;
}

/**
 * Put the options onto a live (or connecting) `RFB`.
 *
 * Clipping is set before scaling, because noVNC lets scaling win over clipping:
 * in the other order a switch from "None" to "Local scaling" would leave a
 * clipping viewport behind the scaled picture.
 *
 * @returns the options that were applied, so the caller can show them.
 */
export function applyOptions(rfb, options) {
  const wanted = sanitizeOptions({ ...DEFAULTS, ...(options || {}) });
  if (!rfb) return wanted;
  // Clipping before scaling, because noVNC lets scaling win over clipping.
  // `follow` keeps the picture at one pixel for one pixel and clips the moment
  // before the desktop has caught up: no letterbox, no squeezed pixels.
  rfb.clipViewport = wanted.scaling !== 'local';
  rfb.scaleViewport = wanted.scaling === 'local';
  rfb.resizeSession = wanted.scaling === 'follow';
  rfb.viewOnly = wanted.viewOnly;
  rfb.qualityLevel = wanted.quality;
  rfb.compressionLevel = wanted.compression;
  rfb.showDotCursor = wanted.dotCursor;
  return wanted;
}

/**
 * Press every key in order and release them in reverse.
 *
 * That is what a keyboard does with a combo: modifiers go down first, come up
 * last, and the key in the middle is the one the desktop reacts to.
 *
 * @param keys a `KEYS` entry, a name from `KEYS`, or a list of key objects.
 * @returns whether anything was sent.
 */
export function sendCombo(rfb, keys) {
  const list = Array.isArray(keys) ? keys : KEYS[keys] || [];
  if (!rfb || list.length === 0) return false;
  for (const entry of list) rfb.sendKey(entry.keysym, entry.code, true);
  for (let index = list.length - 1; index >= 0; index -= 1) {
    rfb.sendKey(list[index].keysym, list[index].code, false);
  }
  return true;
}

/**
 * The keys a send-key click actually sends: the sticky modifiers first, then the
 * key itself, without a modifier that is already part of the combo.
 */
export function withSticky(sticky, keys) {
  const held = (sticky || []).filter((name) => KEYS[name]?.length === 1);
  const list = Array.isArray(keys) ? keys : KEYS[keys] || [];
  const modifiers = held.map((name) => KEYS[name][0]);
  return [...modifiers, ...list.filter((entry) => !modifiers.some((m) => m.keysym === entry.keysym))];
}

/**
 * The words of the status bar: what the viewer is doing right now.
 *
 * @param state `idle`, `connecting`, `open` or `closed`.
 * @param details `{ size: {width, height} | null, quality, reason }`.
 */
export function statusText(state, details = {}) {
  if (state === 'open') {
    const size = details.size;
    const quality = whole(details.quality, 0, 9, DEFAULTS.quality);
    const follow = details.scaling === 'follow' ? ', following the window' : '';
    return size
      ? `Connected (${size.width}×${size.height}, quality ${quality}${follow})`
      : `Connected (quality ${quality}${follow})`;
  }
  if (state === 'connecting') return 'Connecting…';
  if (state === 'closed') return details.reason ? `Disconnected — ${details.reason}` : 'Disconnected';
  return 'Not connected';
}

/** The window width below which the sidebar costs the picture more than it gives. */
export const SIDEBAR_COLLAPSE_PX = 1100;

/** Whether the desktop sidebar starts out collapsed: always in a pop-out, and on a narrow window. */
export function sidebarCollapsedByDefault(shape = {}) {
  if (shape.popout === true) return true;
  return !(Number(shape.width) >= SIDEBAR_COLLAPSE_PX);
}

/**
 * The sidebar state after the window changed shape or the person clicked.
 *
 * A pop-out always starts collapsed and a narrow window starts collapsed, because
 * 228 px of controls beside a small picture is a picture nobody can read. A click
 * on the chevron is the person's decision and wins until the shape of the window
 * changes again — then the default applies once more, and the click is forgotten.
 */
export function sidebarState(previous, shape = {}) {
  const wanted = sidebarCollapsedByDefault(shape);
  if (!previous) return { collapsed: wanted, auto: wanted, manual: false };
  if (previous.manual && previous.auto === wanted) return previous;
  return { collapsed: wanted, auto: wanted, manual: false };
}
