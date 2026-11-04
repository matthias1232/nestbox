// One KPI: a label, a large tabular number, and an optional hint.
//
// The number is the server's. This component formats it and never derives a
// second total, because two totals that disagree are worse than one that is
// slightly stale.

import { Show } from 'solid-js';
import { Dynamic } from 'solid-js/web';

export default function StatTile(props) {
  return (
    <Dynamic
      component={props.onClick ? 'button' : 'div'}
      type={props.onClick ? 'button' : undefined}
      class="stat-tile"
      classList={{ clickable: Boolean(props.onClick), [`tone-${props.tone}`]: Boolean(props.tone) }}
      onClick={props.onClick}
    >
      <span class="stat-tile-label">{props.label}</span>
      <span class="stat-tile-value">{props.value}</span>
      <Show when={props.hint}>
        <span class="stat-tile-hint">{props.hint}</span>
      </Show>
    </Dynamic>
  );
}
