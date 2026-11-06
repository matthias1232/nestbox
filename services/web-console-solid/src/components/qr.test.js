// The QR encoder, checked against the matrix the reference `qrcode` implementation
// produced for the same input and mask (byte mode, level L, version 1, mask 0).
//
// The full 21x21 matrix is pinned. The rest checks the invariants that make a symbol
// scannable: the three finder patterns, the timing row, the quiet zone of the SVG, and
// the refusal of data that does not fit a version this encoder knows.

import test from 'node:test';
import assert from 'node:assert/strict';
import { qrMatrix, qrSvg } from './qr.js';

const HELLO_MASK_0 = [
  '111111100101101111111',
  '100000100111001000001',
  '101110101101101011101',
  '101110100101001011101',
  '101110100010101011101',
  '100000100000101000001',
  '111111101010101111111',
  '000000001101100000000',
  '111011111111011000100',
  '011111011100001000011',
  '011111101000100011111',
  '001100000000001000010',
  '000010110110101010000',
  '000000001101010100111',
  '111111101111011100111',
  '100000101111110110000',
  '101110101111011100011',
  '101110100010001100110',
  '101110101110100010101',
  '100000101100001010010',
  '111111101010101100011',
];

function rows(code) {
  return code.modules.map((row) => row.map((dark) => (dark ? '1' : '0')).join(''));
}

test('the byte mode symbol matches the reference matrix for mask 0', () => {
  const code = qrMatrix('hello', 0);
  assert.equal(code.version, 1);
  assert.equal(code.size, 21);
  assert.deepEqual(rows(code), HELLO_MASK_0);
});

test('every mask differs, and each is a valid 21 by 21 symbol', () => {
  const seen = new Set();
  for (let mask = 0; mask < 8; mask += 1) {
    const code = qrMatrix('hello', mask);
    assert.equal(code.size, 21);
    assert.equal(code.mask, mask);
    seen.add(rows(code).join('\n'));
  }
  assert.equal(seen.size, 8);
});

test('the finder patterns and the timing row are where a scanner looks for them', () => {
  const { modules, size } = qrMatrix('nestbox');
  const dark = (x, y) => modules[y][x];
  for (const [x, y] of [[0, 0], [size - 7, 0], [0, size - 7]]) {
    assert.ok(dark(x + 1, y) && dark(x + 5, y), 'top edge');
    assert.ok(!dark(x + 1, y + 1), 'light inner ring');
    assert.ok(dark(x + 3, y + 3), 'dark centre');
  }
  for (let x = 8; x < size - 8; x += 1) {
    assert.equal(dark(x, 6), x % 2 === 0, `timing at ${x}`);
    assert.equal(dark(6, x), x % 2 === 0, `timing column at ${x}`);
  }
});

test('a version grows with the message and still fits a WireGuard profile', () => {
  const config = `[Interface]\nPrivateKey = ${'A'.repeat(44)}\nAddress = 10.77.7.9/32\n\n[Peer]\nPublicKey = ${'B'.repeat(44)}\nAllowedIPs = 10.77.7.2/32, 10.77.7.3/32\nEndpoint = gw.example.com:51821\nPersistentKeepalive = 25\n`;
  const small = qrMatrix('nestbox');
  const large = qrMatrix(config);
  assert.ok(large.version > small.version);
  assert.ok(large.version <= 20);
  assert.equal(large.size, large.version * 4 + 17);
});

test('the SVG is one element with a quiet zone and current colours', () => {
  const svg = qrSvg('hello', { scale: 3, margin: 2 });
  assert.match(svg, /^<svg /);
  assert.match(svg, /viewBox="0 0 25 25"/);
  assert.match(svg, /width="75"/);
  assert.match(svg, /fill="white"/);
  assert.match(svg, /fill="black"/);
  assert.match(svg, /role="img"/);
});

test('a message beyond version 20 is refused rather than truncated', () => {
  assert.throws(() => qrMatrix('x'.repeat(3000)), /too long/);
});
