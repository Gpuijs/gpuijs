// Renders each CSS lab page in gpuijs and in Chrome at the same viewport and scale, runs the same clicks in
// both, and saves the two screenshots side by side for comparing by eye:
//
//   bun compare.ts [name-filter] [--size WIDTHxHEIGHT ...]
//      → .gpuijs/compare/<scenario>.{gpuijs,web,diff}.png and index.html
//        (and <scenario>.<side>.log when the page threw)
//
// gpuijs takes input and in-host screenshots through the host's bench socket (src/bench.rs),
// Chrome (headless) through the DevTools protocol. Both follow the system's light/dark appearance.
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { decodePng, encodePng, resizeNearest, type PngImage } from '../../tools/png.ts';

type Step = { click: string; index?: number; settle?: number } | { wheel: number };
type Scenario = { name: string; route: string; steps?: Step[] };
type Rect = { x: number; y: number; width: number; height: number };
type Target = {
  rect(selector: string, index?: number): Promise<Rect | null>;
  send(input: { kind: 'click' | 'wheel'; x: number; y: number; dy?: number }): Promise<void>;
  /** Brings the window to the front, where it draws (Chrome is headless). */
  front(): Promise<void>;
  screenshot(file: string): Promise<void>;
  /** Uncaught errors the page reported so far, and the whole log they came in. */
  errors(): string[];
  log(): string;
  close(): Promise<void>;
};

const argv = process.argv.slice(2);
let filter: string | undefined;
const sizes: [number, number][] = [];
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === '--size') {
    const [w, h] = (argv[++i] ?? '').split('x').map(Number);
    if (!w || !h) throw new Error('--size expects WIDTHxHEIGHT');
    sizes.push([w, h]);
  } else if (!filter && !argv[i]!.startsWith('--')) {
    filter = argv[i];
  } else {
    throw new Error(`unknown argument: ${argv[i]}`);
  }
}
if (!sizes.length) sizes.push([1440, 900]);

const settle = 1500;
const app = import.meta.dir;
const out = path.join(app, '.gpuijs/compare');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const dark = process.platform === 'darwin' && Bun.spawnSync(['defaults', 'read', '-g', 'AppleInterfaceStyle']).stdout.toString().trim() === 'Dark';

const pages = ['probe', 'box', 'text', 'flex', 'grid', 'position', 'backgrounds', 'effects', 'sizing', 'interaction', 'tables', 'cascade', 'selectors'];
const scenarios: Scenario[] = pages.map((p) => ({
  name: p,
  route: `/${p}`,
  steps: p === 'effects' ? [{ click: '.caret-probe', settle: 300 }] : undefined,
}));

// ---- gpuijs: the host's bench socket ----

async function gpuijs(route: string, width: number, height: number): Promise<Target> {
  const dir = mkdtempSync(path.join(tmpdir(), 'gpuijs-compare-'));
  const socketPath = path.join(dir, 'bench.sock');
  const env = { ...process.env, GPUIJS_BENCH_SOCKET: socketPath, GPUIJS_WINDOW_SIZE: `${width}x${height}`, ROUTE: route };
  const cli = spawn('bun', [path.join(app, '../../js/bin/gpuijs.js'), 'dev', app], { env, stdio: ['ignore', 'ignore', 'pipe'], detached: true });
  let log = '';
  cli.stderr!.on('data', (d) => (log += d));
  const waiting = new Map<number, (reply: any) => void>();
  let buffer = '';
  let socket: Awaited<ReturnType<typeof Bun.connect>> | undefined;
  for (let i = 0; i < 300 && !socket; i++) {
    await sleep(100);
    socket = await Bun.connect({
      unix: socketPath,
      socket: {
        data(_, data) {
          buffer += data.toString();
          for (let nl; (nl = buffer.indexOf('\n')) >= 0; buffer = buffer.slice(nl + 1)) {
            const reply = JSON.parse(buffer.slice(0, nl));
            waiting.get(reply.id)?.(reply);
            waiting.delete(reply.id);
          }
        },
        // The app crashed: fail what waits on it instead of hanging.
        close() {
          for (const resolve of waiting.values()) resolve({ error: 'the app exited' });
          waiting.clear();
        }
      }
    }).catch(() => undefined);
  }
  if (!socket) throw new Error('gpuijs: the bench socket never opened');
  const host = Bun.spawnSync(['pgrep', '-P', String(cli.pid)]).stdout.toString().trim().split('\n')[0];
  let nextId = 1;
  const call = (command: object) =>
    new Promise<any>((resolve) => {
      const id = nextId++;
      waiting.set(id, resolve);
      socket!.write(JSON.stringify({ id, ...command }) + '\n');
    });
  return {
    rect: async (selector, index = 0) => (await call({ cmd: 'query', selector, index })).rect,
    async send(input) {
      const reply = await call({ cmd: 'input', input });
      if (reply.error) throw new Error(`gpuijs: ${reply.error}`);
    },
    // A window behind others is occluded, and an occluded window draws nothing.
    async front() {
      if (process.platform === 'darwin') {
        Bun.spawnSync(['osascript', '-l', 'JavaScript', '-e', `ObjC.import("AppKit"); $.NSRunningApplication.runningApplicationWithProcessIdentifier(${host}).activateWithOptions(3)`]);
      } else {
        const win = Bun.spawnSync(['bash', '-c', `wmctrl -lp | awk '$3 == ${host} {print $1; exit}'`]).stdout.toString().trim();
        if (win) Bun.spawnSync(['wmctrl', '-i', '-a', win]);
      }
      await sleep(500);
    },
    errors: () => (log.match(/^(?:\w*Error: .*|\[gpuijs\] unsupported css: .*)$/gm) ?? []).filter((line) => !line.includes('@font-face woff2')),
    log: () => log,
    async screenshot(file) {
      const reply = await call({ cmd: 'screenshot', path: file });
      if (reply.error || !reply.screenshot) throw new Error(`gpuijs: capture failed: ${reply.error ?? JSON.stringify(reply)}`);
    },
    async close() {
      socket!.end();
      try {
        process.kill(-cli.pid!, 'SIGKILL');
      } catch {
        cli.kill('SIGKILL');
      }
      await Promise.race([new Promise((r) => cli.once('exit', r)), sleep(1000)]);
      rmSync(dir, { recursive: true, force: true });
    }
  };
}

// ---- Chrome: headless, over the DevTools protocol ----

const chromePath = process.platform === 'darwin' ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : 'google-chrome';

async function chrome(url: string, width: number, height: number): Promise<Target> {
  const profile = mkdtempSync(path.join(tmpdir(), 'gpuijs-compare-chrome-'));
  const port = 9300 + Math.floor(Math.random() * 600);
  const proc: ChildProcess = spawn(
    chromePath,
    ['--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, '--no-first-run', '--hide-scrollbars', 'about:blank'],
    { stdio: 'ignore' }
  );
  let ws: string | undefined;
  for (let i = 0; i < 100 && !ws; i++) {
    await sleep(100);
    const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json()).catch(() => []);
    ws = list.find((p: any) => p.type === 'page')?.webSocketDebuggerUrl;
  }
  if (!ws) throw new Error('chrome: no page to attach to');
  const cdp = await devtools(ws);
  // gpuijs draws at the display's scale (2x on a Retina Mac).
  await cdp('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: process.platform === 'darwin' ? 2 : 1, mobile: false });
  await cdp('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: dark ? 'dark' : 'light' }] });
  const errors: string[] = [];
  await cdp('Runtime.enable');
  cdp.on('Runtime.exceptionThrown', (p: any) => errors.push(p.exceptionDetails.exception?.description?.split('\n')[0] ?? p.exceptionDetails.text));
  await cdp('Page.navigate', { url });
  const evaluate = async (expression: string) => {
    const { result, exceptionDetails } = await cdp('Runtime.evaluate', { expression, returnByValue: true });
    if (exceptionDetails) throw new Error(`chrome: ${exceptionDetails.exception?.description ?? exceptionDetails.text}`);
    return result.value;
  };
  return {
    rect: (selector, index = 0) =>
      evaluate(`(() => {
        const r = document.querySelectorAll(${JSON.stringify(selector)})[${index}]?.getBoundingClientRect()
        return r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null
      })()`),
    async send({ kind, x, y, dy = 0 }) {
      if (kind === 'wheel') return void (await cdp('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY: dy }));
      await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
      await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount: 1 });
      await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', clickCount: 1 });
    },
    front: async () => {},
    errors: () => errors,
    log: () => errors.join('\n'),
    async screenshot(file) {
      const { data } = await cdp('Page.captureScreenshot', { format: 'png' });
      await Bun.write(file, Buffer.from(data, 'base64'));
    },
    async close() {
      cdp.close();
      proc.kill();
      await new Promise((r) => proc.once('exit', r));
      rmSync(profile, { recursive: true, force: true });
    }
  };
}

async function devtools(url: string) {
  const socket = new WebSocket(url);
  await new Promise((r) => socket.addEventListener('open', r, { once: true }));
  const waiting = new Map<number, (reply: any) => void>();
  const listeners = new Map<string, (params: any) => void>();
  socket.addEventListener('message', (m) => {
    const message = JSON.parse(String(m.data));
    if (message.id) waiting.get(message.id)?.(message);
    else listeners.get(message.method)?.(message.params);
  });
  let nextId = 1;
  return Object.assign(
    (method: string, params: object = {}) =>
      new Promise<any>((resolve, reject) => {
        const id = nextId++;
        waiting.set(id, (reply) => (reply.error ? reject(new Error(`${method}: ${reply.error.message}`)) : resolve(reply.result)));
        socket.send(JSON.stringify({ id, method, params }));
      }),
    { close: () => socket.close(), on: (method: string, f: (params: any) => void) => listeners.set(method, f) }
  );
}

// ---- running ----

/** Normalized per-pixel difference plus a red-on-dim diff image. */
function pixelDiff(web: PngImage, gpu: PngImage): { aeNormalized: number; diff: PngImage } {
  const g = resizeNearest(gpu, web.width, web.height);
  const total = web.width * web.height;
  const diffData = new Uint8Array(web.data.length);
  let sum = 0;
  for (let i = 0; i < total; i++) {
    const o = i * 4;
    let max = 0;
    for (let c = 0; c < 4; c++) max = Math.max(max, Math.abs(web.data[o + c]! - g.data[o + c]!));
    if (max > 2) {
      sum += max / 255;
      diffData[o] = 255;
      diffData[o + 3] = 255;
    } else {
      diffData[o] = Math.round(g.data[o]! * 0.35);
      diffData[o + 1] = Math.round(g.data[o + 1]! * 0.35);
      diffData[o + 2] = Math.round(g.data[o + 2]! * 0.35);
      diffData[o + 3] = 255;
    }
  }
  return { aeNormalized: sum / total, diff: { width: web.width, height: web.height, data: diffData } };
}

async function capture(target: Target, scenario: Scenario, file: string, width: number, height: number) {
  try {
    await target.front();
    await sleep(settle);
    for (const step of scenario.steps ?? []) {
      if ('wheel' in step) await target.send({ kind: 'wheel', x: width / 2, y: height / 2, dy: step.wheel });
      else {
        const r = await target.rect(step.click, step.index);
        if (!r) throw new Error(`nothing matches ${step.click} [${step.index ?? 0}]`);
        await target.send({ kind: 'click', x: r.x + r.width / 2, y: r.y + r.height / 2 });
      }
      await sleep('settle' in step ? step.settle ?? 800 : 800);
    }
    await target.screenshot(file);
    const errors = target.errors();
    if (!errors.length) return null;
    await Bun.write(file.replace(/\.png$/, '.log'), target.log());
    return `page reported ${[...new Set(errors)].join('; ')} (log: ${path.basename(file.replace(/\.png$/, '.log'))})`;
  } catch (e) {
    return (e as Error).message;
  } finally {
    await target.close();
  }
}

const picked = scenarios.filter((s) => !filter || s.name.includes(filter));
mkdirSync(out, { recursive: true });
const port = 4300 + Math.floor(Math.random() * 600);
const web = spawn('bun', [path.join(app, 'web/serve.ts')], { cwd: app, env: { ...process.env, PORT: String(port) }, stdio: 'ignore' });
const base = `http://localhost:${port}`;
for (let i = 0; i < 100 && !(await fetch(base).then((r) => r.ok).catch(() => false)); i++) await sleep(100);

const failures: string[] = [];
const figures: { caption: string; gpu: string; web: string; diff?: string; ae?: number }[] = [];
let count = 0;
for (const [width, height] of sizes) {
  for (const s of picked) {
    count++;
    const sized = sizes.length > 1;
    const baseName = sized ? `${s.name}.${width}x${height}` : s.name;
    const gpuFile = `${baseName}.gpuijs.png`;
    const webFile = `${baseName}.web.png`;
    const figure = { caption: `${s.name} — ${s.route} · ${width}×${height} · gpuijs | web | diff`, gpu: gpuFile, web: webFile } as { caption: string; gpu: string; web: string; diff?: string; ae?: number };
    figures.push(figure);
    for (const [side, open] of [
      ['gpuijs', () => gpuijs(s.route, width, height)],
      ['web', () => chrome(base + s.route, width, height)],
    ] as const) {
      const file = path.join(out, `${baseName}.${side}.png`);
      const error = await open().then((t) => capture(t, s, file, width, height), (e: Error) => e.message);
      console.log(`${baseName} ${side}: ${error ?? 'ok'}`);
      if (error) failures.push(`${baseName} ${side}: ${error}`);
    }
    try {
      const gpuImg = decodePng(new Uint8Array(readFileSync(path.join(out, gpuFile))));
      const webImg = decodePng(new Uint8Array(readFileSync(path.join(out, webFile))));
      const { aeNormalized, diff } = pixelDiff(webImg, gpuImg);
      const diffFile = `${baseName}.diff.png`;
      await Bun.write(path.join(out, diffFile), encodePng(diff));
      figure.diff = diffFile;
      figure.ae = aeNormalized;
      console.log(`${baseName} diff: ${(aeNormalized * 100).toFixed(2)}% normalized AE`);
    } catch (e) {
      failures.push(`${baseName} diff: ${(e as Error).message}`);
    }
  }
}
web.kill();

await Bun.write(
  path.join(out, 'index.html'),
  `<!doctype html><meta charset="utf-8"><title>gpuijs vs web</title>
<style>body{font:14px system-ui;margin:16px;background:#888}figure{margin:0 0 24px}div{display:flex;gap:8px}img{width:33%;min-width:0}</style>
${figures.map((f) => `<figure><figcaption>${f.caption}${f.ae == null ? '' : ` · ${(f.ae * 100).toFixed(2)}% AE`}</figcaption><div><img src="${f.gpu}"><img src="${f.web}">${f.diff ? `<img src="${f.diff}">` : ''}</div></figure>`).join('\n')}`
);
console.log(`\n${count} scenarios, ${failures.length} failures → ${path.relative(process.cwd(), out)}/index.html`);
for (const f of failures) console.log(`  ${f}`);
