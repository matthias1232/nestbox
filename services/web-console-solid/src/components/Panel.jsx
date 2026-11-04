// A titled surface.
//
// One panel shape for the home screen and the detail pages, so a heading, an
// optional action, and the body sit in the same place instead of every screen
// drawing its own card.

import { Show } from 'solid-js';

export default function Panel(props) {
  return (
    <section class="panel" classList={{ [props.class]: Boolean(props.class) }}>
      <Show when={props.title || props.actions}>
        <header class="panel-head">
          <div>
            <Show when={props.title}>
              <h2 class="panel-title">{props.title}</h2>
            </Show>
            <Show when={props.subtitle}>
              <p class="panel-subtitle muted small">{props.subtitle}</p>
            </Show>
          </div>
          <Show when={props.actions}>
            <div class="panel-actions">{props.actions}</div>
          </Show>
        </header>
      </Show>
      <div class="panel-body">{props.children}</div>
    </section>
  );
}
