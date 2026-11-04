// The grouped menu, the scope switcher, and who is signed in.
//
// The menu arrives as data from `navigation.js`. This file decides only how a
// group and an entry look; it does not know which routes exist.

import { For } from 'solid-js';
import { useSession } from '../../state/session.jsx';
import ContextBar from '../tenants/ContextBar.jsx';

export default function Sidebar(props) {
  const session = useSession();

  return (
    <aside class="sidebar">
      <div class="brand">
        <span class="brand-mark">nestbox<span class="brand-cursor">_</span></span>
        <span class="brand-sub">control</span>
      </div>

      <ContextBar />

      <nav class="nav" aria-label="Main">
        <For each={props.menu}>
          {(group) => (
            <section class="nav-group">
              <h2 class="nav-heading">{group.label}</h2>
              <For each={group.routes}>
                {(item) => (
                  <button
                    class="nav-item"
                    aria-current={props.isActive(item) ? 'page' : undefined}
                    onClick={() => props.onSelect(item)}
                  >
                    <span class="nav-item-label">{item.label}</span>
                  </button>
                )}
              </For>
            </section>
          )}
        </For>
      </nav>

      <footer class="sidebar-foot">
        <p class="muted small">
          {session.identity()?.display_name} · {session.identity()?.role}
        </p>
        <button class="secondary" onClick={session.signOut}>Sign out</button>
      </footer>
    </aside>
  );
}
