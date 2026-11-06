// The top bar: menu button, wordmark, the data-center picker, search, alerts, help and the user.
//
// The bell is a split control (U05): the bell itself opens the alert list under the bar (A15 — the
// dock's Alerts tab is one click further in the footer of that list); the small ▾ opens the
// pop-up menu (on, mute for an hour, mute until turned on). Muted, the bell draws the crossed
// bell, and a new refusal makes the count flash once — the count never stops.
import { Show, createEffect, createSignal, onCleanup } from 'solid-js';
import { useSession } from '../../state/session.jsx';
import { useUi } from '../../state/ui.jsx';
import ContextBar from '../tenants/ContextBar.jsx';
import KeyHint from '../../components/KeyHint.jsx';
import { Icon } from '../../components/icons.jsx';
import { navigate, paths } from '../../routing.js';
import AlertPopover from '../dock/AlertPopover.jsx';

const HOUR_MS = 60 * 60 * 1000;

export default function Topbar(props) {
  const session = useSession();
  const ui = useUi();
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [bellMenuOpen, setBellMenuOpen] = createSignal(false);
  const [popoverOpen, setPopoverOpen] = createSignal(false);
  const [flash, setFlash] = createSignal(false);
  let userRoot;
  let bellRoot;
  let flashTimer = null;
  let lastCount = ui.alerts.count();

  // Close a menu on a click elsewhere or on Escape; both listeners go with the component.
  function onDocClick(event) {
    if (menuOpen() && userRoot && !userRoot.contains(event.target)) setMenuOpen(false);
    if (bellMenuOpen() && bellRoot && !bellRoot.contains(event.target)) setBellMenuOpen(false);
    // The popover lives inside the bell group, so a click in it counts as a click on the bell.
    if (popoverOpen() && bellRoot && !bellRoot.contains(event.target)) setPopoverOpen(false);
  }
  function onDocKey(event) {
    if (event.key === 'Escape') {
      // A dialog opened from the popover (the "forever" question) answers this Escape itself.
      if (document.querySelector('.nb-dialog')) return;
      setMenuOpen(false);
      setBellMenuOpen(false);
      setPopoverOpen(false);
    }
  }
  document.addEventListener('click', onDocClick);
  document.addEventListener('keydown', onDocKey);
  onCleanup(() => {
    document.removeEventListener('click', onDocClick);
    document.removeEventListener('keydown', onDocKey);
    if (flashTimer !== null) clearTimeout(flashTimer);
  });

  // A new refusal while the pop-ups are muted: flash the count once for 600 ms, nothing else.
  createEffect(() => {
    const count = ui.alerts.count();
    const muted = ui.alerts.popups() === 'off';
    if (count > lastCount && muted) {
      if (flashTimer !== null) clearTimeout(flashTimer);
      setFlash(false);
      setTimeout(() => setFlash(true), 0);
      flashTimer = setTimeout(() => {
        setFlash(false);
        flashTimer = null;
      }, 620);
    }
    lastCount = count;
  });

  function choosePopups(value) {
    setBellMenuOpen(false);
    ui.alerts.setPopups(value);
  }

  return (
    <header class="cc-topbar">
      <button class="ghost cc-menu-button" aria-label="Open the menu" onClick={() => props.onMenu?.()}>
        <span aria-hidden="true">☰</span>
      </button>
      <a class="brand-mark" href="/" onClick={(event) => { event.preventDefault(); navigate(paths.home()); }}>nestbox<i>_</i></a>
      {/* The scope the whole console reads: organisation ▸ data center ▸ site. The site is the
          third level since the add-node wizard asks where a machine goes; ContextBar owns it. */}
      <div class="cc-context" role="group" aria-label="Scope" data-tour="context"
           title="Organisation, data center and site this console works in">
        <ContextBar />
      </div>
      <button class="cc-search" data-tour="search" aria-label="Search" onClick={() => ui.palette.open()}>
        <span>Search…</span>
        <KeyHint keys="mod+k" />
      </button>
      <div class="cc-bell-group" ref={bellRoot}>
        <button
          class="ghost cc-bell"
          aria-label={`Alerts, ${ui.alerts.count()} waiting`}
          aria-haspopup="dialog"
          aria-expanded={popoverOpen()}
          onClick={() => {
            setBellMenuOpen(false);
            setPopoverOpen(!popoverOpen());
          }}
        >
          <Show when={ui.alerts.popups() === 'off'} fallback={<Icon name="Bell" />}>
            <Icon name="BellOff" />
          </Show>
          <span
            class="cc-bell-count mono"
            classList={{ hot: ui.alerts.count() > 0, flash: flash() }}
          >{ui.alerts.count()}</span>
        </button>
        <button
          class="ghost cc-bell-more"
          aria-label="Alert pop-up settings"
          aria-haspopup="menu"
          aria-expanded={bellMenuOpen()}
          onClick={() => {
            setPopoverOpen(false);
            setBellMenuOpen(!bellMenuOpen());
          }}
        >
          <span aria-hidden="true">▾</span>
        </button>
        <Show when={bellMenuOpen()}>
          <div class="cc-menu-pop cc-bell-menu" role="menu" aria-label="Alert pop-ups">
            <button role="menuitem" onClick={() => choosePopups('off')}>Pop-ups off, just the count</button>
            <button role="menuitem" onClick={() => choosePopups({ until: Date.now() + HOUR_MS })}>Pop-ups on for 1 hour</button>
            <button role="menuitem" onClick={() => choosePopups('on')}>Pop-ups on until I turn them off</button>
            <Show when={ui.alerts.quietCount() > 0}>
              {/* A1 left the bell menu to the shell: hidden or allowed destinations stay
                  quiet for ten minutes, and this is the one place to bring them back
                  before then. The count keeps counting either way. */}
              <button
                role="menuitem"
                onClick={() => { setBellMenuOpen(false); ui.alerts.showAll(); }}
              >Show pop-ups again · {ui.alerts.quietCount()}</button>
            </Show>
          </div>
        </Show>
        {/* The list of refusals, under the bell (A15). It covers the top right corner only; a
            click outside or Escape closes it, and the dock's Alerts tab stays one line away. */}
        <Show when={popoverOpen()}>
          <AlertPopover onClose={() => setPopoverOpen(false)} />
        </Show>
      </div>
      <button class="ghost cc-icon-button" aria-label="Help" title="Help" onClick={() => ui.help.open()}><Icon name="Help" /></button>
      <div class="cc-user-menu" ref={userRoot}>
        <button
          class="ghost cc-user"
          aria-haspopup="menu"
          aria-expanded={menuOpen()}
          onClick={() => setMenuOpen(!menuOpen())}
        >
          {session.identity()?.display_name} · <span class="muted">{session.identity()?.role}</span>
        </button>
        <Show when={menuOpen()}>
          <div class="cc-menu-pop" role="menu">
            <button role="menuitem" onClick={() => { setMenuOpen(false); session.signOut(); }}>Sign out</button>
          </div>
        </Show>
      </div>
    </header>
  );
}
