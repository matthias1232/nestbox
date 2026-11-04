// A page's title block: what this screen is, and what I can do from here.
//
// One component for every screen, so an h1, a subtitle, and the primary action
// sit in the same place everywhere instead of each page inventing its own
// spacing.

import { Show } from 'solid-js';

export default function PageHeader(props) {
  return (
    <header class="page-header">
      <div class="page-header-text">
        <h1>{props.title}</h1>
        <Show when={props.subtitle}>
          <p class="page-header-subtitle">{props.subtitle}</p>
        </Show>
      </div>
      <Show when={props.actions}>
        <div class="page-header-actions">{props.actions}</div>
      </Show>
    </header>
  );
}
