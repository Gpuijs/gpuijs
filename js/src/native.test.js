import { expect, test } from "bun:test";
import { ClipboardItem, Menu, MenuItem, Window, app, argvUrls, attachHost, clipboard, dialog, hostEvent, wire } from "./native.js";

const sent = [];
const hostCalls = [];
let started = false;
let connects = 0;
attachHost({
  start: () => {
    hostCalls.push("start");
    return (started = true);
  },
  started: () => started,
  connect: () => {
    hostCalls.push("connect");
    return (connects += 1);
  },
  send: (msg) => sent.push(msg),
  render: () => {},
});
const tick = () => new Promise((r) => setTimeout(r, 0));

test("templates become the host's items: roles filled in, menu roles expanded, hidden items left out", () => {
  const menu = Menu.buildFromTemplate([
    { role: "appMenu" },
    { label: "File", submenu: [{ label: "Open…", accelerator: "CmdOrCtrl+O" }, { type: "separator" }, { label: "Secret", visible: false }] },
    { role: "editMenu" },
  ]);
  const items = wire(menu, new Map());
  expect(items.map((i) => i.label)).toEqual(["gpuijs", "File", "Edit"]);
  expect(items[0].submenu.map((i) => i.role ?? i.type)).toEqual(
    ["about", "separator", "services", "separator", "hide", "hideOthers", "unhide", "separator", "quit"],
  );
  expect(items[0].submenu.at(-1)).toMatchObject({ label: "Quit gpuijs", accelerator: "CmdOrCtrl+Q", enabled: true });
  expect(items[1].submenu.map((i) => i.label)).toEqual(["Open…", ""]);
  expect(items[1].submenu[0]).toMatchObject({ type: "normal", accelerator: "CmdOrCtrl+O", submenu: [] });
  expect(items[2].submenu.find((i) => i.role === "selectAll").label).toBe("Select All");
});

test("clicks run `click`; checkboxes toggle and radio items take their group's check", async () => {
  new Window({ titleBarStyle: "hidden" });
  const clicks = [];
  const menu = Menu.buildFromTemplate([
    {
      label: "View",
      submenu: [
        { label: "Grid", type: "checkbox", click: (item) => clicks.push(item.checked) },
        { type: "separator" },
        { label: "Small", type: "radio", checked: true },
        { label: "Large", type: "radio" },
      ],
    },
  ]);
  Menu.setApplicationMenu(menu);
  await tick();
  const [view] = sent.findLast((m) => m.t === "menu").items;
  const [grid, , small, large] = view.submenu;

  hostEvent({ t: "event", type: "menu", item: grid.id });
  expect(clicks).toEqual([true]);
  hostEvent({ t: "event", type: "menu", item: large.id });
  const items = menu.items[0].submenu.items;
  expect([items[2].checked, items[3].checked]).toEqual([false, true]);
  // The change goes back to the host, as Electron's live items do.
  await tick();
  const resent = sent.findLast((m) => m.t === "menu").items[0].submenu;
  expect(resent.map((i) => i.checked)).toEqual([true, false, false, true]);
  expect(small.id).toBe(resent[2].id);
});

test("dialogs resolve with the host's answer; window state follows its events", async () => {
  const win = Window.getAllWindows()[0];
  const answer = dialog.showOpenDialog(win, { properties: ["openFile", "multiSelections"] });
  const req = sent.at(-1);
  expect(req).toMatchObject({ t: "dialog", kind: "open", options: { properties: ["openFile", "multiSelections"] } });
  hostEvent({ t: "event", type: "dialog", id: 0, req: req.req, canceled: false, filePaths: ["/tmp/a"] });
  expect(await answer).toEqual({ canceled: false, filePaths: ["/tmp/a"] });

  const seen = [];
  for (const name of ["focus", "maximize", "enter-full-screen"]) win.on(name, () => seen.push(name));
  const bounds = { x: 0, y: 0, width: 800, height: 600 };
  hostEvent({ t: "event", type: "window", name: "focus", focused: true, maximized: false, fullScreen: false, bounds });
  hostEvent({ t: "event", type: "window", name: "resize", focused: true, maximized: true, fullScreen: true, bounds });
  expect(seen).toEqual(["focus", "maximize", "enter-full-screen"]);
  expect([win.isFocused(), win.isMaximized(), win.getSize()]).toEqual([true, true, [800, 600]]);
});

test("each Window has its own id, state, methods and close teardown", () => {
  const first = Window.getAllWindows()[0];
  const second = new Window({ width: 480, height: 320 });
  expect(Window.getAllWindows()).toEqual([first, second]);
  expect(Window.fromId(second.id)).toBe(second);

  second.setBounds({ x: 20, y: 30, width: 640, height: 480 });
  second.setAlwaysOnTop(true);
  second.hide();
  expect(sent.at(-3)).toMatchObject({ t: "win", op: "setBounds", window: second.id });
  expect(sent.at(-2)).toMatchObject({ t: "win", op: "setAlwaysOnTop", window: second.id });
  expect(sent.at(-1)).toMatchObject({ t: "win", op: "hide", window: second.id });
  expect([second.getPosition(), second.isAlwaysOnTop(), second.isVisible()]).toEqual([[20, 30], true, false]);

  hostEvent({ t: "event", type: "window", window: second.id, name: "focus", focused: true, maximized: false, fullScreen: false, bounds: second.getBounds() });
  expect(Window.getFocusedWindow()).toBe(second);
  const events = [];
  second.on("close", () => events.push("close"));
  second.on("closed", () => events.push("closed"));
  hostEvent({ t: "event", type: "window", window: second.id, name: "close", focused: false, maximized: false, fullScreen: false, bounds: second.getBounds() });
  expect(events).toEqual(["close", "closed"]);
  expect([second.isDestroyed(), Window.fromId(second.id), Window.getAllWindows()]).toEqual([true, null, [first]]);
});

test("app paths, dock calls and popup coordinates use Electron-shaped arguments", () => {
  app.setName("Fixture");
  app.dock.setBadge("3");
  const bounce = app.dock.bounce("critical");
  app.dock.cancelBounce(bounce);
  Menu.buildFromTemplate([{ label: "Open" }]).popup({ x: 120, y: 80 });

  expect(sent.at(-5)).toMatchObject({ t: "app", op: "setName", arg: "Fixture", window: 0 });
  expect(sent.at(-4)).toMatchObject({ t: "app", op: "setDockBadge", arg: "3", window: 0 });
  expect(sent.at(-3)).toMatchObject({ t: "app", op: "dockBounce", arg: { id: bounce, type: "critical" }, window: 0 });
  expect(sent.at(-2)).toMatchObject({ t: "app", op: "cancelDockBounce", arg: bounce, window: 0 });
  expect(sent.at(-1)).toMatchObject({ t: "popup", x: 120, y: 80, window: Window.getAllWindows()[0].id });
  expect(app.getName()).toBe("Fixture");
  expect(app.getPath("userData")).toContain("Library/Application Support");
  app.setName("gpuijs");
  app.dock.setBadge("");
});

test("clipboard writes and reads text through the host; items keep an HTML form while the text is theirs", async () => {
  const write = clipboard.writeText("hello");
  expect(sent.at(-1)).toMatchObject({ t: "clipboard", op: "write", text: "hello", window: 0 });
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req });
  await expect(write).resolves.toBeUndefined();

  const read = clipboard.readText();
  expect(sent.at(-1)).toMatchObject({ t: "clipboard", op: "read", window: 0 });
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, text: "hello" });
  expect(await read).toBe("hello");

  // Nothing readable on the clipboard reads as empty text, as in a browser.
  const empty = clipboard.readText();
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, text: null });
  expect(await empty).toBe("");

  const item = new ClipboardItem({ "text/plain": new Blob(["plain"], { type: "text/plain" }), "text/html": "<b>plain</b>" });
  expect(item.types).toEqual(["text/plain", "text/html"]);
  const writing = clipboard.write([item]);
  await tick();
  expect(sent.at(-1)).toMatchObject({ t: "clipboard", op: "write", text: "plain", window: 0 });
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req });
  await writing;

  const reading = clipboard.read();
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, text: "plain" });
  const [back] = await reading;
  expect(back).toBeInstanceOf(ClipboardItem);
  expect(back.types).toEqual(["text/plain", "text/html"]);
  expect(await (await back.getType("text/html")).text()).toBe("<b>plain</b>");
  await expect(back.getType("image/png")).rejects.toMatchObject({ name: "NotFoundError" });

  // Once the system text is someone else's, the remembered HTML no longer rides along.
  const reread = clipboard.read();
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, text: "theirs" });
  expect((await reread)[0].types).toEqual(["text/plain"]);

  const failed = clipboard.readText();
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, error: "denied" });
  await expect(failed).rejects.toMatchObject({ name: "NotAllowedError", message: "denied" });
});

test("clipboard.write with only unsupported types rejects without touching the clipboard; a refused host write rejects too", async () => {
  const writesBefore = sent.filter((m) => m.t === "clipboard" && m.op === "write").length;
  const imageOnly = new ClipboardItem({ "image/png": new Blob(["png"], { type: "image/png" }) });
  await expect(clipboard.write([imageOnly])).rejects.toMatchObject({ name: "NotAllowedError" });
  expect(sent.filter((m) => m.t === "clipboard" && m.op === "write").length).toBe(writesBefore);

  // The host answering `error` (e.g. a dropped Wayland write) makes the write reject.
  const refused = clipboard.writeText("hello");
  expect(sent.at(-1)).toMatchObject({ t: "clipboard", op: "write", text: "hello", window: 0 });
  hostEvent({ t: "event", type: "clipboard", req: sent.at(-1).req, error: "writing to the clipboard failed" });
  await expect(refused).rejects.toMatchObject({ name: "NotAllowedError", message: "writing to the clipboard failed" });
});

test("setAsDefaultProtocolClient asks the host to register and resolves from its answer", async () => {
  const registering = app.setAsDefaultProtocolClient("MyApp");
  expect(sent.at(-1)).toMatchObject({ t: "protocol", op: "register", scheme: "MyApp", path: null, args: [], window: 0 });
  expect(sent.at(-1).appName).toEqual(expect.any(String));
  hostEvent({ t: "event", type: "protocol", req: sent.at(-1).req, ok: true });
  await expect(registering).resolves.toBe(true);

  // Electron's executable override rides along; a refused host answer resolves false.
  const refused = app.setAsDefaultProtocolClient("myapp", "/opt/fixture", ["--flag"]);
  expect(sent.at(-1)).toMatchObject({ t: "protocol", scheme: "myapp", path: "/opt/fixture", args: ["--flag"] });
  hostEvent({ t: "event", type: "protocol", req: sent.at(-1).req, ok: false, error: "no xdg-mime" });
  await expect(refused).resolves.toBe(false);
});

test("argv URL scanning picks scheme arguments and leaves bundle paths and flags", () => {
  expect(argvUrls(["/usr/bin/bun", ".gpuijs/app.js", "myapp://open/1", "--flag"])).toEqual(["myapp://open/1"]);
  expect(argvUrls(["myapp:open", "https://example.com/x", "not a url", ""])).toEqual(["myapp:open", "https://example.com/x"]);
  expect(argvUrls()).toEqual([]);
  expect(argvUrls([42, null])).toEqual([]);
});

test("a cold open-url whose listener opens a window connects before that listener runs", async () => {
  // The carried-over macOS cold-link claim, simulated JS-side (the host side
  // is `deferred_bridge_queues_until_the_socket_attaches` in src/render.rs,
  // and `src/main.rs` starts the event loop before JS connects): a URL
  // arrives before any listener exists, and the listener that receives it
  // creates a Window inside the handler. Registering the listener must
  // connect to the host *before* the handler runs — so the window it opens
  // is not what establishes the connection the URL arrived on.
  const callsBefore = hostCalls.length;
  const seen = [];
  hostEvent({ t: "event", type: "open-url", url: "myapp://cold-window" });
  const listener = (event, url) => {
    seen.push(`listener:${url}`);
    const win = new Window({ title: "Cold link" });
    seen.push(`window:${win.id}`);
  };
  app.on("open-url", listener);
  // `newListener` fires before the listener is added: the connect has
  // already happened synchronously, before any flush delivers the URL.
  expect(hostCalls.slice(callsBefore)).toEqual(["connect"]);
  await tick();
  expect(seen).toEqual([`listener:myapp://cold-window`, expect.stringMatching(/^window:\d+$/)]);
  // The window opened inside the handler went through the already-open
  // connection (connect first, then the window's start) — no deadlock, no
  // lost URL.
  expect(hostCalls.slice(callsBefore)).toEqual(["connect", "start"]);
  expect(Window.getAllWindows().length).toBeGreaterThan(0);
  // Restore the no-listener state the next test relies on.
  app.off("open-url", listener);
  expect(app.listenerCount("open-url")).toBe(0);
});

test("open-url host events queue until a listener exists, then flush to it", async () => {
  // No `open-url` listener yet (this suite never adds one earlier).
  hostEvent({ t: "event", type: "open-url", url: "myapp://open/1" });
  hostEvent({ t: "event", type: "open-url", url: "myapp://open/2" });
  const heard = [];
  const connectsBefore = connects;
  app.on("open-url", (event, url) => heard.push([typeof event.preventDefault, url]));
  // Registering the listener connects to the host at once: the host must not
  // wait for a first window that a cold macOS link's listener creates itself.
  expect(connects).toBe(connectsBefore + 1);
  // Flushed on a microtask, once the listener counts.
  await tick();
  expect(heard).toEqual([
    ["function", "myapp://open/1"],
    ["function", "myapp://open/2"],
  ]);
  // With a listener in place, later URLs arrive at once.
  hostEvent({ t: "event", type: "open-url", url: "myapp://open/3" });
  expect(heard.at(-1)).toEqual(["function", "myapp://open/3"]);
});

test("window-all-closed is emitted and quits by default only when unhandled", async () => {
  const { app } = await import("./native.js");
  const before = sent.length;
  hostEvent({ t: "event", type: "app", name: "window-all-closed" });
  expect(sent.at(-1)).toMatchObject({ t: "app", op: "quit", window: 0 });

  const heard = [];
  const listener = () => heard.push("window-all-closed");
  app.on("window-all-closed", listener);
  hostEvent({ t: "event", type: "app", name: "window-all-closed" });
  expect(heard).toEqual(["window-all-closed"]);
  expect(sent.length).toBe(before + 1);
  app.off("window-all-closed", listener);
});
