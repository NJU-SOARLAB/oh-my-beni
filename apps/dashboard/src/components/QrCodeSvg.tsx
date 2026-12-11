import { t, fmt } from "../i18n";
import React, { useMemo } from "react";

/**
 * Pure zero-dependency ISO/IEC 18004 QR Code encoder (Byte mode, ECC Level M, Versions 1..8).
 * Handles URLs up to 152 UTF-8 bytes — ideal for LAN dashboard URLs & tokens, with zero external CDN calls.
 */

interface VersionSpec {
  version: number;
  size: number;
  /** Data bytes per block, EC bytes per block, and block count (Group 1, optional Group 2). */
  groups: Array<{ blocks: number; dataCodewords: number }>;
  ecPerBlock: number;
  alignCenters: number[];
}

// ISO/IEC 18004 Table 9 — ECC Level M, Versions 1..8
const VERSION_SPECS: VersionSpec[] = [
  { version: 1, size: 21, groups: [{ blocks: 1, dataCodewords: 16 }], ecPerBlock: 10, alignCenters: [] },
  { version: 2, size: 25, groups: [{ blocks: 1, dataCodewords: 28 }], ecPerBlock: 16, alignCenters: [6, 18] },
  { version: 3, size: 29, groups: [{ blocks: 1, dataCodewords: 44 }], ecPerBlock: 26, alignCenters: [6, 22] },
  { version: 4, size: 33, groups: [{ blocks: 2, dataCodewords: 32 }], ecPerBlock: 18, alignCenters: [6, 26] },
  { version: 5, size: 37, groups: [{ blocks: 2, dataCodewords: 43 }], ecPerBlock: 24, alignCenters: [6, 30] },
  { version: 6, size: 41, groups: [{ blocks: 4, dataCodewords: 27 }], ecPerBlock: 16, alignCenters: [6, 34] },
  { version: 7, size: 45, groups: [{ blocks: 4, dataCodewords: 31 }], ecPerBlock: 18, alignCenters: [6, 22, 38] },
  {
    version: 8,
    size: 49,
    groups: [
      { blocks: 2, dataCodewords: 38 },
      { blocks: 2, dataCodewords: 39 },
    ],
    ecPerBlock: 22,
    alignCenters: [6, 24, 42],
  },
];

// GF(256) tables with primitive polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11d)
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
{
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
  for (let i = 255; i < 512; i++) {
    GF_EXP[i] = GF_EXP[i - 255];
  }
}

function gfMul(a: number, b: number): number {
  if (a === 0 || b === 0) return 0;
  return GF_EXP[GF_LOG[a] + GF_LOG[b]];
}

function rsGeneratorPoly(degree: number): Uint8Array {
  let poly: number[] = [1];
  for (let i = 0; i < degree; i++) {
    const next = new Array<number>(poly.length + 1).fill(0);
    const factor = GF_EXP[i];
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], factor);
    }
    poly = next;
  }
  return Uint8Array.from(poly);
}

function rsComputeEcc(data: Uint8Array, ecLen: number): Uint8Array {
  const gen = rsGeneratorPoly(ecLen);
  const res = new Uint8Array(ecLen);
  for (let i = 0; i < data.length; i++) {
    const factor = data[i] ^ res[0];
    res.copyWithin(0, 1);
    res[ecLen - 1] = 0;
    if (factor !== 0) {
      for (let j = 0; j < ecLen; j++) {
        res[j] ^= gfMul(gen[j + 1], factor);
      }
    }
  }
  return res;
}

function totalDataCodewords(spec: VersionSpec): number {
  return spec.groups.reduce((sum, g) => sum + g.blocks * g.dataCodewords, 0);
}

function encodeBits(bytes: Uint8Array, spec: VersionSpec): Uint8Array {
  const cap = totalDataCodewords(spec);
  const bits: number[] = [];
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >>> i) & 1);
  };

  // Byte mode indicator (0100) + 8-bit character count (Versions 1..9)
  pushBits(0b0100, 4);
  pushBits(bytes.length, 8);
  for (let i = 0; i < bytes.length; i++) pushBits(bytes[i], 8);

  // Terminator (up to 4 zero bits)
  const capBits = cap * 8;
  const term = Math.min(4, capBits - bits.length);
  for (let i = 0; i < term; i++) bits.push(0);

  // Pad to byte boundary
  while (bits.length % 8 !== 0) bits.push(0);

  const out = new Uint8Array(cap);
  const usedBytes = bits.length / 8;
  for (let i = 0; i < usedBytes; i++) {
    let b = 0;
    for (let j = 0; j < 8; j++) b = (b << 1) | bits[i * 8 + j];
    out[i] = b;
  }

  // Pad codewords alternating 0xEC, 0x11
  for (let i = usedBytes; i < cap; i++) {
    out[i] = (i - usedBytes) % 2 === 0 ? 0xec : 0x11;
  }
  return out;
}

function buildFinalCodewords(data: Uint8Array, spec: VersionSpec): Uint8Array {
  const dataBlocks: Uint8Array[] = [];
  const ecBlocks: Uint8Array[] = [];
  let offset = 0;
  for (const g of spec.groups) {
    for (let b = 0; b < g.blocks; b++) {
      const slice = data.subarray(offset, offset + g.dataCodewords);
      offset += g.dataCodewords;
      dataBlocks.push(slice);
      ecBlocks.push(rsComputeEcc(slice, spec.ecPerBlock));
    }
  }

  const maxDataLen = Math.max(...dataBlocks.map((b) => b.length));
  const out: number[] = [];
  for (let i = 0; i < maxDataLen; i++) {
    for (const blk of dataBlocks) {
      if (i < blk.length) out.push(blk[i]);
    }
  }
  for (let i = 0; i < spec.ecPerBlock; i++) {
    for (const ec of ecBlocks) {
      out.push(ec[i]);
    }
  }
  return Uint8Array.from(out);
}

// BCH(15, 5) format info bits for ECC Level M (00) + mask 0..7
function formatBitsForMask(mask: number): number {
  const data = (0b00 << 3) | (mask & 0b111); // Level M = 00
  let rem = data << 10;
  for (let i = 14; i >= 10; i--) {
    if ((rem >>> i) & 1) rem ^= 0x537 << (i - 10);
  }
  return ((data << 10) | rem) ^ 0x5412;
}

// BCH(18, 6) version info bits for versions >= 7
function versionBits(version: number): number {
  let rem = version << 12;
  for (let i = 17; i >= 12; i--) {
    if ((rem >>> i) & 1) rem ^= 0x1f25 << (i - 12);
  }
  return (version << 12) | rem;
}

function maskCondition(mask: number, r: number, c: number): boolean {
  switch (mask) {
    case 0:
      return (r + c) % 2 === 0;
    case 1:
      return r % 2 === 0;
    case 2:
      return c % 3 === 0;
    case 3:
      return (r + c) % 3 === 0;
    case 4:
      return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0;
    case 5:
      return ((r * c) % 2) + ((r * c) % 3) === 0;
    case 6:
      return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0;
    default:
      return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0;
  }
}

function computePenalty(grid: Uint8Array, size: number): number {
  let penalty = 0;
  const at = (r: number, c: number) => grid[r * size + c];

  // N1: adjacent same-color runs >= 5
  for (let r = 0; r < size; r++) {
    let run = 1;
    for (let c = 1; c < size; c++) {
      if (at(r, c) === at(r, c - 1)) {
        run++;
      } else {
        if (run >= 5) penalty += 3 + (run - 5);
        run = 1;
      }
    }
    if (run >= 5) penalty += 3 + (run - 5);
  }
  for (let c = 0; c < size; c++) {
    let run = 1;
    for (let r = 1; r < size; r++) {
      if (at(r, c) === at(r - 1, c)) {
        run++;
      } else {
        if (run >= 5) penalty += 3 + (run - 5);
        run = 1;
      }
    }
    if (run >= 5) penalty += 3 + (run - 5);
  }

  // N2: 2x2 same-color blocks
  for (let r = 0; r < size - 1; r++) {
    for (let c = 0; c < size - 1; c++) {
      const v = at(r, c);
      if (v === at(r, c + 1) && v === at(r + 1, c) && v === at(r + 1, c + 1)) {
        penalty += 3;
      }
    }
  }

  // N3: finder-like 1:1:3:1:1 patterns
  const matchPat = (seq: number[]) =>
    (seq[0] === 1 &&
      seq[1] === 0 &&
      seq[2] === 1 &&
      seq[3] === 1 &&
      seq[4] === 1 &&
      seq[5] === 0 &&
      seq[6] === 1 &&
      seq[7] === 0 &&
      seq[8] === 0 &&
      seq[9] === 0 &&
      seq[10] === 0) ||
    (seq[0] === 0 &&
      seq[1] === 0 &&
      seq[2] === 0 &&
      seq[3] === 0 &&
      seq[4] === 1 &&
      seq[5] === 0 &&
      seq[6] === 1 &&
      seq[7] === 1 &&
      seq[8] === 1 &&
      seq[9] === 0 &&
      seq[10] === 1);

  const buf = new Array<number>(11);
  for (let r = 0; r < size; r++) {
    for (let c = 0; c <= size - 11; c++) {
      for (let k = 0; k < 11; k++) buf[k] = at(r, c + k);
      if (matchPat(buf)) penalty += 40;
    }
  }
  for (let c = 0; c < size; c++) {
    for (let r = 0; r <= size - 11; r++) {
      for (let k = 0; k < 11; k++) buf[k] = at(r + k, c);
      if (matchPat(buf)) penalty += 40;
    }
  }

  // N4: dark ratio balance
  let dark = 0;
  for (let i = 0; i < grid.length; i++) dark += grid[i];
  const pct = (dark * 100) / grid.length;
  const diff = Math.floor(Math.abs(pct - 50) / 5);
  penalty += diff * 10;
  return penalty;
}

function drawFormatInfo(grid: Uint8Array, size: number, mask: number) {
  const bits = formatBitsForMask(mask);
  const bit = (i: number) => (bits >>> i) & 1;

  // Around top-left finder
  const tlRows = [8, 8, 8, 8, 8, 8, 8, 8, 7, 5, 4, 3, 2, 1, 0];
  const tlCols = [0, 1, 2, 3, 4, 5, 7, 8, 8, 8, 8, 8, 8, 8, 8];
  for (let i = 0; i < 15; i++) {
    grid[tlRows[i] * size + tlCols[i]] = bit(14 - i);
  }

  // Split across bottom-left (bits 14..8) and top-right (bits 7..0)
  for (let i = 0; i < 7; i++) {
    grid[(size - 1 - i) * size + 8] = bit(14 - i);
  }
  for (let i = 0; i < 8; i++) {
    grid[8 * size + (size - 8 + i)] = bit(7 - i);
  }
}

export function encodeQrMatrix(text: string): { size: number; modules: Uint8Array } | null {
  const bytes = new TextEncoder().encode(text);
  // Byte mode overhead is 4 + 8 = 12 bits -> 2 bytes; require bytes.length + 2 <= totalDataCodewords
  const spec = VERSION_SPECS.find((s) => bytes.length + 2 <= totalDataCodewords(s));
  if (!spec) return null;

  const size = spec.size;
  const base = new Uint8Array(size * size);
  const func = new Uint8Array(size * size);
  const setFunc = (r: number, c: number, dark: boolean) => {
    if (r < 0 || c < 0 || r >= size || c >= size) return;
    base[r * size + c] = dark ? 1 : 0;
    func[r * size + c] = 1;
  };

  // Finder patterns + separators
  const drawFinder = (tr: number, tc: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const r = tr + dr;
        const c = tc + dc;
        if (r < 0 || c < 0 || r >= size || c >= size) continue;
        const inOuter = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
        const onBorder = dr === 0 || dr === 6 || dc === 0 || dc === 6;
        const inCenter = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
        setFunc(r, c, inOuter && (onBorder || inCenter));
      }
    }
  };
  drawFinder(0, 0);
  drawFinder(0, size - 7);
  drawFinder(size - 7, 0);

  // Timing patterns
  for (let i = 8; i < size - 8; i++) {
    setFunc(6, i, i % 2 === 0);
    setFunc(i, 6, i % 2 === 0);
  }

  // Alignment patterns
  const centers = spec.alignCenters;
  for (const r0 of centers) {
    for (const c0 of centers) {
      if ((r0 === 6 && c0 === 6) || (r0 === 6 && c0 === size - 7) || (r0 === size - 7 && c0 === 6)) {
        continue;
      }
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const dist = Math.max(Math.abs(dr), Math.abs(dc));
          setFunc(r0 + dr, c0 + dc, dist !== 1);
        }
      }
    }
  }

  // Dark module + reserve format info areas
  for (let i = 0; i <= 8; i++) {
    setFunc(8, i, false);
    setFunc(i, 8, false);
  }
  for (let i = size - 8; i < size; i++) {
    setFunc(8, i, false);
    setFunc(i, 8, false);
  }
  setFunc(size - 8, 8, true);

  // Version info (Versions 7+)
  if (spec.version >= 7) {
    const vb = versionBits(spec.version);
    for (let i = 0; i < 18; i++) {
      const dark = ((vb >>> i) & 1) === 1;
      const a = Math.floor(i / 3);
      const b = size - 11 + (i % 3);
      setFunc(a, b, dark);
      setFunc(b, a, dark);
    }
  }

  // Interleaved data + EC codewords
  const data = encodeBits(bytes, spec);
  const codewords = buildFinalCodewords(data, spec);

  // Place data bits in vertical zigzag pairs (right-to-left, skipping column 6)
  let bitIdx = 0;
  const totalBits = codewords.length * 8;
  let upward = true;
  for (let col = size - 1; col >= 1; col -= 2) {
    if (col === 6) col = 5;
    for (let step = 0; step < size; step++) {
      const row = upward ? size - 1 - step : step;
      for (let dx = 0; dx < 2; dx++) {
        const c = col - dx;
        const idx = row * size + c;
        if (func[idx]) continue;
        let dark = 0;
        if (bitIdx < totalBits) {
          dark = (codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1;
          bitIdx++;
        }
        base[idx] = dark;
      }
    }
    upward = !upward;
  }

  // Try all 8 masks and pick the lowest penalty
  let bestGrid: Uint8Array | null = null;
  let bestPenalty = Number.POSITIVE_INFINITY;
  for (let mask = 0; mask < 8; mask++) {
    const cand = base.slice();
    for (let r = 0; r < size; r++) {
      for (let c = 0; c < size; c++) {
        const idx = r * size + c;
        if (!func[idx] && maskCondition(mask, r, c)) {
          cand[idx] ^= 1;
        }
      }
    }
    drawFormatInfo(cand, size, mask);
    const p = computePenalty(cand, size);
    if (p < bestPenalty) {
      bestPenalty = p;
      bestGrid = cand;
    }
  }

  return { size, modules: bestGrid ?? base };
}

interface QrCodeSvgProps {
  value: string;
  size?: number;
  label?: string;
}

export const QrCodeSvg: React.FC<QrCodeSvgProps> = ({ value, size = 148, label }) => {
  const qr = useMemo(() => (value.trim() ? encodeQrMatrix(value.trim()) : null), [value]);

  const pathData = useMemo(() => {
    if (!qr) return "";
    const parts: string[] = [];
    const { size: n, modules } = qr;
    for (let r = 0; r < n; r++) {
      let c = 0;
      while (c < n) {
        if (modules[r * n + c]) {
          const start = c;
          while (c < n && modules[r * n + c]) c++;
          parts.push(`M${start + 4},${r + 4}h${c - start}v1h-${c - start}z`);
        } else {
          c++;
        }
      }
    }
    return parts.join("");
  }, [qr]);

  if (!qr) {
    return (
      <div className="qr-fallback" style={{ width: size, height: size }}>{t("无法生成二维码", "Unable to generate QR code")}</div>
    );
  }

  const total = qr.size + 8; // 4-module quiet zone on each side
  return (
    <svg
      className="qr-svg"
      width={size}
      height={size}
      viewBox={`0 0 ${total} ${total}`}
      shapeRendering="crispEdges"
      role="img"
      aria-label={label ?? fmt("二维码：{0}", "QR code: {0}", value)}
    >
      <rect width={total} height={total} fill="#ffffff" />
      <path d={pathData} fill="#14110f" />
    </svg>
  );
};
