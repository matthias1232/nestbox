// The documentation, inside the console.
//
// Two modes share one component: the index (categories and search) and one
// document. The content is data from `content.js`; this file only decides how a
// block looks, so a new guide is a data change and needs no component work.

import { For, Show, Switch, Match, createMemo, createSignal } from 'solid-js';
import PageHeader from '../shell/PageHeader.jsx';
import { docsPath, navigate } from '../../routing.js';
import { CATEGORIES } from './content.js';
import { docsByCategory, findDoc, searchDocs } from './docsSearch.js';
import './docs.css';

export default function DocsPage(props) {
  const [query, setQuery] = createSignal('');
  const [copied, setCopied] = createSignal(null);

  const doc = createMemo(() => (props.slug ? findDoc(props.slug) : null));
  const results = createMemo(() => (query().trim() ? searchDocs(query()) : []));

  async function copy(block, index) {
    try {
      await navigator.clipboard.writeText(block.code);
      setCopied(index);
      window.setTimeout(() => setCopied(null), 1500);
    } catch {
      /* a blocked clipboard is not a failure worth a dialog; the code is selectable */
    }
  }

  function open(slug) {
    navigate(docsPath(slug));
  }

  return (
    <div class="page docs-page">
      <Show
        when={doc()}
        fallback={
          <>
            <PageHeader
              title="Documentation"
              subtitle="How the platform works, and the recipes that take you from zero to a running sandbox."
            />
            <div class="docs-search-row">
              <input
                class="docs-search"
                type="search"
                placeholder="Search the guides…"
                value={query()}
                onInput={(event) => setQuery(event.currentTarget.value)}
                aria-label="Search the documentation"
              />
              <Show when={query()}>
                <span class="muted small">{results().length} result(s)</span>
              </Show>
            </div>

            <Show when={query().trim()} fallback={
              <div class="docs-groups">
                <For each={docsByCategory(undefined, CATEGORIES)}>
                  {(group) => (
                    <section class="docs-group">
                      <h2>{group.category}</h2>
                      <div class="docs-cards">
                        <For each={group.docs}>
                          {(entry) => (
                            <button class="docs-card" onClick={() => open(entry.slug)}>
                              <strong>{entry.title}</strong>
                              <span class="muted small">{entry.summary}</span>
                            </button>
                          )}
                        </For>
                      </div>
                    </section>
                  )}
                </For>
              </div>
            }>
              <div class="docs-results">
                <For each={results()}>
                  {(result) => (
                    <button class="docs-result" onClick={() => open(result.doc.slug)}>
                      <span class="docs-result-head">
                        <strong>{result.doc.title}</strong>
                        <span class="docs-chip">{result.doc.category}</span>
                      </span>
                      <span class="muted small">{result.excerpt}</span>
                    </button>
                  )}
                </For>
                <Show when={results().length === 0}>
                  <p class="muted">Nothing matches “{query()}”. Try “policy”, “sandbox”, or “allow”.</p>
                </Show>
              </div>
            </Show>
          </>
        }
      >
        <>
          <button class="docs-back secondary" onClick={() => navigate(docsPath())}>← All guides</button>
          <PageHeader title={doc().title} subtitle={doc().summary} />
          <article class="docs-article">
            <For each={doc().body}>
              {(block, index) => (
                <Switch>
                  <Match when={block.type === 'h'}>
                    <h2>{block.text}</h2>
                  </Match>
                  <Match when={block.type === 'p'}>
                    <p>{block.text}</p>
                  </Match>
                  <Match when={block.type === 'list'}>
                    <ul>
                      <For each={block.items}>{(item) => <li>{item}</li>}</For>
                    </ul>
                  </Match>
                  <Match when={block.type === 'callout'}>
                    <aside class="docs-callout" data-tone={block.tone}>{block.text}</aside>
                  </Match>
                  <Match when={block.type === 'code'}>
                    <div class="docs-code">
                      <div class="docs-code-head">
                        <span>{block.title || block.language}</span>
                        <button class="secondary small" onClick={() => copy(block, index())}>
                          {copied() === index() ? 'Copied' : 'Copy'}
                        </button>
                      </div>
                      <pre><code>{block.code}</code></pre>
                    </div>
                  </Match>
                </Switch>
              )}
            </For>
          </article>
        </>
      </Show>
    </div>
  );
}
