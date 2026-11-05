// A guard so faint text stays readable.
//
// Rule: --fg-faint must reach the WCAG AA contrast ratio for normal text, 4.5:1,
// against every surface it can sit on. The four surfaces are --bg, --bg-raised,
// --bg-inset and --bg-hover. The last one matters: a hovered table row or tree row
// paints its background with --bg-hover, and faint text in a cell is still text.
// The values are read from tokens.css instead of being repeated here, so a token
// change is measured by this test and cannot quietly lose contrast.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const TOKENS = fileURLToPath(new URL('./tokens.css', import.meta.url));
const MIN_RATIO = 4.5;
const SURFACES = ['--bg', '--bg-raised', '--bg-inset', '--bg-hover'];

/** The six-digit hex value of every colour token declared in tokens.css, by name. */
function tokens() {
  const text = readFileSync(TOKENS, 'utf8');
  const found = new Map();
  for (const match of text.matchAll(/^\s*(--[\w-]+)\s*:\s*(#[0-9a-fA-F]{6})\s*;/gm)) {
    found.set(match[1], match[2].toLowerCase());
  }
  return found;
}

/** One sRGB channel (0-255) as WCAG defines it: 0-1, gamma-decoded. */
function channel(value) {
  const c = value / 255;
  return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

/** Relative luminance of a #rrggbb colour, per WCAG 2.x. */
function luminance(hex) {
  const n = Number.parseInt(hex.slice(1), 16);
  return (
    0.2126 * channel((n >> 16) & 0xff) +
    0.7152 * channel((n >> 8) & 0xff) +
    0.0722 * channel(n & 0xff)
  );
}

/** WCAG contrast ratio of two #rrggbb colours: 1 for equal, 21 for black on white. */
function contrast(a, b) {
  const [lighter, darker] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (lighter + 0.05) / (darker + 0.05);
}

test('the contrast formula itself is right', () => {
  assert.equal(contrast('#000000', '#ffffff').toFixed(2), '21.00');
  assert.equal(contrast('#ffffff', '#ffffff').toFixed(2), '1.00');
});

test('faint text reaches 4.5:1 on all four surfaces', () => {
  const values = tokens();
  assert.ok(values.has('--fg-faint'), 'tokens.css declares --fg-faint');
  const faint = values.get('--fg-faint');

  for (const name of SURFACES) {
    assert.ok(values.has(name), `tokens.css declares ${name}`);
    const surface = values.get(name);
    const ratio = contrast(faint, surface);
    assert.ok(
      ratio >= MIN_RATIO,
      `${faint} on ${name} ${surface} is ${ratio.toFixed(2)}:1, below the ${MIN_RATIO}:1 minimum`,
    );
  }
});
