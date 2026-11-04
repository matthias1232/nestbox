// The strip above every page: where am I, jump anywhere, and how dense should
// the tables be.
//
// It deliberately owns no live state. A screen that streams events shows its own
// pulse; a permanent "live" lamp in the chrome would keep claiming a connection
// the shell cannot verify.

import { Show } from 'solid-js';
import Breadcrumb from './Breadcrumb.jsx';

export default function Topbar(props) {
  return (
    <header class="topbar">
      <div class="topbar-left">
        <button
          class="topbar-menu"
          aria-label="Open the menu"
          onClick={props.onToggleSidebar}
        >
          ≡
        </button>
        <Breadcrumb items={props.items} />
      </div>

      <div class="topbar-actions">
        <Show when={props.live}>
          <span
            class="live-indicator"
            classList={{ on: props.live.connected }}
            title={props.live.connected
              ? `Live events connected${props.live.last ? ` · last at ${new Date(props.live.last).toLocaleTimeString()}` : ''}`
              : 'Live events disconnected'}
          >
            <i aria-hidden="true" />
            {props.live.connected ? 'Live' : 'Offline'}
          </span>
        </Show>
        <button
          class="topbar-density"
          aria-label="Open the guide for this screen"
          title="Open the guide for this screen"
          onClick={props.onOpenHelp}
        >?</button>
        <button
          class="topbar-search"
          onClick={props.onOpenPalette}
          aria-label="Open the command palette"
        >
          <span>Jump to…</span>
          <kbd>Ctrl K</kbd>
        </button>
        <button
          class="topbar-density"
          onClick={props.onToggleDensity}
          aria-label={props.density === 'compact' ? 'Use comfortable density' : 'Use compact density'}
          title={props.density === 'compact' ? 'Comfortable density' : 'Compact density'}
        >
          {props.density === 'compact' ? 'Comfort' : 'Compact'}
        </button>
      </div>
    </header>
  );
}
