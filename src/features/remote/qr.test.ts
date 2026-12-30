// The QR encoder of the pairing text (phone issue 2.2) against known values:
// the Reed-Solomon example of the standard's tutorials, the format and version
// bits of ISO/IEC 18004 (annexes C and D), and matrices of an independent
// encoder (`qr.vectors.ts`).

import { describe, expect, test } from "vitest";
import {
  alignmentPositions,
  blockCount,
  dataCodewords,
  encodeQr,
  formatBits,
  MAX_VERSION,
  masked,
  QrTooLong,
  reedSolomon,
  versionBits,
} from "./qr";
import { FULL_VECTORS, HASHED_VECTORS, LEVEL_M_VECTORS } from "./qr.vectors";

function rowsText(rows: readonly (readonly boolean[])[]): string[] {
  return rows.map((row) => row.map((dark) => (dark ? "1" : "0")).join(""));
}

function fnv(text: string): number {
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(text)) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash;
}

describe("the parts of the encoder", () => {
  test("Reed-Solomon: the codewords of 'HELLO WORLD' in version 1-M", () => {
    const data = [32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17];
    expect(reedSolomon(data, 10)).toEqual([196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
  });

  test("the format bits of each level with mask 0 (annex C)", () => {
    expect(formatBits("L", 0).toString(2).padStart(15, "0")).toBe("111011111000100");
    expect(formatBits("M", 0).toString(2).padStart(15, "0")).toBe("101010000010010");
    expect(formatBits("Q", 0).toString(2).padStart(15, "0")).toBe("011010101011111");
    expect(formatBits("H", 0).toString(2).padStart(15, "0")).toBe("001011010001001");
  });

  test("the version bits of version 7 and 40 (annex D)", () => {
    expect(versionBits(7).toString(2).padStart(18, "0")).toBe("000111110010010100");
    expect(versionBits(40).toString(2).padStart(18, "0")).toBe("101000110001101001");
  });

  test("the alignment patterns of some versions (annex E)", () => {
    expect(alignmentPositions(1)).toEqual([]);
    expect(alignmentPositions(2)).toEqual([6, 18]);
    expect(alignmentPositions(7)).toEqual([6, 22, 38]);
    expect(alignmentPositions(32)).toEqual([6, 34, 60, 86, 112, 138]);
    expect(alignmentPositions(40)).toEqual([6, 30, 58, 86, 114, 142, 170]);
  });

  test("the data capacity of some versions (table 7)", () => {
    expect(dataCodewords(1, "M")).toBe(16);
    expect(dataCodewords(10, "M")).toBe(216);
    expect(dataCodewords(40, "L")).toBe(2956);
    expect(dataCodewords(40, "H")).toBe(1276);
  });

  test("mask 0 inverts the modules where the row plus the column is even", () => {
    expect(masked(0, 0, 0)).toBe(true);
    expect(masked(0, 1, 0)).toBe(false);
  });
});

describe("whole matrices", () => {
  test.each(FULL_VECTORS)("$text.length characters, level $level, mask $mask", (vector) => {
    const matrix = encodeQr(vector.text, { level: vector.level, mask: vector.mask });
    expect(matrix.version).toBe(vector.version);
    expect(matrix.size).toBe(vector.version * 4 + 17);
    expect(rowsText(matrix.rows)).toEqual(vector.rows);
  });

  test.each(HASHED_VECTORS)(
    "$length characters, level $level, mask $mask: version $version",
    (vector) => {
      const text = "0123456789abcdef".repeat(200).slice(0, vector.length);
      const matrix = encodeQr(text, { level: vector.level, mask: vector.mask });
      expect(matrix.version).toBe(vector.version);
      expect(fnv(rowsText(matrix.rows).join("\n"))).toBe(vector.fnv);
    },
  );

  test.each(LEVEL_M_VECTORS)(
    "level M, version $version: $blocks blocks, $length characters, mask $mask",
    (vector) => {
      expect(blockCount(vector.version, "M")).toBe(vector.blocks);
      const text = "0123456789abcdef".repeat(200).slice(0, vector.length);
      const matrix = encodeQr(text, { level: "M", mask: vector.mask });
      expect(matrix.version).toBe(vector.version);
      expect(fnv(rowsText(matrix.rows).join("\n"))).toBe(vector.fnv);
      // The text fills the version: one more character needs the next one.
      if (vector.version < MAX_VERSION) {
        expect(encodeQr(`${text}0`, { level: "M", mask: vector.mask }).version).toBe(
          vector.version + 1,
        );
      }
    },
  );

  test("the level M vectors cover each version", () => {
    expect(LEVEL_M_VECTORS.map((vector) => vector.version)).toEqual(
      Array.from({ length: MAX_VERSION }, (_, index) => index + 1),
    );
  });

  test("the versions of the vectors reach version 40", () => {
    expect(Math.max(...HASHED_VECTORS.map((vector) => vector.version))).toBe(MAX_VERSION);
  });

  test("with no mask, the encoder takes one of the eight masks and gives a square", () => {
    const matrix = encodeQr(FULL_VECTORS[1].text);
    expect(matrix.mask).toBeGreaterThanOrEqual(0);
    expect(matrix.mask).toBeLessThan(8);
    expect(matrix.rows).toHaveLength(matrix.size);
    for (const row of matrix.rows) {
      expect(row).toHaveLength(matrix.size);
    }
    // The finder pattern at the top left: seven dark modules, then a light one.
    expect(rowsText(matrix.rows)[0]?.slice(0, 8)).toBe("11111110");
  });

  test("a text that version 40 cannot hold is refused", () => {
    expect(() => encodeQr("x".repeat(2400), { level: "M" })).toThrow(QrTooLong);
  });
});
