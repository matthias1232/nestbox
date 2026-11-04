// Install one model on several nodes, one node at a time.
//
// Sequential on purpose: twenty concurrent installs would compete for the same
// registry and the same disk, and a failure would be hard to attribute. The
// wizard shows every node's own outcome, and a retry runs only the nodes that
// failed.
//
// The catalogue was classified against one node. For any other node the fit is
// unknown here; the server still refuses an install that does not fit, and the
// error is shown per node.

import { For, Show, createEffect, createMemo, createSignal, on } from 'solid-js';
import * as models from '../../api/models.js';
import { planInstall, applyResult, resetFailed, summarize, fitNote } from './bulkDeploy.js';
import './bulk.css';

export default function BulkDeployWizard(props) {
  const [query, setQuery] = createSignal('');
  const [modelKey, setModelKey] = createSignal(null);
  const [selected, setSelected] = createSignal([]);
  const [step, setStep] = createSignal('model');
  const [rows, setRows] = createSignal([]);
  const [running, setRunning] = createSignal(false);
  const [error, setError] = createSignal(null);

  const chosen = createMemo(() => (props.items || []).find((item) => item.key === modelKey()) || null);
  const matches = createMemo(() => {
    const needle = query().trim().toLowerCase();
    return (props.items || [])
      .filter((item) => !needle || `${item.name} ${item.key}`.toLowerCase().includes(needle))
      .slice(0, 60);
  });
  const totals = createMemo(() => summarize(rows()));

  // Reopening starts a new run, not the tail of the last one.
  createEffect(on(() => props.open, (open) => {
    if (!open) return;
    setStep('model');
    setModelKey(null);
    setSelected([]);
    setRows([]);
    setRunning(false);
    setError(null);
    setQuery('');
  }));

  function toggleNode(name) {
    setSelected((current) => (
      current.includes(name) ? current.filter((entry) => entry !== name) : [...current, name]
    ));
  }

  function start() {
    setRows(planInstall(selected()));
    setStep('run');
    void run();
  }

  async function run(onlyPending = true) {
    setRunning(true);
    setError(null);
    let current = rows();
    let row = onlyPending
      ? current.find((entry) => entry.status === 'pending')
      : current[0];
    while (row) {
      current = applyResult(current, row.node, { status: 'running' });
      setRows(current);
      try {
        await models.install(modelKey(), row.node);
        current = applyResult(current, row.node, { status: 'ok' });
      } catch (failure) {
        current = applyResult(current, row.node, { status: 'failed', message: failure.message });
      }
      setRows(current);
      row = current.find((entry) => entry.status === 'pending');
    }
    setRunning(false);
    props.onDone?.();
  }

  function retryFailed() {
    setRows(resetFailed(rows()));
    void run();
  }

  function close() {
    if (running()) return;
    props.onClose();
  }

  return (
    <Show when={props.open}>
      <div class="bulk-backdrop" onClick={close}>
        <div class="bulk-dialog" role="dialog" aria-modal="true" aria-label="Deploy a model to several nodes" onClick={(event) => event.stopPropagation()}>
          <header class="bulk-head">
            <div>
              <h2>Deploy to several nodes</h2>
              <p class="muted small">Installs run one node after another, so a failure names its node.</p>
            </div>
            <button class="secondary" onClick={close} disabled={running()}>Close</button>
          </header>

          <Show when={step() === 'model'}>
            <input
              class="bulk-search"
              type="search"
              placeholder="Find a model…"
              value={query()}
              onInput={(event) => setQuery(event.currentTarget.value)}
              aria-label="Find a model"
            />
            <ul class="bulk-list" role="listbox">
              <For each={matches()}>
                {(item) => (
                  <li
                    role="option"
                    aria-selected={modelKey() === item.key}
                    class="bulk-row"
                    classList={{ active: modelKey() === item.key }}
                    onClick={() => setModelKey(item.key)}
                  >
                    <span>
                      <strong>{item.name}</strong>
                      <span class="muted small mono block">{item.key}</span>
                    </span>
                    <span class="bulk-tag">{item.fit?.fit || 'unknown'}</span>
                  </li>
                )}
              </For>
            </ul>
            <footer class="bulk-foot">
              <span class="muted small">{matches().length} model(s)</span>
              <button class="primary" disabled={!modelKey()} onClick={() => setStep('nodes')}>Next</button>
            </footer>
          </Show>

          <Show when={step() === 'nodes'}>
            <p class="muted small">
              {chosen()?.name} will be installed on each selected node. The catalogue was
              classified against <strong>{props.classifiedFor || 'the local node'}</strong>.
            </p>
            <ul class="bulk-list">
              <For each={props.nodes || []}>
                {(node) => (
                  <li class="bulk-row">
                    <label class="bulk-check">
                      <input
                        type="checkbox"
                        checked={selected().includes(node.name)}
                        onChange={() => toggleNode(node.name)}
                      />
                      <span>{node.display_name || node.name}</span>
                    </label>
                    <span class="bulk-tag">{fitNote(chosen(), node.name, props.classifiedFor)}</span>
                  </li>
                )}
              </For>
            </ul>
            <footer class="bulk-foot">
              <button class="secondary" onClick={() => setStep('model')}>Back</button>
              <span class="muted small">{selected().length} node(s) selected</span>
              <button class="primary" disabled={selected().length === 0} onClick={start}>Install</button>
            </footer>
          </Show>

          <Show when={step() === 'run'}>
            <Show when={error()}><p class="error">{error()}</p></Show>
            <ul class="bulk-list">
              <For each={rows()}>
                {(row) => (
                  <li class="bulk-row" data-status={row.status}>
                    <span>
                      <strong>{row.node}</strong>
                      <Show when={row.message}><span class="muted small block">{row.message}</span></Show>
                    </span>
                    <span class="bulk-tag">{row.status}</span>
                  </li>
                )}
              </For>
            </ul>
            <footer class="bulk-foot">
              <span class="muted small">
                {totals().ok} ready · {totals().failed} failed · {totals().pending} to do
              </span>
              <Show when={!running() && totals().failed > 0}>
                <button class="secondary" onClick={retryFailed}>Retry failed</button>
              </Show>
              <button class="primary" disabled={running()} onClick={close}>
                {running() ? 'Installing…' : 'Done'}
              </button>
            </footer>
          </Show>
        </div>
      </div>
    </Show>
  );
}
