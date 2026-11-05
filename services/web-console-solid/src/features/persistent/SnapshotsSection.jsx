// Snapshots of one persistent root: what the node has in the restic repository, and a
// restore into a new folder.
//
// A snapshot is a copy, not the folder itself. Restoring therefore never overwrites the
// source: the caller names a new slug and gets a second root on the same node. The
// snapshot id is shown as it came because it is the actionable part when a restore fails.

import { For, Show, createSignal, onMount } from 'solid-js';
import * as api from '../../api/persistent.js';

function ago(value) {
  if (!value) return '—';
  const then = new Date(value).getTime();
  if (Number.isNaN(then)) return value;
  const seconds = Math.max(1, Math.round((Date.now() - then) / 1000));
  if (seconds < 60) return `${seconds} s ago`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.round(seconds / 3600)} h ago`;
  return `${Math.round(seconds / 86400)} d ago`;
}

export default function SnapshotsSection(props) {
  const [items, setItems] = createSignal([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal(null);
  const [notice, setNotice] = createSignal(null);
  const [slug, setSlug] = createSignal('');
  const [chosen, setChosen] = createSignal(null);
  const [busy, setBusy] = createSignal(false);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      setItems((await api.snapshots(props.root.id)).items || []);
    } catch (failure) {
      setError(failure.message);
    } finally {
      setLoading(false);
    }
  }
  onMount(load);

  async function restore(event) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const made = await api.restoreSnapshot(props.root.id, {
        snapshot: chosen(),
        slug: slug().trim(),
      });
      setNotice(`Restored into the new folder "${made.slug}" at ${made.host_path}.`);
      setSlug('');
      setChosen(null);
      props.onRestored?.(made);
    } catch (failure) {
      setError(failure.message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section class="rp-snapshots">
      <h3>Snapshots</h3>
      <p class="muted small">
        A scheduled snapshot is taken every few minutes while a sandbox works on this folder.
        Restoring one creates a new folder; this folder is not touched.
      </p>
      <Show when={error()}><p class="error">{error()}</p></Show>
      <Show when={notice()}><p class="notice">{notice()}</p></Show>
      <Show when={!loading()} fallback={<p class="muted">Loading snapshots…</p>}>
        <Show
          when={items().length > 0}
          fallback={<p class="muted small">No snapshot of this folder yet.</p>}
        >
          <div class="table-scroll">
            <table class="dense">
              <thead>
                <tr><th>Snapshot</th><th>Kind</th><th>Added</th><th>Taken</th><th class="narrow" /></tr>
              </thead>
              <tbody>
                <For each={items()}>
                  {(snapshot) => (
                    <tr>
                      <td class="mono small">{snapshot.snapshot}</td>
                      <td>{snapshot.kind}</td>
                      <td class="mono small">{snapshot.bytes_added} B</td>
                      <td class="mono small" title={snapshot.taken_at}>{ago(snapshot.taken_at)}</td>
                      <td class="narrow actions">
                        <button
                          type="button"
                          class="tiny secondary"
                          disabled={busy()}
                          onClick={() => { setChosen(snapshot.snapshot); setNotice(null); }}
                        >
                          Restore
                        </button>
                      </td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        </Show>
      </Show>
      <Show when={chosen()}>
        <form class="rp-restore" onSubmit={restore}>
          <p class="small">
            Restore <span class="mono">{chosen()}</span> into a new folder:
          </p>
          <label class="field">
            <span class="muted small">New slug</span>
            <input
              class="mono"
              value={slug()}
              placeholder="project-restored"
              onInput={(event) => setSlug(event.currentTarget.value)}
            />
          </label>
          <div class="actions">
            <button type="submit" class="primary" disabled={busy() || !slug().trim()}>
              {busy() ? 'Restoring…' : 'Restore into a new folder'}
            </button>
            <button type="button" class="secondary" disabled={busy()} onClick={() => setChosen(null)}>
              Cancel
            </button>
          </div>
        </form>
      </Show>
    </section>
  );
}
