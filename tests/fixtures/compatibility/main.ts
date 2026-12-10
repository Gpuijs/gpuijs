import { equal, progressPrefix, reportPrefix, untilFrame, type Probe } from "./diagnostics.ts";
import { mountLab } from "./page.ts";
import { readFileSync } from "node:fs";

const bundle = process.env.GPUIJS_COMPAT_RUNTIME || process.env.GPUIJS_EMBEDDED_BUNDLE;
if (!bundle) throw new Error("Launch this entry with the GPUiJS host");
const { Window, withWindow, app } = await import(bundle) as typeof import("../../../js/embedded-entry.ts");
const startupSupports = {
  grid: CSS.supports("display", "grid"),
  invalid: CSS.supports("display", "unsupported-grid"),
  windows: Window.getAllWindows().length,
};
const startupDocument = new DOMParser().parseFromString("<p>Ready</p>", "text/html");
const startupParsing = {
  text: startupDocument.querySelector("p")?.textContent,
  windows: Window.getAllWindows().length,
};
const window = new Window({ width: 940, height: 720, title: "GPUiJS compatibility lab" });

await withWindow(window, async () => {
  const startupElement = document.createElement("div");
  startupElement.style.display = "grid";
  document.body.append(startupElement);
  const startupDisplay = getComputedStyle(startupElement).display;
  startupElement.remove();

  const style = document.createElement("style");
  style.textContent = readFileSync(new URL("./lab.css", import.meta.url), "utf8");
  document.head.appendChild(style);
  const lab = mountLab();
  if (process.env.GPUIJS_COMPAT_REPORT === "1") {
    const resize: Probe = { name: "CSS · Media queries notify on a native resize", async run(signal) {
      const { width, height } = window.getBounds();
      const query = matchMedia(`(min-width: ${innerWidth + 70}px)`);
      const changes: boolean[] = [];
      const record = (event: MediaQueryListEvent) => changes.push(event.matches);
      query.addListener(record);
      try {
        equal(query.matches, false);
        window.setSize(width + 140, height);
        while (changes.length === 0) await untilFrame(signal);
        equal(changes, [true]);
        equal(query.matches, true);
      } finally {
        query.removeListener(record);
        window.setSize(width, height);
      }
    } };
    const report = await lab.run({
      extraProbes: [resize, { name: "CSS · CSS.supports works before the first window", run() {
        equal(startupSupports, { grid: true, invalid: false, windows: 0 });
      } }, { name: "DOM · DOMParser works before the first window", run() {
        equal(startupParsing, { text: "Ready", windows: 0 });
      } }, { name: "CSS · Computed style works immediately after opening a window", run() {
        equal(startupDisplay, "grid");
      } }, { name: "DOM · Range constructors follow the active native window", run() {
        const second = new Window({ width: 480, height: 360, title: "Range window scope" });
        try {
          const secondRoot = withWindow(second, () => document.documentElement);
          const firstRoot = document.documentElement;
          equal(secondRoot === firstRoot, false);
          equal(document.createRange().startContainer === firstRoot, true);
          equal(new Range().startContainer === firstRoot, true);
          equal(withWindow(second, () => new Range().startContainer === secondRoot), true);
        } finally {
          second.close();
        }
      } }],
      match: process.env.GPUIJS_COMPAT_MATCH,
      onStart: (name) => process.stdout.write(progressPrefix + name + "\n"),
    });
    console.log(reportPrefix + JSON.stringify(report));
    app.quit();
  }
});
