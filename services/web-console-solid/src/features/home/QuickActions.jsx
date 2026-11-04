// The four things people do most, as one list.
//
// The list is data so the home screen shows the same actions in the same order
// to everyone with the role that may open them. The component renders; it does
// not decide whether a route exists.

import { For, Show } from 'solid-js';

const ACTIONS = [
  { route: 'my', title: 'Open my sandboxes', hint: 'Start, stop, and watch your own work.' },
  { route: 'models', title: 'Deploy a model', hint: 'Pick a node that fits, then wait for ready.' },
  { route: 'policies', title: 'Write a policy', hint: 'Allow one destination, or review the default.' },
  { route: 'docs', title: 'Read the guide', hint: 'Recipes for the first hour and the first incident.' },
];

export default function QuickActions(props) {
  return (
    <div class="quick-actions">
      <For each={ACTIONS}>
        {(action) => (
          <Show when={!props.allowed || props.allowed(action.route)}>
            <button class="quick-action" onClick={() => props.onOpen(action.route)}>
              <strong>{action.title}</strong>
              <span class="muted small">{action.hint}</span>
            </button>
          </Show>
        )}
      </For>
    </div>
  );
}
