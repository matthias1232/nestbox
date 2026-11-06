// The three ways to reach a node, as the API wrote them (ADR 0072).
//
// Presentation only: the commands arrive finished and are copied, never rebuilt. Used by
// the node's Access tab and by a sandbox's Connect panel, so the two cannot disagree about
// what an operator should type.

import { For, Show, createSignal } from 'solid-js';

const KIND = {
  via_gateway: 'Through the gateway',
  overlay: 'Over the overlay',
  lan: 'On its LAN',
};

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

function CopyCommand(props) {
  const [done, setDone] = createSignal(false);
  return (
    <button
      class="tiny"
      title="Copy the command"
      aria-label={`Copy the command ${props.text}`}
      onClick={async () => {
        if (await copy(props.text)) {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        }
      }}
    >
      {done() ? 'Copied' : 'Copy'}
    </button>
  );
}

export default function NodeWays(props) {
  return (
    <For each={props.ways || []}>
      {(way) => (
        <section class="connect-block node-way">
          <h3>
            {KIND[way.kind] || way.kind}
            <Show when={way.address}>
              <span class="mono mild"> {way.address}</span>
            </Show>
          </h3>
          <Show when={way.note}>
            <p class="muted small">{way.note}</p>
          </Show>
          <For each={way.commands}>
            {(command) => (
              <div class="node-command">
                <pre class="mono">{command}</pre>
                <CopyCommand text={command} />
              </div>
            )}
          </For>
        </section>
      )}
    </For>
  );
}
