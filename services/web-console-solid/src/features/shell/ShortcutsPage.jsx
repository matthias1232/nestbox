// The keyboard shortcuts the console actually implements.
//
// A help page that lists a key nobody wired is worse than no help page, so every
// row here names a handler that exists in this tree.

import PageHeader from './PageHeader.jsx';

const SHORTCUTS = [
  { keys: ['Ctrl', 'K'], what: 'Open the command palette to jump to a screen or a guide' },
  { keys: ['↑', '↓'], what: 'Move through the palette results' },
  { keys: ['Enter'], what: 'Open the selected result' },
  { keys: ['Esc'], what: 'Close the palette, a drawer, or a dialog' },
  { keys: ['?'], what: 'Open the guide for the screen you are on' },
];

export default function ShortcutsPage() {
  return (
    <div class="page">
      <PageHeader
        title="Keyboard shortcuts"
        subtitle="The keys that work from anywhere in the console."
      />
      <table class="table">
        <thead>
          <tr><th>Keys</th><th>What it does</th></tr>
        </thead>
        <tbody>
          {SHORTCUTS.map((row) => (
            <tr>
              <td>
                {row.keys.map((key, index) => (
                  <>
                    {index > 0 ? ' ' : ''}
                    <kbd>{key}</kbd>
                  </>
                ))}
              </td>
              <td>{row.what}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
