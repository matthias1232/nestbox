// The path from the platform down to the current screen.
//
// Every entry but the last is a button, so a breadcrumb is also a way back. It
// renders what it is given and knows nothing about routes; `Topbar.jsx` decides
// what the path is.

import { For, Show } from 'solid-js';

export default function Breadcrumb(props) {
  return (
    <nav class="breadcrumb" aria-label="Breadcrumb">
      <For each={props.items || []}>
        {(item, index) => (
          <>
            <Show when={index() > 0}>
              <span class="breadcrumb-sep" aria-hidden="true">/</span>
            </Show>
            <Show
              when={item.onClick && index() < (props.items || []).length - 1}
              fallback={<span class="breadcrumb-current">{item.label}</span>}
            >
              <button class="breadcrumb-link" onClick={item.onClick}>{item.label}</button>
            </Show>
          </>
        )}
      </For>
    </nav>
  );
}
