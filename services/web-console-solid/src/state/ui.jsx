// UI preferences and small shared UI state (contract C16, pattern J7).
//
// Persisted under localStorage['nestbox:ui'], and only presentation: sidebar, dock, tree view,
// last console choice per sandbox, log panes, palette recents, dismissed tours, the alert pop-up
// mute. The quiet destinations (a refusal hidden, ignored or allowed, for ten minutes) are the
// second persisted piece, in localStorage['nestbox:alert-quiet']: a view preference that expires
// by itself. Ignored alerts, selections and toasts live in memory only.
//
// Since migration 0091 the account also carries the alert pop-up switch (`alertPopups`), so the
// choice follows the person to another device instead of dying with this browser. localStorage is
// then only a cache: it paints the first frame, and the server's answer replaces it once the
// console has signed in.

import { createContext, createEffect, createSignal, onCleanup, onMount, useContext } from 'solid-js';
import { STORAGE_KEY, parse, serialize } from './uiPrefs.js';
import * as alertsApi from '../api/alerts.js';
import { request } from '../api/client.js';
import { SHELLLESS, parsePath } from '../routing.js';
import {
  destinationKey,
  isQuiet,
  nextQuietExpiry,
  popupsFromServer,
  popupsUntil,
  pruneQuiet,
  QUIET_KEY,
  quietFor,
  readQuiet,
  resolvePopups,
  writeQuiet,
} from './alertMute.js';
import { createMatcher, isTypingTarget } from './shortcuts.js';

const UiContext = createContext();

const IS_MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform || '');

// ---- keyboard registry: one window listener for every shortcut --------------------------

const keyHandlers = new Set();
let keyListening = false;

function onWindowKey(event) {
  const typing = isTypingTarget(event.target);
  for (const entry of [...keyHandlers]) {
    // A shortcut never fires while the user types, except Escape.
    if (typing && entry.combo !== 'Escape') continue;
    if (entry.matcher.feed(event)) {
      entry.handler(event);
    }
  }
}

// Register a shortcut such as `mod+k`, `?`, `Escape` or `g h`. Returns the stop function.
export function onKey(combo, handler) {
  const entry = { combo, handler, matcher: createMatcher(combo, { isMac: IS_MAC }) };
  keyHandlers.add(entry);
  if (!keyListening && typeof window !== 'undefined') {
    window.addEventListener('keydown', onWindowKey);
    keyListening = true;
  }
  return () => {
    keyHandlers.delete(entry);
    if (keyHandlers.size === 0 && keyListening) {
      window.removeEventListener('keydown', onWindowKey);
      keyListening = false;
    }
  };
}

function readStored() {
  try {
    return parse(typeof localStorage === 'undefined' ? null : localStorage.getItem(STORAGE_KEY));
  } catch {
    return parse(null);
  }
}

// The quiet destinations from the last visit. A blocked storage answers nothing, which is the same
// as nothing being quiet: an unreadable preference never silences a refusal.
function readStoredQuiet() {
  try {
    return readQuiet(typeof localStorage === 'undefined' ? null : localStorage.getItem(QUIET_KEY));
  } catch {
    return readQuiet(null);
  }
}

// ---- the account's copy of what the server has to know ---------------------------------

/** The preference document of the signed-in person (`GET`/`PUT`, migration 0091). */
const PREFERENCES_PATH = 'users/me/preferences';

/** How often a pop-out window asks how many refusals are waiting, in milliseconds. */
const POPOUT_COUNT_MS = 15000;

/** A leading `(3) ` in the window title, which this console put there. */
const TITLE_COUNT = /^\(\d+\)\s*/;

/** Read the account's preferences; `{}` when the server has none stored yet. */
async function readPreferences() {
  const answer = await request(PREFERENCES_PATH);
  return answer && typeof answer === 'object' ? answer : {};
}

/** Store preferences for the account. A failure leaves the cache in charge. */
function writePreferences(patch) {
  return request(PREFERENCES_PATH, { method: 'PUT', body: patch });
}

/** The window title without the count this console added, so a page keeps its own title. */
function titleBase() {
  const title = typeof document === 'undefined' ? '' : String(document.title || '');
  return title.replace(TITLE_COUNT, '');
}

/** Write `(N) <page title>` into the window title; a count of zero leaves the page's own title. */
function paintTitle(count) {
  if (typeof document === 'undefined') return;
  const next = count > 0 ? `(${count}) ${titleBase()}` : titleBase();
  if (document.title !== next) document.title = next;
}

// Provide `useUi()` to the tree.
export function UiProvider(props) {
  const initial = readStored();

  const [sidebarCollapsed, setSidebarCollapsed] = createSignal(initial.sidebarCollapsed);
  const [sidebarWidth, setSidebarWidth] = createSignal(initial.sidebarWidth);
  const [dockOpen, setDockOpen] = createSignal(initial.dockOpen);
  const [dockTab, setDockTab] = createSignal(initial.dockTab);
  const [dockHeight, setDockHeight] = createSignal(initial.dockHeight);
  const [treeView, setTreeView] = createSignal(initial.treeView);
  const [consoleModes, setConsoleModes] = createSignal(initial.consoleMode);
  const [monitorTabs, setMonitorTabs] = createSignal(initial.monitorTabs);
  const [vncPrefs, setVncPrefs] = createSignal(initial.vncOptions);
  const [logPanes, setLogPanes] = createSignal(initial.logPanes);
  const [recent, setRecent] = createSignal(initial.paletteRecent);
  const [alertPopups, setAlertPopups] = createSignal(initial.alertPopups);

  const [selectionKind, setSelectionKind] = createSignal(null);
  const [selectionIds, setSelectionIds] = createSignal(new Set());
  const [toasts, setToasts] = createSignal([]);
  const [paletteOpen, setPaletteOpen] = createSignal(false);
  const [helpAnchor, setHelpAnchor] = createSignal(null);
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [shortcutsOpen, setShortcutsOpen] = createSignal(false);
  const [alertCount, setAlertCount] = createSignal(0);
  const [ignored, setIgnored] = createSignal(new Set());
  const [quiet, setQuiet] = createSignal(readStoredQuiet());

  // Write the preferences whenever one of them changes.
  createEffect(() => {
    const text = serialize({
      sidebarCollapsed: sidebarCollapsed(),
      sidebarWidth: sidebarWidth(),
      dockOpen: dockOpen(),
      dockTab: dockTab(),
      dockHeight: dockHeight(),
      treeView: treeView(),
      consoleMode: consoleModes(),
      monitorTabs: monitorTabs(),
      vncOptions: vncPrefs(),
      logPanes: logPanes(),
      paletteRecent: recent(),
      toursDismissed: initial.toursDismissed,
      alertPopups: alertPopups(),
    });
    try {
      localStorage.setItem(STORAGE_KEY, text);
    } catch {
      // A full or blocked storage must not break the console.
    }
  });

  const timers = new Set();
  onCleanup(() => timers.forEach((timer) => clearTimeout(timer)));
  let toastSeq = 0;
  let popupTimer = null;

  // Remember a pop-up choice and wake the console when a timed mute ends, so the bell and the
  // Alerts tab stop saying "muted" on their own, without a reload.
  function applyPopups(value) {
    setAlertPopups(value);
    if (popupTimer !== null) {
      timers.delete(popupTimer);
      clearTimeout(popupTimer);
      popupTimer = null;
    }
    const until = popupsUntil(value, Date.now());
    if (until !== null) {
      popupTimer = setTimeout(() => {
        timers.delete(popupTimer);
        popupTimer = null;
        choosePopups('on');
      }, Math.max(0, until - Date.now()) + 50);
      timers.add(popupTimer);
    }
  }

  // The operator's own choice: keep it here and hand it to the account as well, so the next
  // device starts with it (migration 0091). A failed write is not an error the person can act
  // on — the switch works either way, and the next change tries again.
  function choosePopups(value) {
    applyPopups(value);
    writePreferences({ alertPopups: value }).catch(() => {});
  }

  // The account's copy is the truth; the cache above only painted the first frame. A server that
  // does not answer (offline, signed out, an older installation) leaves the cache in charge, and
  // an account that never stored a choice adopts this browser's, so a mute set before the server
  // kept one is not silently dropped.
  onMount(async () => {
    try {
      const stored = await readPreferences();
      const server = popupsFromServer(stored.alertPopups);
      // An account that never stored a choice keeps this browser's, but it is not written here:
      // at mount the security token may not be in the client yet, and a PUT without it answers
      // `auth.csrf_required`, which the session layer treats as "signed out". The first change
      // the person makes stores the choice (choosePopups).
      if (server !== null && JSON.stringify(server) !== JSON.stringify(alertPopups())) {
        applyPopups(server);
      }
    } catch {
      // Signed out, offline or an installation without the route: localStorage stays the truth.
    }
  });

  // A pop-out window has no topbar, so nothing would poll for it. It asks for the count itself,
  // and every window writes that count into its title: with four windows open, every tab says
  // whether something was refused, not only the one that carries the bell.
  onMount(() => {
    if (!SHELLLESS.has(parsePath(window.location.pathname).kind)) return;
    let stopped = false;
    const tick = async () => {
      try {
        const answer = await alertsApi.list({ window: '15m' });
        if (!stopped) setAlertCount((answer?.items || []).length);
      } catch {
        // A window that cannot ask keeps the count it had.
      }
    };
    tick();
    const timer = setInterval(tick, POPOUT_COUNT_MS);
    timers.add(timer);
    onCleanup(() => {
      stopped = true;
      clearInterval(timer);
      timers.delete(timer);
    });
  });

  // The count in the title follows the bell, and a page that sets its own title later (a pop-out
  // names its sandbox on mount) must not wipe it: watch the title element and re-apply.
  createEffect(() => paintTitle(alertCount()));
  onMount(() => {
    if (typeof MutationObserver === 'undefined') return;
    const node = document.querySelector('title');
    if (!node) return;
    const observer = new MutationObserver(() => paintTitle(alertCount()));
    observer.observe(node, { childList: true, characterData: true, subtree: true });
    onCleanup(() => observer.disconnect());
  });

  let quietTimer = null;

  // Wake the console at the first moment a quiet destination stops being quiet, so a card can
  // come back on time instead of waiting for the next poll to notice.
  function armQuiet(map) {
    if (quietTimer !== null) {
      timers.delete(quietTimer);
      clearTimeout(quietTimer);
      quietTimer = null;
    }
    const at = nextQuietExpiry(map, Date.now());
    if (at === null) return;
    quietTimer = setTimeout(() => {
      timers.delete(quietTimer);
      quietTimer = null;
      rememberQuiet(pruneQuiet(quiet(), Date.now()));
    }, Math.max(0, at - Date.now()) + 50);
    timers.add(quietTimer);
  }

  // Remember which destinations are quiet, and that they are quiet: the map is a view preference,
  // so a reload keeps the operator's choice. The bell count is never part of it.
  function rememberQuiet(map) {
    setQuiet(map);
    try {
      const text = writeQuiet(map, Date.now());
      if (text === null) localStorage.removeItem(QUIET_KEY);
      else localStorage.setItem(QUIET_KEY, text);
    } catch {
      // A full or blocked storage must not break the console.
    }
    armQuiet(map);
  }

  // A quiet destination restored from the last visit ends on time too, not at the next poll.
  armQuiet(quiet());

  const ui = {
    sidebar: {
      collapsed: sidebarCollapsed,
      setCollapsed: setSidebarCollapsed,
      width: sidebarWidth,
      setWidth: setSidebarWidth,
    },
    dock: {
      open: dockOpen,
      setOpen: setDockOpen,
      tab: dockTab,
      setTab: setDockTab,
      height: dockHeight,
      setHeight: setDockHeight,
    },
    tree: { view: treeView, setView: setTreeView },
    selection: {
      ids: selectionIds,
      kind: selectionKind,
      // Select or deselect one id; selecting another kind starts a new selection.
      toggle(kind, id) {
        const next = new Set(selectionKind() === kind ? selectionIds() : []);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        setSelectionKind(next.size ? kind : null);
        setSelectionIds(next);
      },
      clear() {
        setSelectionKind(null);
        setSelectionIds(new Set());
      },
      set(kind, ids) {
        setSelectionKind(ids.length ? kind : null);
        setSelectionIds(new Set(ids));
      },
    },
    toast: {
      queue: toasts,
      // Show a toast; `undo` is an optional function the Undo button calls. Returns its id.
      show({ tone = 'info', text, undo = null, ms = 6000 }) {
        toastSeq += 1;
        const id = toastSeq;
        setToasts((list) => [...list, { id, tone, text, undo }].slice(-5));
        if (ms > 0) {
          const timer = setTimeout(() => {
            timers.delete(timer);
            ui.toast.dismiss(id);
          }, ms);
          timers.add(timer);
        }
        return id;
      },
      dismiss(id) {
        setToasts((list) => list.filter((toast) => toast.id !== id));
      },
    },
    palette: {
      isOpen: paletteOpen,
      open: () => setPaletteOpen(true),
      close: () => setPaletteOpen(false),
      recent,
      // Remember an opened result (`{ id, label, path }`), newest first, at most eight.
      addRecent(item) {
        setRecent((list) => [item, ...list.filter((entry) => entry.id !== item.id)].slice(0, 8));
      },
    },
    help: {
      isOpen: helpOpen,
      anchor: helpAnchor,
      // Open the help drawer, optionally at `slug#heading`.
      open(anchor = null) {
        setHelpAnchor(anchor);
        setHelpOpen(true);
      },
      close: () => setHelpOpen(false),
    },
    shortcuts: {
      isOpen: shortcutsOpen,
      open: () => setShortcutsOpen(true),
      close: () => setShortcutsOpen(false),
    },
    alerts: {
      count: alertCount,
      setCount: setAlertCount,
      // Ignored alerts last until the page reloads; they are never persisted.
      ignore(id) {
        setIgnored((set) => new Set(set).add(id));
      },
      isIgnored: (id) => ignored().has(id),
      // The stored pop-up choice: 'on', 'off' (until the operator turns them on), or { until }.
      popupsValue: alertPopups,
      // Resolved now: an expired timed mute counts as 'on'. `choosePopups` wakes the console at
      // the end of the mute, so this does not need a polling clock of its own.
      popups: () => resolvePopups(alertPopups(), Date.now()),
      // The end of a live timed mute, for "muted until 15:40"; null when on or untimed.
      popupEnds: () => popupsUntil(alertPopups(), Date.now()),
      // Mute or unmute the pop-ups. The count (`count`) is never part of this.
      setPopups: choosePopups,
      // A destination that was hidden, ignored or allowed stays quiet for ten minutes: its card
      // does not come back on the next poll, and a reload does not undo it. The alert stays open,
      // so the count above keeps it; only the pop-up is quiet.
      isQuiet: (alert) => isQuiet(quiet(), destinationKey(alert), Date.now()),
      // How many destinations are quiet now, for "Show pop-ups again · 3".
      quietCount: () => Object.keys(quiet()).length,
      // Hide one pop-up card for ten minutes.
      quietOne(alert) {
        const key = destinationKey(alert);
        if (!key) return;
        rememberQuiet(quietFor(quiet(), key, Date.now()));
      },
      // Hide every card of `list` in one write.
      quietAll(list) {
        const now = Date.now();
        let map = pruneQuiet(quiet(), now);
        for (const alert of Array.isArray(list) ? list : []) {
          const key = destinationKey(alert);
          if (key) map = quietFor(map, key, now);
        }
        rememberQuiet(map);
      },
      // Bring the quiet pop-ups back now, without touching the mute or the count.
      showAll() {
        rememberQuiet({});
      },
    },
    console: {
      mode: (sandboxId) => consoleModes()[sandboxId] || null,
      setMode(sandboxId, mode) {
        setConsoleModes((all) => ({ ...all, [sandboxId]: mode }));
      },
      // The desktop viewer's options of one sandbox, always complete.
      vncOptions: (sandboxId) => vncPrefs()[sandboxId] || null,
      // Change some of them; the rest keeps the value this browser stored.
      setVncOptions(sandboxId, patch) {
        setVncPrefs((all) => ({ ...all, [sandboxId]: { ...(all[sandboxId] || {}), ...patch } }));
      },
      // The monitor tab this browser watches in one sandbox: `all`, or a monitor id.
      monitor: (sandboxId) => monitorTabs()[sandboxId] || 'all',
      setMonitor(sandboxId, monitor) {
        setMonitorTabs((all) => ({ ...all, [sandboxId]: monitor || 'all' }));
      },
    },
    logs: { panes: logPanes, setPanes: setLogPanes },
  };

  return <UiContext.Provider value={ui}>{props.children}</UiContext.Provider>;
}

// The UI store of the current app.
export function useUi() {
  return useContext(UiContext);
}
