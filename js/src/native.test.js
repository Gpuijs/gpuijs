import { expect, test } from "bun:test";
import { ClipboardItem, Menu, MenuItem, Window, app, attachHost, clipboard, dialog, hostEvent, wire } from "./native.js";

const sent = [];
let started = false;
attachHost({
  start: () => (started = true),
  started: () => started,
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
  // The host stamps its window on the event; it must not leak into the dialog's answer.
  hostEvent({ t: "event", type: "dialog", id: 0, req: req.req, window: 1, canceled: false, filePaths: ["/tmp/a"] });
  expect(await answer).toEqual({ canceled: false, filePaths: ["/tmp/a"] });

  const seen = [];
  for (const name of ["focus", "maximize", "enter-full-screen"]) win.on(name, () => seen.push(name));
  const bounds = { x: 0, y: 0, width: 800, height: 600 };
  hostEvent({ t: "event", type: "window", name: "focus", focused: true, maximized: false, fullScreen: false, bounds });
  hostEvent({ t: "event", type: "window", name: "resize", focused: true, maximized: true, fullScreen: true, bounds });
  expect(seen).toEqual(["focus", "maximize", "enter-full-screen"]);
  expect([win.isFocused(), win.isMaximized(), win.getSize()]).toEqual([true, true, [800, 600]]);
});

test("dialogs pass Electron's options through verbatim, with or without a window", async () => {
  const win = Window.getAllWindows()[0];

  const opened = dialog.showOpenDialog({
    properties: ["openDirectory"],
    buttonLabel: "Choose",
    defaultPath: "/tmp/picked",
    title: "Pick a folder",
    filters: [{ name: "Markdown", extensions: ["md"] }],
  });
  expect(sent.at(-1)).toMatchObject({
    t: "dialog",
    kind: "open",
    window: 0,
    options: {
      properties: ["openDirectory"],
      buttonLabel: "Choose",
      defaultPath: "/tmp/picked",
      title: "Pick a folder",
      filters: [{ name: "Markdown", extensions: ["md"] }],
    },
  });
  hostEvent({ t: "event", type: "dialog", id: 0, req: sent.at(-1).req, canceled: true, filePaths: [] });
  expect(await opened).toEqual({ canceled: true, filePaths: [] });

  const saved = dialog.showSaveDialog(win, {
    defaultPath: "notes.md",
    buttonLabel: "Save",
    title: "Save note",
    filters: [{ name: "Markdown", extensions: ["md"] }],
  });
  expect(sent.at(-1)).toMatchObject({
    t: "dialog",
    kind: "save",
    window: win.id,
    options: { defaultPath: "notes.md", buttonLabel: "Save", title: "Save note" },
  });
  hostEvent({ t: "event", type: "dialog", id: 0, req: sent.at(-1).req, canceled: false, filePath: "/tmp/notes.md" });
  expect(await saved).toEqual({ canceled: false, filePath: "/tmp/notes.md" });
});

test("showMessageBox carries defaultId/cancelId to the host; showErrorBox is an OK error box", async () => {
  const win = Window.getAllWindows()[0];
  const answer = dialog.showMessageBox(win, {
    type: "warning",
    message: "Delete this note?",
    detail: "You can't undo this.",
    buttons: ["Delete", "Cancel"],
    defaultId: 1,
    cancelId: 1,
    title: "Notes",
  });
  expect(sent.at(-1)).toMatchObject({
    t: "dialog",
    kind: "message",
    window: win.id,
    options: { type: "warning", message: "Delete this note?", buttons: ["Delete", "Cancel"], defaultId: 1, cancelId: 1, title: "Notes" },
  });
  hostEvent({ t: "event", type: "dialog", id: 0, req: sent.at(-1).req, response: 1, checkboxChecked: false });
  expect(await answer).toEqual({ response: 1, checkboxChecked: false });

  const errored = dialog.showErrorBox("Save failed", "The disk is full.");
  expect(sent.at(-1)).toMatchObject({
    t: "dialog",
    kind: "errorbox",
    window: 0,
    options: { title: "Save failed", message: "The disk is full." },
  });
  // Displayed (a window prompt, the macOS alert, or a spawned zenity/kdialog): no `error`, resolves.
  hostEvent({ t: "event", type: "dialog", id: 0, req: sent.at(-1).req, response: 0, checkboxChecked: false });
  expect(await errored).toBeUndefined();

  // Nothing could be shown (windowless Linux/Windows with no zenity/kdialog: the host wrote the
  // error to stderr instead): the reply's `error` rejects, never a silent success.
  const unshown = dialog.showErrorBox("Save failed", "The disk is full.");
  hostEvent({
    t: "event",
    type: "dialog",
    id: 0,
    req: sent.at(-1).req,
    error: "showErrorBox could not be displayed: no open window, and no zenity or kdialog found to show it on; the error was written to stderr instead",
  });
  await expect(unshown).rejects.toThrow("could not be displayed");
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
