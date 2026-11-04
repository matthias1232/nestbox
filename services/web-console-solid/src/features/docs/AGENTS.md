# docs/ — the documentation inside the console

## Purpose

The guides and recipes an operator needs while working, shipped with the
console. A guide that lives beside the code is the only guide that stays true
to it.

## Files

| File | Responsibility |
|---|---|
| `content.js` | The guides as data: slug, title, category, summary, blocks |
| `docsSearch.js` | Filter over the guides, with the excerpt a result shows |
| `routeDoc.js` | Which guide explains which screen, for the topbar's "?" |
| `DocsPage.jsx` | Index, search, and one guide |
| `docs.css` | The two modes of the page |

## Block kinds

`p` paragraph, `h` sub-heading, `list` bullets, `code` a copyable block,
`callout` a note with `tone: info | warn | ok`.

## Rules

1. A guide describes what the console does today. A recipe that names a screen
   or a button that does not exist is a bug.
2. The title, the summary, and one body block carry the searchable words; a
   recipe must be findable by a word a person would actually type.
3. `docsSearch.test.js` proves every guide has a unique slug, a known category,
   a non-empty body, and a findable recipe.
4. Adding a guide is a data change in `content.js`. No component work, no route
   work: the slug becomes an address (`/docs/<slug>`).
