#!/usr/bin/env bun
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { verifyTexture } from "../src/verify.ts";

const flags = process.argv.slice(2);
if (flags.some((flag) => flag !== "--readback-only") || flags.length > 1) {
  throw new Error("Usage: GPU_REPO=/path/to/gpuijs GPUIJS_HOST=/path/to/gpuijs bun tools/run.ts [--readback-only]");
}
const root = resolve(process.env.GPU_REPO || join(import.meta.dir, "../../../.."));
const host = resolve(process.env.GPUIJS_HOST || join(root, "target/debug/gpuijs"));
const readbackOnly = flags.includes("--readback-only");
const screenshot = !readbackOnly && process.platform === "linux";
if (!existsSync(host)) throw new Error(`Build GPUiJS or set GPUIJS_HOST (not found: ${host})`);
const probe = mkdtempSync(join(tmpdir(), "gpuijs-native-3d-"));
const reportPath = join(probe, "report.json");
const sock = join(probe, "bench.sock");
const out = process.env.GPUIJS_3D_SCREENSHOT;
if (out && !screenshot) throw new Error("This host does not support a screenshot for this mode");

try {
  const fixture = resolve(import.meta.dir, "..");
  for (const entry of ["src", "public", "package.json", "bun.lock"]) {
    cpSync(join(fixture, entry), join(probe, entry), { recursive: true });
  }
  const withDeps = Bun.spawn([process.execPath, "install", "--frozen-lockfile", "--ignore-scripts"], { cwd: probe, stdout: "ignore", stderr: "pipe" });
  const [dependencyLog, installStatus] = await Promise.all([new Response(withDeps.stderr).text(), withDeps.exited]);
  if (installStatus !== 0) throw new Error(`Installing pinned example packages failed: ${dependencyLog.trim()}`);
  mkdirSync(join(probe, "node_modules/@gpuijs"), { recursive: true });
  symlinkSync(join(root, "js"), join(probe, "node_modules/@gpuijs/core"), "dir");
  const deadline = Date.now() + 20_000;
  const child = Bun.spawn([process.execPath, join(root, "js/bin/gpuijs.js"), "dev", "."], {
    cwd: probe, detached: true, stdout: "pipe", stderr: "pipe",
    env: {
      ...process.env, GPUIJS_HOST: host, GPUIJS_BENCH_SOCKET: sock,
      GPUIJS_DATA_DIR: probe, GPUIJS_INDEXEDDB: join(probe, "indexeddb.sqlite"),
      GPUIJS_3D_REPORT: reportPath,
    },
  });
  const logs = Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text()]);
  function stop(signal: NodeJS.Signals) {
    try { process.kill(-child.pid, signal); } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
    }
  }
  try {
    while (!existsSync(reportPath) && child.exitCode === null && Date.now() < deadline) {
      await Bun.sleep(40);
    }
    if (!existsSync(reportPath)) throw new Error("GPUiJS did not reach the 3D test report");
    const report = await Bun.file(reportPath).json();
    if (report.ok !== true) throw new Error(JSON.stringify(report, null, 2));
    const engines = ["Three.js", "PixiJS 3D"];
    if (!engines.every((name) => report.engines[name]?.version?.startsWith("WebGL 2.0"))) {
      throw new Error("Both engine tests must report WebGL 2.0");
    }
    if (screenshot) {
      const { Bench } = await import(pathToFileURL(join(root, "tools/capture-frame.ts")).href);
      const { decodePng } = await import(pathToFileURL(join(root, "tools/png.ts")).href);
      const bench = await Bench.connect(sock);
      try {
        const screenshotPath = out ? resolve(out) : join(probe, "native.png");
        mkdirSync(dirname(screenshotPath), { recursive: true });
        // Query after the JS report so the native frames have already been submitted.
        const rects = await Promise.all(["#three-gltf", "#pixi-gltf"].map((selector) => bench.query(selector)));
        const shot = await bench.cmd({ cmd: "screenshot", path: screenshotPath }, 10_000);
        if (!shot.screenshot) throw new Error(`Native screenshot failed: ${JSON.stringify(shot)}`);
        const png = decodePng(new Uint8Array(await Bun.file(screenshotPath).arrayBuffer()));
        report.native = {};
        for (let i = 0; i < rects.length; i++) {
          const rect = rects[i];
          if (!rect || rect.width !== 300 || rect.height !== 212) {
            throw new Error(`Native canvas box did not follow resize: ${JSON.stringify(rect)}`);
          }
          // The fixture window fits far inside normal viewport sizes. Native coordinates are
          // logical pixels; the bench screenshot can still be scaled by the compositor.
          const scale = Number(report.viewport.scale);
          if (!(scale > 0 && Number.isFinite(scale))) throw new Error("Invalid native device scale");
          const { centerX } = report.engines[engines[i]].resized;
          const x = Math.round(rect.x * scale), y = Math.round(rect.y * scale);
          const width = Math.round(rect.width * scale), height = Math.round(rect.height * scale);
          if (x < 0 || y < 0 || x + width > png.width || y + height > png.height) throw new Error("Native canvas lies outside the screenshot");
          const rgba = new Uint8Array(width * height * 4);
          for (let row = 0; row < height; row++) {
            const from = ((y + row) * png.width + x) * 4;
            rgba.set(png.data.subarray(from, from + width * 4), row * width * 4);
          }
          const pixels = verifyTexture({ width, height, rgba }, width, height);
          if (Math.abs(pixels.centerX / scale - centerX) > 5) {
            throw new Error(`Native ${engines[i]} frame does not match the resized GPU frame`);
          }
          report.native[engines[i]] = pixels;
        }
      } finally {
        bench.close();
      }
    } else {
      report.native = readbackOnly ? "not checked: explicit readback-only mode" : "not checked: host screenshot is Linux-only";
    }
    console.log(JSON.stringify(report, null, 2));
  } catch (error) {
    stop("SIGKILL");
    await child.exited;
    const [stdout, stderr] = await logs;
    if (stdout.trim()) console.error(stdout.trim());
    if (stderr.trim()) console.error(stderr.trim());
    throw error;
  } finally {
    stop("SIGKILL");
    await child.exited;
  }
} finally {
  rmSync(probe, { recursive: true, force: true });
}
