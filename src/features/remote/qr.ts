// A QR code encoder for the pairing text (docs/design-phone.md, section 8.1;
// phone issue 2.2). The page draws the matrix as SVG elements, so the strict
// content security policy needs no inline style, no `<style>` element and no
// data URL (`QrCode.tsx`).
//
// The app has no QR package, and the design names none. `vibe-code` made the
// matrix in Rust (`qrcode` 0.14); here the view gives only the text, so this
// small encoder makes the matrix in the window. It follows ISO/IEC 18004:
// byte mode only, the error correction level M, versions 1 to 40, and the
// mask with the lowest penalty. `qr.test.ts` checks it against matrices of an
// independent encoder.
//
// The text is a secret for 5 minutes. This module keeps nothing: it returns
// the matrix, and the caller drops it with the pairing step.
//
// The structure and several formulas (the count of raw data modules, the
// step of the alignment patterns, the zigzag of the codewords, the split into
// blocks) follow the QR Code generator library of Project Nayuki, which has
// this license:
//
// Copyright (c) Project Nayuki. (MIT License)
// https://www.nayuki.io/page/qr-code-generator-library
//
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the "Software"),
// to deal in the Software without restriction, including without limitation
// the rights to use, copy, modify, merge, publish, distribute, sublicense,
// and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
// - The above copyright notice and this permission notice shall be included
//   in all copies or substantial portions of the Software.
// - The Software is provided "as is", without warranty of any kind, express
//   or implied, including but not limited to the warranties of
//   merchantability, fitness for a particular purpose and noninfringement. In
//   no event shall the authors or copyright holders be liable for any claim,
//   damages or other liability, whether in an action of contract, tort or
//   otherwise, arising from, out of or in connection with the Software or the
//   use or other dealings in the Software.

/** A square of modules, `true` for dark, with no quiet zone. */
export type QrMatrix = {
  size: number;
  version: number;
  mask: number;
  /** `rows[y][x]`. */
  rows: boolean[][];
};

/** The four levels of error correction, as the tables below order them. */
export type QrLevel = "L" | "M" | "Q" | "H";

const LEVEL_INDEX: Record<QrLevel, number> = { L: 0, M: 1, Q: 2, H: 3 };

/** The two bits of each level in the format information. */
const LEVEL_FORMAT_BITS: Record<QrLevel, number> = { L: 1, M: 0, Q: 3, H: 2 };

// ISO/IEC 18004, table 9: for each level and version (index 0 is not used),
// the error correction codewords of each block and the count of blocks.
const ECC_CODEWORDS_PER_BLOCK: readonly (readonly number[])[] = [
  [
    -1, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28, 30,
    30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
  ],
  [
    -1, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
  ],
  [
    -1, 13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30, 28, 30, 30,
    30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
  ],
  [
    -1, 17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28, 30, 24, 30,
    30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
  ],
];

const ERROR_CORRECTION_BLOCKS: readonly (readonly number[])[] = [
  [
    -1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13, 14,
    15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25,
  ],
  [
    -1, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23,
    25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
  ],
  [
    -1, 1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20, 23, 23, 25, 27, 29, 34,
    34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68,
  ],
  [
    -1, 1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25, 25, 34, 30, 32, 35,
    37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81,
  ],
];

export const MIN_VERSION = 1;
export const MAX_VERSION = 40;

/** The text does not fit in a QR code of version 40. */
export class QrTooLong extends Error {
  constructor() {
    super("The text is too long for a QR code.");
    this.name = "QrTooLong";
  }
}

/** The bytes of a text in UTF-8. */
function utf8(text: string): Uint8Array {
  return new TextEncoder().encode(text);
}

/** The count of modules for data and error correction in a version (no function pattern). */
export function rawDataModules(version: number): number {
  let result = (16 * version + 128) * version + 64;
  if (version >= 2) {
    const align = Math.floor(version / 7) + 2;
    result -= (25 * align - 10) * align - 55;
    if (version >= 7) {
      result -= 36;
    }
  }
  return result;
}

function table(rows: readonly (readonly number[])[], level: QrLevel, version: number): number {
  return rows[LEVEL_INDEX[level]]?.[version] ?? -1;
}

/** The count of error correction blocks of a version and level (table 9). */
export function blockCount(version: number, level: QrLevel): number {
  return table(ERROR_CORRECTION_BLOCKS, level, version);
}

/** The count of data codewords of a version and level. */
export function dataCodewords(version: number, level: QrLevel): number {
  return (
    Math.floor(rawDataModules(version) / 8) -
    table(ECC_CODEWORDS_PER_BLOCK, level, version) * table(ERROR_CORRECTION_BLOCKS, level, version)
  );
}

/** The bits of the length field of byte mode. */
function lengthBits(version: number): number {
  return version <= 9 ? 8 : 16;
}

// ---------------------------------------------------------------------------
// Reed-Solomon over GF(256) with the polynomial x^8 + x^4 + x^3 + x^2 + 1.

function multiply(x: number, y: number): number {
  let z = 0;
  for (let i = 7; i >= 0; i--) {
    z = (z << 1) ^ ((z >>> 7) * 0x11d);
    z ^= ((y >>> i) & 1) * x;
  }
  return z;
}

/** The generator of degree `degree`, highest power first, with no leading 1. */
function generator(degree: number): number[] {
  const result = new Array<number>(degree).fill(0);
  result[degree - 1] = 1;
  let root = 1;
  for (let i = 0; i < degree; i++) {
    for (let j = 0; j < degree; j++) {
      result[j] = multiply(result[j] ?? 0, root);
      if (j + 1 < degree) {
        result[j] = (result[j] ?? 0) ^ (result[j + 1] ?? 0);
      }
    }
    root = multiply(root, 0x02);
  }
  return result;
}

/** The error correction codewords of `data` with the generator `divisor`. */
export function reedSolomon(data: readonly number[], degree: number): number[] {
  const divisor = generator(degree);
  const result = new Array<number>(degree).fill(0);
  for (const byte of data) {
    const factor = byte ^ (result.shift() ?? 0);
    result.push(0);
    for (let i = 0; i < degree; i++) {
      result[i] = (result[i] ?? 0) ^ multiply(divisor[i] ?? 0, factor);
    }
  }
  return result;
}

// ---------------------------------------------------------------------------
// The codewords

/** The data codewords of `bytes` in byte mode for `version`, with the pad bytes. */
function dataBytes(bytes: Uint8Array, version: number, level: QrLevel): number[] {
  const capacity = dataCodewords(version, level) * 8;
  const bits: number[] = [];
  const push = (value: number, count: number) => {
    for (let i = count - 1; i >= 0; i--) {
      bits.push((value >>> i) & 1);
    }
  };
  push(0b0100, 4);
  push(bytes.length, lengthBits(version));
  for (const byte of bytes) {
    push(byte, 8);
  }
  push(0, Math.min(4, capacity - bits.length));
  push(0, (8 - (bits.length % 8)) % 8);
  const result: number[] = [];
  for (let i = 0; i < bits.length; i += 8) {
    let byte = 0;
    for (let j = 0; j < 8; j++) {
      byte = (byte << 1) | (bits[i + j] ?? 0);
    }
    result.push(byte);
  }
  for (let pad = 0xec; result.length < capacity / 8; pad ^= 0xec ^ 0x11) {
    result.push(pad);
  }
  return result;
}

/** The final sequence: the blocks with their error correction, interleaved. */
function interleave(data: readonly number[], version: number, level: QrLevel): number[] {
  const blocks = table(ERROR_CORRECTION_BLOCKS, level, version);
  const ecc = table(ECC_CODEWORDS_PER_BLOCK, level, version);
  const raw = Math.floor(rawDataModules(version) / 8);
  const shortBlocks = blocks - (raw % blocks);
  const shortLength = Math.floor(raw / blocks);
  const all: number[][] = [];
  let k = 0;
  for (let i = 0; i < blocks; i++) {
    const length = shortLength - ecc + (i < shortBlocks ? 0 : 1);
    const part = data.slice(k, k + length);
    k += length;
    const check = reedSolomon(part, ecc);
    if (i < shortBlocks) {
      // A short block has a gap where the long blocks have one more byte.
      part.push(-1);
    }
    all.push([...part, ...check]);
  }
  const result: number[] = [];
  for (let i = 0; i < shortLength + 1; i++) {
    for (const block of all) {
      const value = block[i];
      if (value !== undefined && value >= 0) {
        result.push(value);
      }
    }
  }
  return result;
}

// ---------------------------------------------------------------------------
// The matrix

type Grid = { size: number; dark: boolean[][]; reserved: boolean[][] };

function newGrid(size: number): Grid {
  return {
    size,
    dark: Array.from({ length: size }, () => new Array<boolean>(size).fill(false)),
    reserved: Array.from({ length: size }, () => new Array<boolean>(size).fill(false)),
  };
}

function setFunction(grid: Grid, x: number, y: number, dark: boolean): void {
  const row = grid.dark[y];
  const reserved = grid.reserved[y];
  if (row === undefined || reserved === undefined || x < 0 || x >= grid.size) {
    return;
  }
  row[x] = dark;
  reserved[x] = true;
}

/** The centres of the alignment patterns on each axis. */
export function alignmentPositions(version: number): number[] {
  if (version === 1) {
    return [];
  }
  const count = Math.floor(version / 7) + 2;
  const step = Math.floor((version * 8 + count * 3 + 5) / (count * 4 - 4)) * 2;
  const size = version * 4 + 17;
  const result = [6];
  for (let pos = size - 7; result.length < count; pos -= step) {
    result.splice(1, 0, pos);
  }
  return result;
}

/** The 15 bits of the format information of a level and a mask. */
export function formatBits(level: QrLevel, mask: number): number {
  const data = (LEVEL_FORMAT_BITS[level] << 3) | mask;
  let rem = data;
  for (let i = 0; i < 10; i++) {
    rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
  }
  return ((data << 10) | rem) ^ 0x5412;
}

/** The 18 bits of the version information (version 7 and later). */
export function versionBits(version: number): number {
  let rem = version;
  for (let i = 0; i < 12; i++) {
    rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
  }
  return (version << 12) | rem;
}

function bit(value: number, index: number): boolean {
  return ((value >>> index) & 1) !== 0;
}

function drawFormat(grid: Grid, level: QrLevel, mask: number): void {
  const bits = formatBits(level, mask);
  const size = grid.size;
  for (let i = 0; i <= 5; i++) {
    setFunction(grid, 8, i, bit(bits, i));
  }
  setFunction(grid, 8, 7, bit(bits, 6));
  setFunction(grid, 8, 8, bit(bits, 7));
  setFunction(grid, 7, 8, bit(bits, 8));
  for (let i = 9; i < 15; i++) {
    setFunction(grid, 14 - i, 8, bit(bits, i));
  }
  for (let i = 0; i < 8; i++) {
    setFunction(grid, size - 1 - i, 8, bit(bits, i));
  }
  for (let i = 8; i < 15; i++) {
    setFunction(grid, 8, size - 15 + i, bit(bits, i));
  }
  // The dark module.
  setFunction(grid, 8, size - 8, true);
}

function drawFunctionPatterns(grid: Grid, version: number, level: QrLevel): void {
  const size = grid.size;
  for (let i = 0; i < size; i++) {
    setFunction(grid, 6, i, i % 2 === 0);
    setFunction(grid, i, 6, i % 2 === 0);
  }
  for (const [cx, cy] of [
    [3, 3],
    [size - 4, 3],
    [3, size - 4],
  ] as const) {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const distance = Math.max(Math.abs(dx), Math.abs(dy));
        setFunction(grid, cx + dx, cy + dy, distance !== 2 && distance !== 4);
      }
    }
  }
  const positions = alignmentPositions(version);
  const last = positions.length - 1;
  positions.forEach((cy, i) => {
    positions.forEach((cx, j) => {
      // No alignment pattern on the three finder patterns.
      if ((i === 0 && j === 0) || (i === 0 && j === last) || (i === last && j === 0)) {
        return;
      }
      for (let dy = -2; dy <= 2; dy++) {
        for (let dx = -2; dx <= 2; dx++) {
          setFunction(grid, cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
        }
      }
    });
  });
  // Reserve the format areas; the mask writes the real bits.
  drawFormat(grid, level, 0);
  if (version >= 7) {
    const bits = versionBits(version);
    for (let i = 0; i < 18; i++) {
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      setFunction(grid, a, b, bit(bits, i));
      setFunction(grid, b, a, bit(bits, i));
    }
  }
}

function drawCodewords(grid: Grid, codewords: readonly number[]): void {
  const size = grid.size;
  let i = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) {
      right = 5;
    }
    const upward = ((right + 1) & 2) === 0;
    for (let vert = 0; vert < size; vert++) {
      const y = upward ? size - 1 - vert : vert;
      for (let j = 0; j < 2; j++) {
        const x = right - j;
        const row = grid.dark[y];
        if (row === undefined || grid.reserved[y]?.[x] !== false) {
          continue;
        }
        if (i < codewords.length * 8) {
          row[x] = bit(codewords[i >>> 3] ?? 0, 7 - (i & 7));
          i++;
        }
      }
    }
  }
}

/** Mask `mask` inverts the module at (`x`, `y`). */
export function masked(mask: number, x: number, y: number): boolean {
  switch (mask) {
    case 0:
      return (x + y) % 2 === 0;
    case 1:
      return y % 2 === 0;
    case 2:
      return x % 3 === 0;
    case 3:
      return (x + y) % 3 === 0;
    case 4:
      return (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0;
    case 5:
      return ((x * y) % 2) + ((x * y) % 3) === 0;
    case 6:
      return (((x * y) % 2) + ((x * y) % 3)) % 2 === 0;
    default:
      return (((x + y) % 2) + ((x * y) % 3)) % 2 === 0;
  }
}

function applyMask(grid: Grid, mask: number): void {
  for (let y = 0; y < grid.size; y++) {
    const row = grid.dark[y];
    for (let x = 0; x < grid.size && row !== undefined; x++) {
      if (grid.reserved[y]?.[x] === false && masked(mask, x, y)) {
        row[x] = !row[x];
      }
    }
  }
}

/** The penalty of a matrix (ISO/IEC 18004, section 7.8.3). Only the choice of the mask uses it. */
export function penalty(rows: readonly (readonly boolean[])[]): number {
  const size = rows.length;
  const at = (x: number, y: number) => rows[y]?.[x] === true;
  let result = 0;
  // Rule 1: five or more modules of one colour in a line.
  for (let a = 0; a < size; a++) {
    for (const horizontal of [true, false]) {
      let run = 0;
      let colour = false;
      for (let b = 0; b < size; b++) {
        const dark = horizontal ? at(b, a) : at(a, b);
        if (b > 0 && dark === colour) {
          run++;
        } else {
          if (run >= 5) result += 3 + (run - 5);
          colour = dark;
          run = 1;
        }
      }
      if (run >= 5) result += 3 + (run - 5);
    }
  }
  // Rule 2: each 2 x 2 block of one colour.
  for (let y = 0; y < size - 1; y++) {
    for (let x = 0; x < size - 1; x++) {
      const dark = at(x, y);
      if (dark === at(x + 1, y) && dark === at(x, y + 1) && dark === at(x + 1, y + 1)) {
        result += 3;
      }
    }
  }
  // Rule 3: 1:1:3:1:1 with four light modules on one side.
  const patterns = [
    [true, false, true, true, true, false, true, false, false, false, false],
    [false, false, false, false, true, false, true, true, true, false, true],
  ];
  for (let a = 0; a < size; a++) {
    for (let b = 0; b + 11 <= size; b++) {
      for (const pattern of patterns) {
        if (pattern.every((dark, k) => at(b + k, a) === dark)) result += 40;
        if (pattern.every((dark, k) => at(a, b + k) === dark)) result += 40;
      }
    }
  }
  // Rule 4: the share of dark modules.
  let dark = 0;
  for (const row of rows) {
    for (const module of row) {
      if (module) dark++;
    }
  }
  const total = size * size;
  result += Math.floor(Math.abs(dark * 100 - total * 50) / total / 5) * 10;
  return result;
}

export type QrOptions = {
  level?: QrLevel;
  /** A fixed mask, for the tests. With none, the mask with the lowest penalty. */
  mask?: number;
};

/**
 * The QR code of `text` in byte mode (UTF-8), in the smallest version that
 * holds it. Throws `QrTooLong` when version 40 does not hold it.
 */
export function encodeQr(text: string, options: QrOptions = {}): QrMatrix {
  const level = options.level ?? "M";
  const bytes = utf8(text);
  let version = MIN_VERSION;
  while (4 + lengthBits(version) + bytes.length * 8 > dataCodewords(version, level) * 8) {
    version++;
    if (version > MAX_VERSION) {
      throw new QrTooLong();
    }
  }
  const codewords = interleave(dataBytes(bytes, version, level), version, level);
  const size = version * 4 + 17;
  const masks = options.mask === undefined ? [0, 1, 2, 3, 4, 5, 6, 7] : [options.mask];
  let best: QrMatrix | null = null;
  let bestPenalty = Number.POSITIVE_INFINITY;
  for (const mask of masks) {
    const grid = newGrid(size);
    drawFunctionPatterns(grid, version, level);
    drawCodewords(grid, codewords);
    applyMask(grid, mask);
    drawFormat(grid, level, mask);
    const score = penalty(grid.dark);
    if (score < bestPenalty) {
      bestPenalty = score;
      best = { size, version, mask, rows: grid.dark };
    }
  }
  if (best === null) {
    throw new QrTooLong();
  }
  return best;
}
