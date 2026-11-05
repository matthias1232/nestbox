// A guard so a colour cannot appear outside the token file.
//
// Rule: every .css, .js and .jsx file under src/ that is not a test is read line
// by line. A line fails when it carries a hex colour: `#` followed by three to
// eight hex digits and a word boundary, the same shape as
// `grep -rnE "#[0-9a-fA-F]{3,8}\b"`. The only file allowed to hold one is
// `styles/tokens.css`, because that file is where a colour is defined; everybody
// else reads `var(--name)`.
//
// Test files are out of scope, because a test may carry a colour as a fixture —
// including this one, whose pattern is written below.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const SRC = fileURLToPath(new URL('..', import.meta.url));
const TOKENS = 'tokens.css';
const HEX = /#[0-9a-fA-F]{3,8}\b/;

/** Every file the rule covers: .css, .js and .jsx, but no tests and not the token file. */
function sources() {
  return readdirSync(SRC, { recursive: true })
    .map((name) => String(name))
    .filter((name) => /\.(?:css|js|jsx)$/.test(name))
    .filter((name) => !/\.test\.(?:js|jsx)$/.test(name))
    .filter((name) => !name.endsWith(`/${TOKENS}`) && name !== TOKENS);
}

/** The colour on a line, with the file and line number that carry it. */
function hits() {
  const found = [];
  for (const name of sources()) {
    const lines = readFileSync(join(SRC, name), 'utf8').split('\n');
    lines.forEach((line, index) => {
      if (HEX.test(line)) found.push(`${name}:${index + 1}: ${line.trim()}`);
    });
  }
  return found;
}

test('no hex colour outside the token file', () => {
  const found = hits();
  assert.deepEqual(found, [], `use a token from styles/tokens.css instead:\n  ${found.join('\n  ')}`);
});

test('the token file defines the colours the console reads', () => {
  const tokens = readFileSync(join(SRC, 'styles', TOKENS), 'utf8');
  for (const name of ['--chart-1', '--chart-2', '--term-bg', '--scrim', '--shadow-strong']) {
    assert.match(tokens, new RegExp(`${name}:\\s*#[0-9a-fA-F]{3,8}\\b`), `${name} is missing`);
  }
});
