// The keyboard shortcuts the console actually implements.
//
// A help page that lists a key nobody wired is worse than no help page, so the
// list is shared with the sheet and every row names a handler in this tree.

import PageHeader from './PageHeader.jsx';
import { SHORTCUTS } from './shortcuts.js';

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
