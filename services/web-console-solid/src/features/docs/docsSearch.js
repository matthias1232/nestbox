// Search over the shipped documentation, without a network call.
//
// The index is tiny and in memory, so the search is a filter and not a server
// query. Keeping it here means a test can prove that a recipe is findable by a
// word from its body, which is the only promise the search makes.

import { DOCS } from './content.js';

/** Every searchable string of a document, flattened. */
export function docText(doc) {
  const blocks = (doc.body || []).map((block) => {
    if (block.type === 'list') return (block.items || []).join(' ');
    return block.text || block.code || '';
  });
  return [doc.title, doc.summary, ...blocks].join(' ').toLowerCase();
}

/** The first sentence of a document that contains `needle`, or its summary. */
export function excerptFor(doc, needle) {
  const term = needle.trim().toLowerCase();
  if (!term) return doc.summary;
  const blocks = doc.body || [];
  for (const block of blocks) {
    const text = block.type === 'list' ? (block.items || []).join(' ') : block.text || '';
    const at = text.toLowerCase().indexOf(term);
    if (at >= 0) {
      const start = Math.max(0, at - 60);
      const end = Math.min(text.length, at + term.length + 80);
      return `${start > 0 ? '…' : ''}${text.slice(start, end)}${end < text.length ? '…' : ''}`;
    }
  }
  return doc.summary;
}

/**
 * Documents matching `query`, best first.
 *
 * A title hit ranks above a body hit, and an empty query returns every document
 * in the authored order. Each result carries the excerpt to show under the
 * title.
 */
export function searchDocs(query, docs = DOCS) {
  const needle = (query || '').trim().toLowerCase();
  if (!needle) return docs.map((doc) => ({ doc, excerpt: doc.summary, rank: 0 }));

  const results = [];
  for (const doc of docs) {
    const title = doc.title.toLowerCase();
    const summary = doc.summary.toLowerCase();
    const body = docText(doc);
    if (!body.includes(needle)) continue;
    const rank = title.includes(needle) ? 3 : summary.includes(needle) ? 2 : 1;
    results.push({ doc, excerpt: excerptFor(doc, needle), rank });
  }
  return results.sort((a, b) => b.rank - a.rank);
}

/** One document by slug, or `null` when the slug is unknown. */
export function findDoc(slug, docs = DOCS) {
  return docs.find((doc) => doc.slug === slug) || null;
}

/** Documents grouped by category, in the authored category order. */
export function docsByCategory(docs = DOCS, categories = null) {
  const order = categories || [...new Set(docs.map((doc) => doc.category))];
  return order
    .map((category) => ({ category, docs: docs.filter((doc) => doc.category === category) }))
    .filter((group) => group.docs.length > 0);
}
