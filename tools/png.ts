/**
 * Minimal PNG codec for the comparison tools: decode 8-bit non-interlaced
 * images (gray, RGB, palette, gray+alpha, RGBA) and encode RGBA8.
 * Uses node:zlib inflate/deflate; no external tools.
 */
import { inflateSync, deflateSync } from "node:zlib";

export interface PngImage {
  width: number;
  height: number;
  /** RGBA8, row-major, no padding. */
  data: Uint8Array;
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    c = CRC_TABLE[(c ^ bytes[i]!) & 0xff]! ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length);
  const view = new DataView(out.buffer);
  view.setUint32(0, data.length);
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
  out.set(data, 8);
  const crc = crc32(out.subarray(4, 8 + data.length));
  view.setUint32(8 + data.length, crc);
  return out;
}

export function encodePng(img: PngImage): Uint8Array {
  const { width, height, data } = img;
  const signature = Uint8Array.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = new Uint8Array(13);
  const iv = new DataView(ihdr.buffer);
  iv.setUint32(0, width);
  iv.setUint32(4, height);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  const raw = new Uint8Array(height * (1 + width * 4));
  for (let y = 0; y < height; y++) {
    raw[y * (1 + width * 4)] = 0; // filter: none
    raw.set(data.subarray(y * width * 4, (y + 1) * width * 4), y * (1 + width * 4) + 1);
  }
  const idat = deflateSync(raw, { level: 6 });
  const parts = [signature, chunk("IHDR", ihdr), chunk("IDAT", idat), chunk("IEND", new Uint8Array(0))];
  const total = parts.reduce((s, p) => s + p.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) { out.set(p, off); off += p.length; }
  return out;
}

export function decodePng(bytes: Uint8Array): PngImage {
  const sig = [137, 80, 78, 71, 13, 10, 26, 10];
  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== sig[i]) throw new Error("not a PNG file");
  }
  let width = 0, height = 0, bitDepth = 0, colorType = 0, interlace = 0;
  let palette: Uint8Array | null = null;
  const idatParts: Uint8Array[] = [];
  let off = 8;
  while (off < bytes.length) {
    const view = new DataView(bytes.buffer, bytes.byteOffset + off, 8);
    const len = view.getUint32(0);
    const type = String.fromCharCode(bytes[off + 4]!, bytes[off + 5]!, bytes[off + 6]!, bytes[off + 7]!);
    const data = bytes.subarray(off + 8, off + 8 + len);
    if (type === "IHDR") {
      const v = new DataView(data.buffer, data.byteOffset, 13);
      width = v.getUint32(0);
      height = v.getUint32(4);
      bitDepth = data[8]!;
      colorType = data[9]!;
      interlace = data[12]!;
    } else if (type === "PLTE") {
      palette = data;
    } else if (type === "IDAT") {
      idatParts.push(data);
    } else if (type === "IEND") {
      break;
    }
    off += 12 + len;
  }
  if (bitDepth !== 8) throw new Error(`unsupported PNG bit depth ${bitDepth}`);
  if (interlace !== 0) throw new Error("unsupported interlaced PNG");
  const channels = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[colorType as 0 | 2 | 3 | 4 | 6];
  if (channels === undefined) throw new Error(`unsupported PNG color type ${colorType}`);

  const compressed = Buffer.concat(idatParts.map((p) => Buffer.from(p)));
  const raw = inflateSync(compressed);
  const stride = width * channels;
  const unfiltered = new Uint8Array(height * stride);
  const paeth = (a: number, b: number, c: number): number => {
    const p = a + b - c;
    const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
    if (pa <= pb && pa <= pc) return a;
    if (pb <= pc) return b;
    return c;
  };
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)]!;
    const rowStart = y * (stride + 1) + 1;
    const outStart = y * stride;
    const prevStart = (y - 1) * stride;
    for (let x = 0; x < stride; x++) {
      const v = raw[rowStart + x]!;
      const a = x >= channels ? unfiltered[outStart + x - channels]! : 0;
      const b = y > 0 ? unfiltered[prevStart + x]! : 0;
      const c = x >= channels && y > 0 ? unfiltered[prevStart + x - channels]! : 0;
      let recon: number;
      switch (filter) {
        case 0: recon = v; break;
        case 1: recon = v + a; break;
        case 2: recon = v + b; break;
        case 3: recon = v + Math.floor((a + b) / 2); break;
        case 4: recon = v + paeth(a, b, c); break;
        default: throw new Error(`bad PNG filter ${filter}`);
      }
      unfiltered[outStart + x] = recon & 0xff;
    }
  }

  const data = new Uint8Array(width * height * 4);
  for (let i = 0; i < width * height; i++) {
    const src = i * channels;
    const dst = i * 4;
    switch (colorType) {
      case 0:
        data[dst] = data[dst + 1] = data[dst + 2] = unfiltered[src]!;
        data[dst + 3] = 255;
        break;
      case 2:
        data[dst] = unfiltered[src]!;
        data[dst + 1] = unfiltered[src + 1]!;
        data[dst + 2] = unfiltered[src + 2]!;
        data[dst + 3] = 255;
        break;
      case 3: {
        if (!palette) throw new Error("palette PNG without PLTE");
        const pi = unfiltered[src]! * 3;
        data[dst] = palette[pi]!;
        data[dst + 1] = palette[pi + 1]!;
        data[dst + 2] = palette[pi + 2]!;
        data[dst + 3] = 255;
        break;
      }
      case 4:
        data[dst] = data[dst + 1] = data[dst + 2] = unfiltered[src]!;
        data[dst + 3] = unfiltered[src + 1]!;
        break;
      case 6:
        data[dst] = unfiltered[src]!;
        data[dst + 1] = unfiltered[src + 1]!;
        data[dst + 2] = unfiltered[src + 2]!;
        data[dst + 3] = unfiltered[src + 3]!;
        break;
    }
  }
  return { width, height, data };
}

/** Nearest-neighbor resize (only used to match frame sizes before diffing). */
export function resizeNearest(img: PngImage, width: number, height: number): PngImage {
  if (img.width === width && img.height === height) return img;
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    const sy = Math.min(img.height - 1, Math.floor((y * img.height) / height));
    for (let x = 0; x < width; x++) {
      const sx = Math.min(img.width - 1, Math.floor((x * img.width) / width));
      const s = (sy * img.width + sx) * 4;
      const d = (y * width + x) * 4;
      data[d] = img.data[s]!;
      data[d + 1] = img.data[s + 1]!;
      data[d + 2] = img.data[s + 2]!;
      data[d + 3] = img.data[s + 3]!;
    }
  }
  return { width, height, data };
}
