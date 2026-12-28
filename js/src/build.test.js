import { afterAll, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

// The CLI on small apps, with a script that runs the bundle in place of the native host.
const js = path.join(import.meta.dir, "..");
const dir = mkdtempSync(path.join(tmpdir(), "gpuijs-build-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));
const host = path.join(dir, "host");
writeFileSync(host, '#!/bin/sh\nexec "$GPUIJS_BUN" "$1"\n');
chmodSync(host, 0o755);

function app(name, files) {
  const root = path.join(dir, name);
  mkdirSync(path.join(root, "src"), { recursive: true });
  mkdirSync(path.join(root, "node_modules/@gpuijs"), { recursive: true });
  symlinkSync(js, path.join(root, "node_modules/@gpuijs/core"));
  writeFileSync(path.join(root, "package.json"), JSON.stringify({ name }));
  for (const [file, text] of Object.entries(files)) writeFileSync(path.join(root, "src", file), text);
  return root;
}
const run = (cmd) => {
  const p = Bun.spawnSync(cmd, { env: { ...process.env, GPUIJS_HOST: host } });
  if (p.exitCode !== 0) throw new Error(p.stderr.toString());
  return p.stdout.toString();
};
const gpuijs = (command, root) => run([process.execPath, path.join(js, "bin/gpuijs.js"), command, root]);

test("a module shared with a lazy page finds the browser globals as it loads, in dev and packaged", () => {
  const root = app("lazy", {
    "main.js": `import "@gpuijs/core/env"; import { at } from "./shared.js"; const page = await import("./page.js"); console.log(page.default, at);`,
    "page.js": `import { at } from "./shared.js"; export default "page " + at;`,
    "shared.js": `export const at = location.pathname;`,
  });
  expect(gpuijs("dev", root)).toContain("page / /");
  gpuijs("build", root);
  expect(run([path.join(root, ".gpuijs/lazy.app/Contents/Resources/app")])).toContain("page / /");
}, 60_000);

test("an app on plain @gpuijs/core gets no browser globals", () => {
  const root = app("plain", { "main.ts": `import { Window } from "@gpuijs/core"; console.log(typeof Window, typeof document);` });
  expect(gpuijs("dev", root)).toContain("function undefined");
}, 60_000);
