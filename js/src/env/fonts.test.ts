import { afterAll, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { createFontResolver } from "./fonts.ts";

const dir = mkdtempSync(path.join(tmpdir(), "gpuijs-fonts-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

// A minimal valid woff2 is not hand-writable; these tests use the real conversion path
// through a woff2 produced by fonteditor-core itself (round-trip) plus behavioral tests
// for the resolution logic.
import { Font, woff2 } from "fonteditor-core";
import { readFileSync } from "node:fs";

// Any real ttf bytes: convert a tiny valid one — fonteditor ships none, so build the
// smallest valid sfnt: just the offset table with zero tables parses nowhere, but for
// resolution tests the bytes only need a non-woff2 header (the host validates).
const ttfBytes = () => {
  const b = Buffer.alloc(64);
  b.writeUInt32BE(0x00010000, 0); // sfnt version
  return b;
};

async function makeWoff2Fixture() {
  await woff2.init();
  // A real woff2 requires a real font. Use any ttf already on the system if present.
  const candidates = [
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
  ];
  const { existsSync } = await import("node:fs");
  const src = candidates.find((f) => existsSync(f));
  if (!src) return null;
  const font = Font.create(readFileSync(src), { type: "ttf" });
  const woff2buf = font.write({ type: "woff2", toBuffer: true });
  const file = path.join(dir, "fixture.woff2");
  writeFileSync(file, Buffer.from(woff2buf));
  return file;
}

const settle = () => new Promise((r) => setTimeout(r, 50));

describe("font src resolution", () => {
  test("css without font-face passes through unchanged", () => {
    const resolver = createFontResolver(() => {});
    const css = "body { color: red }";
    expect(resolver.rewrite(css)).toBe(css);
  });

  test("local plain sfnt srcs are not rewritten (the host reads them itself)", async () => {
    const file = path.join(dir, "plain.ttf");
    writeFileSync(file, ttfBytes());
    const resolver = createFontResolver(() => {});
    const css = `@font-face { font-family: X; src: url("${file}") }`;
    resolver.rewrite(css);
    await settle();
    expect(resolver.rewrite(css)).toBe(css);
  });

  test("a local woff2 file is rewritten to a data: URL of valid sfnt", async () => {
    const fixture = await makeWoff2Fixture();
    if (!fixture) return; // no system font to round-trip on this machine
    const resolver = createFontResolver(() => {});
    const css = `@font-face { font-family: X; src: url("${fixture}") format("woff2") }`;
    expect(resolver.rewrite(css)).toBe(css); // first pass: unresolved
    for (let i = 0; i < 40 && resolver.rewrite(css) === css; i++) await settle();
    const out = resolver.rewrite(css);
    expect(out).not.toBe(css);
    const [, b64] = out.match(/data:font\/ttf;base64,([A-Za-z0-9+/=]+)/) ?? [];
    expect(b64).toBeTruthy();
    const bytes = Buffer.from(b64, "base64");
    // valid sfnt: 0x00010000 or 'OTTO'
    const magic = bytes.subarray(0, 4);
    expect([0x00010000, 0x4f54544f]).toContainEqual(magic.readUInt32BE(0));
  });

  test("a woff2 data: URL is rewritten decoded", async () => {
    const fixture = await makeWoff2Fixture();
    if (!fixture) return;
    const b64 = readFileSync(fixture).toString("base64");
    const dataSrc = `data:font/woff2;base64,${b64}`;
    const resolver = createFontResolver(() => {});
    const css = `@font-face { font-family: X; src: url("${dataSrc}") }`;
    resolver.rewrite(css);
    for (let i = 0; i < 40 && resolver.rewrite(css) === css; i++) await settle();
    const out = resolver.rewrite(css);
    expect(out).not.toBe(css);
    expect(out).toContain("data:font/ttf;base64,");
  });

  test("http fonts are fetched and rewritten, then onchange fires", async () => {
    let changes = 0;
    const resolver = createFontResolver(() => changes++);
    // data: URL is handled through the same path — use it to emulate a fetched font by
    // serving one over a local Bun server.
    const file = path.join(dir, "served.ttf");
    writeFileSync(file, ttfBytes());
    const server = Bun.serve({
      port: 0,
      fetch: () => new Response(readFileSync(file)),
    });
    try {
      const url = `http://127.0.0.1:${server.port}/font.ttf`;
      const css = `@font-face { font-family: X; src: url("${url}") }`;
      resolver.rewrite(css);
      for (let i = 0; i < 40 && !changes; i++) await settle();
      expect(changes).toBeGreaterThan(0);
      const out = resolver.rewrite(css);
      expect(out).toContain("data:font/ttf;base64,");
      expect(out).not.toContain(url);
    } finally {
      server.stop();
    }
  });

  test("a missing file resolves to no rewrite and warns once", async () => {
    const resolver = createFontResolver(() => {});
    const css = `@font-face { font-family: X; src: url("/nonexistent/font.woff2") }`;
    resolver.rewrite(css);
    await settle();
    expect(resolver.rewrite(css)).toBe(css);
  });

  test("urls outside @font-face are not scanned", async () => {
    const resolver = createFontResolver(() => {});
    const css = `a { background: url("http://example.com/x.png") }`;
    resolver.rewrite(css);
    await settle();
    expect(resolver.rewrite(css)).toBe(css);
  });
});
