import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

// env.js replaces globals, so each check runs in its own Bun process.
const run = (code) => {
  const env = new URL("./env.js", import.meta.url).pathname;
  const p = Bun.spawnSync(["bun", "-e", `await import(${JSON.stringify(env)}); ${code}`]);
  if (p.exitCode !== 0) throw new Error(p.stderr.toString());
  return JSON.parse(p.stdout.toString());
};

test("the host's plain events are instances of the event class their type belongs to", () => {
  const out = run(`
    const key = new Event("keydown"), click = new Event("click"), focus = new Event("focusin");
    const made = new KeyboardEvent("keydown", { key: "a", bubbles: true });
    console.log(JSON.stringify([
      key instanceof KeyboardEvent, key instanceof MouseEvent,
      click instanceof MouseEvent, click instanceof PointerEvent,
      focus instanceof FocusEvent, focus instanceof UIEvent,
      made instanceof KeyboardEvent, made instanceof Event, made.key, made.bubbles,
      window.KeyboardEvent === KeyboardEvent,
      made.code, made.keyCode, made.which, made.location, made.repeat, made.isComposing,
      made.getModifierState("Control"),
      new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }).code,
      new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }).keyCode,
      new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }).getModifierState("Control"),
      new PointerEvent("pointerdown", { clientX: 7 }).pointerId,
      new PointerEvent("pointerdown", { clientX: 7 }).pressure,
      new PointerEvent("pointermove", { buttons: 1 }).pressure,
      new PointerEvent("pointerdown", { clientX: 7 }).screenX,
      new MouseEvent("click", { clientX: 7 }).detail,
      new WheelEvent("wheel").deltaMode,
    ]));
  `);
  expect(out).toEqual([
    true, false, true, false, true, true, true, true, "a", true, true,
    "KeyA", 65, 65, 0, false, false, false,
    "Enter", 13, true,
    1, 0, 0.5, 7, 1, 0,
  ]);
});

test("sibling framework modules see document while IndexedDB initializes", () => {
  const dir = mkdtempSync(join(tmpdir(), "gpuijs-env-order-"));
  try {
    const env = new URL("./env.js", import.meta.url).pathname;
    writeFileSync(join(dir, "capture.js"), `console.log(JSON.stringify([
      typeof document !== "undefined",
      typeof document?.createElement === "function",
      typeof window !== "undefined",
    ]));`);
    writeFileSync(join(dir, "entry.js"), `import ${JSON.stringify(pathToFileURL(env).href)}; import "./capture.js";`);
    const p = Bun.spawnSync(["bun", join(dir, "entry.js")], { env: { ...process.env, GPUIJS_DATA_DIR: join(dir, "data") } });
    if (p.exitCode !== 0) throw new Error(p.stderr.toString());
    expect(JSON.parse(p.stdout.toString())).toEqual([true, true, true]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
