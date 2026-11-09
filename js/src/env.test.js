import { expect, test } from "bun:test";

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
    ]));
  `);
  expect(out).toEqual([true, false, true, false, true, true, true, true, "a", true, true]);
});

test("matchMedia answers size queries from the window, and lists hear a resize that flips them", () => {
  const out = run(`
    let width = 1024;
    Object.defineProperty(globalThis, "innerWidth", { get: () => width });
    Object.defineProperty(globalThis, "innerHeight", { get: () => 768 });
    const q = (m) => matchMedia(m).matches;
    const md = matchMedia("(min-width: 768.1px)"); // VueUse's breakpoints.greater("md")
    const heard = [];
    md.addEventListener("change", (e) => heard.push(e.matches));
    const before = [
      q("(min-width: 768px)"), q("@media(max-width:767px)"), q("(width >= 48rem)"), q("(40rem <= width < 80rem)"),
      q("screen and (min-width: 1280px)"), q("not all and (min-width: 1280px)"), q("print"), q("(orientation: landscape)"),
      q("(hover: hover)"), q("(pointer: coarse)"), q("(prefers-reduced-motion: no-preference)"), q("(max-width: 600px), (min-width: 1000px)"),
    ];
    width = 500;
    dispatchEvent(new Event("resize"));
    dispatchEvent(new Event("resize"));
    console.log(JSON.stringify([before, md.matches, heard]));
  `);
  expect(out).toEqual([[true, false, true, true, false, true, false, true, true, false, true, true], false, [false]]);
});

test("an uncaught error in a timer is reported to window and the app keeps running", () => {
  const out = run(`
    const heard = [];
    addEventListener("error", (e) => heard.push(e.message));
    setTimeout(() => { throw new Error("boom"); });
    await new Promise((r) => setTimeout(r, 20));
    console.log(JSON.stringify(heard));
  `);
  expect(out).toEqual(["boom"]);
});

test("querySelector finds <head>, where style-loader adds its <style>s", () => {
  expect(run(`console.log(JSON.stringify(document.querySelector("head") === document.head))`)).toBe(true);
});

test("navigator.userAgent names macOS, as OS detection expects of a desktop browser", () => {
  expect(run(`console.log(JSON.stringify(navigator.userAgent))`)).toContain("Mac OS X");
});
