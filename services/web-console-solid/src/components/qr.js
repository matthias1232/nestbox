// A QR code for a WireGuard profile, without a dependency.
//
// One job: byte mode, error correction level L, versions 1 to 20. That is enough for a
// `wg-quick` file (well under 1 KiB) and keeps the encoder small enough to read. The
// algorithm follows ISO/IEC 18004: data encoding, Reed-Solomon blocks, interleaving,
// function patterns, zigzag placement and the eight masks with their penalty score.
//
// The matrix is a two-dimensional array of booleans, `matrix[row][column]`, and the SVG is
// the only rendering: `shape-rendering: crispEdges` and `currentColor` so it inherits the
// panel's text colour and stays a single element.

// Error correction level L: number of blocks, total codewords and data codewords per block.
// Versions 1-20 (ISO/IEC 18004 table 9). A version above 20 is refused rather than guessed.
const ECC_L = {
  1: [[1, 26, 19]],
  2: [[1, 44, 34]],
  3: [[1, 70, 55]],
  4: [[1, 100, 80]],
  5: [[1, 134, 108]],
  6: [[2, 86, 68]],
  7: [[2, 98, 78]],
  8: [[2, 121, 97]],
  9: [[2, 146, 116]],
  10: [[2, 86, 68], [2, 87, 69]],
  11: [[4, 101, 81]],
  12: [[2, 116, 92], [2, 117, 93]],
  13: [[4, 133, 107]],
  14: [[3, 145, 115], [1, 146, 116]],
  15: [[5, 109, 87], [1, 110, 88]],
  16: [[5, 122, 98], [1, 123, 99]],
  17: [[1, 135, 107], [5, 136, 108]],
  18: [[5, 150, 120], [1, 151, 121]],
  19: [[3, 141, 113], [4, 142, 114]],
  20: [[3, 135, 107], [5, 136, 108]],
};

// Centre coordinates of the alignment patterns, versions 1-20 (ISO/IEC 18004 annex E).
const ALIGNMENT = {
  1: [],
  2: [6, 18],
  3: [6, 22],
  4: [6, 26],
  5: [6, 30],
  6: [6, 34],
  7: [6, 22, 38],
  8: [6, 24, 42],
  9: [6, 26, 46],
  10: [6, 28, 50],
  11: [6, 30, 54],
  12: [6, 32, 58],
  13: [6, 34, 62],
  14: [6, 26, 46, 66],
  15: [6, 26, 48, 70],
  16: [6, 26, 50, 74],
  17: [6, 30, 54, 78],
  18: [6, 30, 56, 82],
  19: [6, 30, 58, 86],
  20: [6, 34, 62, 90],
};

// GF(256) with the QR polynomial 0x11D.
const EXP = new Array(512);
const LOG = new Array(256);
(() => {
  let value = 1;
  for (let i = 0; i < 255; i += 1) {
    EXP[i] = value;
    LOG[value] = i;
    value <<= 1;
    if (value & 0x100) value ^= 0x11d;
  }
  for (let i = 255; i < 512; i += 1) EXP[i] = EXP[i - 255];
})();

function multiply(a, b) {
  if (a === 0 || b === 0) return 0;
  return EXP[LOG[a] + LOG[b]];
}

// The generator polynomial for `degree` error-correction codewords, without its leading 1.
function generator(degree) {
  let poly = [1];
  for (let i = 0; i < degree; i += 1) {
    const next = new Array(poly.length + 1).fill(0);
    for (let j = 0; j < poly.length; j += 1) {
      next[j] ^= poly[j];
      next[j + 1] ^= multiply(poly[j], EXP[i]);
    }
    poly = next;
  }
  return poly.slice(1);
}

// The error-correction codewords of one block.
function correction(data, degree) {
  const gen = generator(degree);
  const remainder = new Array(degree).fill(0);
  for (const byte of data) {
    const factor = byte ^ remainder[0];
    remainder.shift();
    remainder.push(0);
    for (let i = 0; i < degree; i += 1) remainder[i] ^= multiply(gen[i], factor);
  }
  return remainder;
}

// Data capacity of one version in bits.
function capacityBits(version) {
  return ECC_L[version].reduce((sum, [count, , data]) => sum + count * data, 0) * 8;
}

// The smallest version that holds `bytes` in byte mode at level L.
function pickVersion(length) {
  for (let version = 1; version <= 20; version += 1) {
    const countBits = version < 10 ? 8 : 16;
    if (4 + countBits + length * 8 <= capacityBits(version)) return version;
  }
  return 0;
}

// The data codewords of the message, padded exactly as the standard says.
function encodeData(bytes, version) {
  const bits = [];
  const push = (value, count) => {
    for (let i = count - 1; i >= 0; i -= 1) bits.push((value >> i) & 1);
  };
  push(0b0100, 4); // byte mode
  push(bytes.length, version < 10 ? 8 : 16);
  for (const byte of bytes) push(byte, 8);
  const capacity = capacityBits(version);
  // Terminator, then zero bits to the byte boundary, then the two pad bytes alternately.
  push(0, Math.min(4, capacity - bits.length));
  while (bits.length % 8 !== 0) bits.push(0);
  const words = [];
  for (let i = 0; i < bits.length; i += 8) {
    let byte = 0;
    for (let j = 0; j < 8; j += 1) byte = (byte << 1) | bits[i + j];
    words.push(byte);
  }
  for (let pad = 0xec; words.length * 8 < capacity; pad = pad === 0xec ? 0x11 : 0xec) {
    words.push(pad);
  }
  return words;
}

// Split into blocks, correct each and interleave; the result is the codeword stream that
// the placement step writes into the matrix.
function codewords(bytes, version) {
  const blocks = ECC_L[version];
  const data = encodeData(bytes, version);
  const dataBlocks = [];
  const eccBlocks = [];
  let offset = 0;
  for (const [count, total, blockData] of blocks) {
    for (let i = 0; i < count; i += 1) {
      const slice = data.slice(offset, offset + blockData);
      offset += blockData;
      dataBlocks.push(slice);
      eccBlocks.push(correction(slice, total - blockData));
    }
  }
  const out = [];
  const longest = Math.max(...dataBlocks.map((block) => block.length));
  for (let i = 0; i < longest; i += 1) {
    for (const block of dataBlocks) if (i < block.length) out.push(block[i]);
  }
  const eccLength = Math.max(...eccBlocks.map((block) => block.length));
  for (let i = 0; i < eccLength; i += 1) {
    for (const block of eccBlocks) if (i < block.length) out.push(block[i]);
  }
  return out;
}

// BCH(18,6) for the version information, BCH(15,5) for the format information.
function bch(value, poly, degree) {
  let remainder = value << degree;
  const top = 1 << (degree + 6);
  for (let bit = 17; bit >= degree; bit -= 1) {
    if (remainder & (1 << bit)) remainder ^= poly << (bit - degree);
  }
  return ((value << degree) | remainder) & (top - 1);
}

function formatBits(mask) {
  // Level L is 01 in the format word.
  const data = (0b01 << 3) | mask;
  return bch(data, 0b10100110111, 10) ^ 0b101010000010010;
}

function versionBits(version) {
  return bch(version, 0b1111100100101, 12);
}

// Build the function-pattern layout once: finders, separators, timing, alignment, and the
// reserved format/version areas. `reserved` marks a module the data step must skip.
function emptyMatrix(version) {
  const size = version * 4 + 17;
  const matrix = Array.from({ length: size }, () => new Array(size).fill(false));
  const reserved = Array.from({ length: size }, () => new Array(size).fill(false));
  const set = (x, y, dark) => {
    if (x < 0 || y < 0 || x >= size || y >= size) return;
    matrix[y][x] = dark;
    reserved[y][x] = true;
  };
  const finder = (x, y) => {
    for (let dy = -1; dy <= 7; dy += 1) {
      for (let dx = -1; dx <= 7; dx += 1) {
        const xx = x + dx;
        const yy = y + dy;
        if (xx < 0 || yy < 0 || xx >= size || yy >= size) continue;
        const dark =
          dx >= 0 && dx <= 6 && dy >= 0 && dy <= 6
          && (dx === 0 || dx === 6 || dy === 0 || dy === 6
            || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4));
        set(xx, yy, dark);
      }
    }
  };
  finder(0, 0);
  finder(size - 7, 0);
  finder(0, size - 7);
  // Timing patterns.
  for (let i = 8; i < size - 8; i += 1) {
    set(i, 6, i % 2 === 0);
    set(6, i, i % 2 === 0);
  }
  // Alignment patterns, skipping the three finder corners.
  const positions = ALIGNMENT[version];
  for (const cy of positions) {
    for (const cx of positions) {
      if ((cx === 6 && cy === 6) || (cx === 6 && cy === size - 7) || (cx === size - 7 && cy === 6)) {
        continue;
      }
      for (let dy = -2; dy <= 2; dy += 1) {
        for (let dx = -2; dx <= 2; dx += 1) {
          set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
        }
      }
    }
  }
  // Format information areas (two copies) and the dark module.
  for (let i = 0; i < 9; i += 1) {
    if (i === 6) continue; // the timing patterns own (8,6) and (6,8)
    set(8, i, false);
    set(i, 8, false);
  }
  for (let i = 0; i < 8; i += 1) {
    set(size - 1 - i, 8, false);
    set(8, size - 1 - i, false);
  }
  set(8, size - 8, true);
  // Version information areas for version 7 and above.
  if (version >= 7) {
    for (let i = 0; i < 18; i += 1) {
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      set(a, b, false);
      set(b, a, false);
    }
  }
  return { matrix, reserved, size };
}

const MASKS = [
  (x, y) => (x + y) % 2 === 0,
  (x, y) => y % 2 === 0,
  (x, y) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(y / 2) + Math.floor(x / 3)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];

// Place the codeword bits in the zigzag order, skipping function modules.
function placeData(matrix, reserved, size, words) {
  const bits = [];
  for (const word of words) {
    for (let i = 7; i >= 0; i -= 1) bits.push((word >> i) & 1);
  }
  let index = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let vert = 0; vert < size; vert += 1) {
      for (let j = 0; j < 2; j += 1) {
        const x = right - j;
        const upward = ((right + 1) & 2) === 0;
        const y = upward ? size - 1 - vert : vert;
        if (reserved[y][x]) continue;
        matrix[y][x] = index < bits.length ? bits[index] === 1 : false;
        index += 1;
      }
    }
  }
}

function drawFormat(matrix, size, mask) {
  const bits = formatBits(mask);
  const bit = (index) => ((bits >> index) & 1) === 1;
  for (let i = 0; i <= 5; i += 1) matrix[i][8] = bit(i);
  matrix[7][8] = bit(6);
  matrix[8][8] = bit(7);
  matrix[8][7] = bit(8);
  for (let i = 9; i < 15; i += 1) matrix[8][14 - i] = bit(i);
  for (let i = 0; i < 8; i += 1) matrix[8][size - 1 - i] = bit(i);
  for (let i = 8; i < 15; i += 1) matrix[size - 15 + i][8] = bit(i);
  matrix[size - 8][8] = true;
}

function drawVersion(matrix, size, version) {
  if (version < 7) return;
  const bits = versionBits(version);
  for (let i = 0; i < 18; i += 1) {
    const dark = ((bits >> i) & 1) === 1;
    const a = size - 11 + (i % 3);
    const b = Math.floor(i / 3);
    matrix[b][a] = dark;
    matrix[a][b] = dark;
  }
}

// The four penalty rules of ISO/IEC 18004 section 7.8.3.
function penalty(matrix, size) {
  let score = 0;
  const lines = [];
  for (let y = 0; y < size; y += 1) lines.push(matrix[y]);
  for (let x = 0; x < size; x += 1) lines.push(matrix.map((row) => row[x]));
  for (const line of lines) {
    let run = 1;
    for (let i = 1; i <= size; i += 1) {
      if (i < size && line[i] === line[i - 1]) run += 1;
      else {
        if (run >= 5) score += 3 + (run - 5);
        run = 1;
      }
    }
    // Finder-like patterns: 1:1:3:1:1 with four light modules on either side.
    for (let i = 0; i + 10 < size; i += 1) {
      const window = line.slice(i, i + 11);
      const pattern = (values) => window.every((value, j) => value === values[j]);
      if (pattern([true, false, true, true, true, false, true, false, false, false, false])
        || pattern([false, false, false, false, true, false, true, true, true, false, true])) {
        score += 40;
      }
    }
  }
  for (let y = 0; y < size - 1; y += 1) {
    for (let x = 0; x < size - 1; x += 1) {
      const value = matrix[y][x];
      if (value === matrix[y][x + 1] && value === matrix[y + 1][x] && value === matrix[y + 1][x + 1]) {
        score += 3;
      }
    }
  }
  const dark = matrix.flat().filter(Boolean).length;
  const percent = (dark * 100) / (size * size);
  score += Math.floor(Math.abs(percent - 50) / 5) * 10;
  return score;
}

/**
 * The QR matrix of `text`: `{ version, mask, size, modules }`, where `modules[y][x]` is true
 * for a dark module. `mask` is 0-7; without it the lowest-penalty mask is chosen.
 */
export function qrMatrix(text, mask = null) {
  const bytes = Array.from(new TextEncoder().encode(String(text)));
  const version = pickVersion(bytes.length);
  if (version === 0) throw new Error('The profile is too long for a QR code.');
  const words = codewords(bytes, version);
  const { matrix, reserved, size } = emptyMatrix(version);
  placeData(matrix, reserved, size, words);
  drawVersion(matrix, size, version);
  let chosen = mask;
  if (chosen === null) {
    let best = Infinity;
    for (let candidate = 0; candidate < 8; candidate += 1) {
      const trial = matrix.map((row) => row.slice());
      applyMask(trial, reserved, size, candidate);
      drawFormat(trial, size, candidate);
      const score = penalty(trial, size);
      if (score < best) {
        best = score;
        chosen = candidate;
      }
    }
  }
  const final = matrix.map((row) => row.slice());
  applyMask(final, reserved, size, chosen);
  drawFormat(final, size, chosen);
  return { version, mask: chosen, size, modules: final };
}

function applyMask(matrix, reserved, size, mask) {
  const rule = MASKS[mask];
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      if (!reserved[y][x] && rule(x, y)) matrix[y][x] = !matrix[y][x];
    }
  }
}

/**
 * The matrix as one inline SVG string. Dark modules are one path so a 300-module symbol is
 * still a single element; `currentColor` lets the panel decide the colour.
 */
export function qrSvg(text, options = {}) {
  const { version, mask, size, modules } = qrMatrix(text, options.mask ?? null);
  const scale = options.scale ?? 4;
  const margin = options.margin ?? 2;
  let path = '';
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      if (modules[y][x]) path += `M${x + margin} ${y + margin}h1v1h-1z`;
    }
  }
  const extent = size + margin * 2;
  const label = options.label || 'QR code';
  // Absolute black on white on purpose: a scanner needs that contrast, and a themed lime
  // symbol on a dark panel is not scannable. Named colours, not tokens, because a token could
  // be changed for looks and silently break the code.
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${extent} ${extent}" width="${extent * scale}" height="${extent * scale}" role="img" aria-label="${label}" shape-rendering="crispEdges"><rect width="${extent}" height="${extent}" fill="white"/><path d="${path}" fill="black"/></svg>`;
}
