// `@font-face` src resolution the host can't do itself: WOFF2 is decoded to sfnt here (the
// host inflates only WOFF1) and http(s) fonts are fetched (the host has no http client) —
// either way the host receives a `data:` URL it already knows how to load, so every
// `@font-face` src form works: data:, local files, file: URLs and remote URLs.
// Resolution is cached per src; remote fetches and the decoder's wasm init are async, so a
// sheet is first sent with what already resolved and re-sent (through `onchange`) once more
// fonts land — the same async registration shape the host has for fonts generally.
import { brotliDecompressSync } from "node:zlib";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import woff2ModuleLoader from "./woff2-glue.js";
import embeddedWasm from "./woff2-wasm.js";

interface Woff2Vector {
  size(): number;
  get(index: number): number;
  delete?(): void;
}

interface Woff2Module {
  onRuntimeInitialized?: () => void;
  woff2Dec(bytes: Uint8Array, length: number): Woff2Vector;
}

const WOFF2_MAGIC = "wOF2";
const warned = new Set<string>();
const warnOnce = (message: string) => {
  if (warned.has(message)) return;
  warned.add(message);
  console.warn(`gpuijs: ${message}`);
};

// The decoder is Google woff2's emscripten build. fonteditor-core's own init resolves the
// .wasm as a file next to the package, which a bundled runtime doesn't have — the wasm is
// embedded (brotli+base64) in woff2-wasm.js and the module is instantiated directly.
let wasm: Promise<{ mod: Woff2Module } | null> | undefined;
const decoder = () =>
  (wasm ??= new Promise<{ mod: Woff2Module } | null>((resolve) => {
    try {
      const bytes = brotliDecompressSync(Buffer.from(embeddedWasm, "base64"));
      const mod = woff2ModuleLoader({ wasmBinary: bytes }) as Woff2Module;
      mod.onRuntimeInitialized = () => {
        // Emscripten's module is itself thenable; resolving a promise with it is
        // re-entrant thenable assimilation and starves this runtime's event loop.
        resolve({ mod });
      };
    } catch {
      resolve(null);
    }
  }));

const isWoff2 = (bytes: Buffer) =>
  bytes.length > 4 && bytes.subarray(0, 4).toString("latin1") === WOFF2_MAGIC;

/** sfnt bytes for font file bytes: a WOFF2 container decoded to TTF/OTF, anything else as-is. */
async function sfntBytes(bytes: Buffer, src: string) {
  if (!isWoff2(bytes)) return bytes;
  const wasmResult = await decoder();
  if (!wasmResult) {
    warnOnce("@font-face woff2 decoder failed to initialize");
    return null;
  }
  try {
    // woff2Dec reconstructs the sfnt exactly per spec, glyf/loca transforms included.
    const u8 = new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const vec = wasmResult.mod.woff2Dec(u8, u8.byteLength);
    const out = new Uint8Array(vec.size());
    for (let i = 0; i < out.length; i++) out[i] = vec.get(i);
    vec.delete?.();
    if (out.length > 48) return Buffer.from(out.buffer, out.byteOffset, out.byteLength);
    warnOnce(`@font-face woff2 that cannot be converted: ${src}`);
  } catch {
    warnOnce(`@font-face woff2 that cannot be parsed: ${src}`);
  }
  return null;
}

const dataUrl = (bytes: Buffer) => `data:font/ttf;base64,${Buffer.from(bytes).toString("base64")}`;

/** The local file a font src names, resolved like the host's `css_asset` does. */
function localPath(src: string) {
  let file = src;
  if (file.startsWith("file://")) file = file.slice("file://".length);
  if (!path.isAbsolute(file)) {
    const pub = process.env.GPUIJS_PUBLIC;
    const inPublic = pub ? path.join(pub, file.replace(/^\/+/, "")) : null;
    file = inPublic && existsSync(inPublic) ? inPublic : file;
  }
  return existsSync(file) ? file : null;
}

export function createFontResolver(onchange: () => void) {
  const cache = new Map<string, string | null>(); // src -> data: url, or null for a failed resolution
  const pending = new Set<string>();

  async function resolve(src: string) {
    pending.add(src);
    let out = null;
    try {
      let bytes = null;
      if (src.startsWith("data:")) {
        const comma = src.indexOf(",");
        const head = src.slice(5, comma);
        bytes = head.endsWith(";base64")
          ? Buffer.from(src.slice(comma + 1), "base64")
          : Buffer.from(decodeURIComponent(src.slice(comma + 1)), "latin1");
      } else if (src.startsWith("http://") || src.startsWith("https://")) {
        const res = await fetch(src);
        if (res.ok) bytes = Buffer.from(await res.arrayBuffer());
        else warnOnce(`@font-face http ${res.status}: ${src}`);
      } else {
        const file = localPath(src);
        if (file) bytes = readFileSync(file);
        else warnOnce(`@font-face file not found: ${src}`);
      }
      if (bytes) {
        const sfnt = await sfntBytes(bytes, src);
        // A plain sfnt/woff1 local file needs no rewrite — the host reads it itself. Only
        // rewrite when the bytes changed (woff2) or the src is one the host can't read.
        if (sfnt && (sfnt !== bytes || src.startsWith("http") || src.startsWith("data:"))) {
          out = dataUrl(sfnt);
        }
      }
    } catch {
      warnOnce(`@font-face that cannot be loaded: ${src}`);
    }
    cache.set(src, out);
    pending.delete(src);
    if (out) onchange();
  }

  /** srcs inside @font-face blocks, as written in `url(...)`. */
  function scan(css: string) {
    for (const face of css.matchAll(/@font-face[^{}]*\{(?:[^{}]|\{[^{}]*\})*\}/gi)) {
      for (const m of face[0].matchAll(/url\(\s*(?:"([^"]+)"|'([^']+)'|([^)"'\s]+))\s*\)/g)) {
        const url = m[1] ?? m[2] ?? m[3];
        if (url && !cache.has(url) && !pending.has(url)) resolve(url);
      }
    }
  }

  /**
   * css with every resolved font src replaced by its data: URL. Unresolved srcs stay as
   * written: the host still loads local woff1/sfnt files itself and tries the next src.
   */
  function rewrite(css: string) {
    scan(css);
    if (!cache.size) return css;
    return css.replace(
      /url\(\s*(?:"([^"]+)"|'([^']+)'|([^)"'\s]+))\s*\)/g,
      (whole, quoted, squo, bare) => {
        const src = quoted ?? squo ?? bare;
        const hit = cache.get(src);
        return hit ? `url("${hit}")` : whole;
      },
    );
  }

  return { rewrite };
}
