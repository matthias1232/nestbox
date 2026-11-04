// Every alert the overview can produce, in one list.
//
// The home screen shows the first twelve as a summary. This page is where a
// person goes when they need the whole list, and it is deliberately the same
// `alertsFor` function: two alert lists that disagree would be a bug nobody
// could explain.

import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import PageHeader from '../shell/PageHeader.jsx';
import Panel from '../../components/Panel.jsx';
import Empty from '../../components/Empty.jsx';
import Segmented from '../../components/Segmented.jsx';
import { docsPath, navigate } from '../../routing.js';
import { useHome, alertsFor } from './useHome.js';
import './home.css';

const TONES = [
  { id: '', label: 'All' },
  { id: 'bad', label: 'Critical' },
  { id: 'warn', label: 'Warning' },
];

export default function AlertsPage(props) {
  const state = useHome(props.role);
  const [tone, setTone] = createSignal('');
  const all = createMemo(() => alertsFor(state.data(), state.errors()));
  const shown = createMemo(() => (tone() ? all().filter((alert) => alert.tone === tone()) : all()));

  onMount(() => {
    state.load();
    const timer = setInterval(state.load, 15000);
    onCleanup(() => clearInterval(timer));
  });

  return (
    <div class="page home-page">
      <PageHeader
        title="Alerts"
        subtitle="Nodes, sandboxes, and platform containers that are not healthy, plus every source that could not be read."
        actions={
          <>
            <button class="secondary" onClick={() => navigate(docsPath('troubleshooting'))}>What to do</button>
            <button class="secondary" onClick={() => state.load()}>{state.loading() ? 'Refreshing…' : 'Refresh'}</button>
          </>
        }
      />

      <Segmented
        options={TONES.map((option) => ({ value: option.id, label: option.label }))}
        value={tone()}
        onChange={setTone}
      />

      <Panel title={`${shown().length} alert${shown().length === 1 ? '' : 's'}`}>
        <Show
          when={shown().length > 0}
          fallback={<Empty title="Nothing needs attention" hint="Every source answered and every node, sandbox and container reports healthy." />}
        >
          <ul class="alert-list">
            <For each={shown()}>
              {(alert) => (
                <li class="alert-row" data-tone={alert.tone}>
                  <span class="alert-dot" aria-hidden="true" />
                  <span>
                    <strong>{alert.title}</strong>
                    <span class="muted small">{alert.detail}</span>
                  </span>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </Panel>

      <Panel title="Sources" subtitle="A source that failed is an alert, not a zero">
        <ul class="alert-list">
          <For each={state.errors()}>
            {(message) => (
              <li class="alert-row" data-tone="bad">
                <span class="alert-dot" aria-hidden="true" />
                <span><strong>{message}</strong></span>
              </li>
            )}
          </For>
          <Show when={state.errors().length === 0}>
            <li class="muted small">Every source answered.</li>
          </Show>
        </ul>
      </Panel>
    </div>
  );
}
