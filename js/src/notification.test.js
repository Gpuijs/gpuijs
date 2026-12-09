import { expect, test } from "bun:test";
import { Notification, attachHost, hostEvent } from "./native.js";

const sent = [];
attachHost({
  start: () => {},
  started: () => true,
  send: (msg) => sent.push(msg),
  render: () => {},
});
const tick = () => new Promise((r) => setTimeout(r, 0));

// The host's answer to a `show`, as it arrives on the event socket (dialog pattern).
const shown = (msg, nativeId = 42) =>
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", req: msg.req, nid: msg.nid, nativeId });
const failed = (msg, error = "no session bus") =>
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", req: msg.req, nid: msg.nid, error });

test("permission is always granted and requestPermission resolves it", async () => {
  expect(Notification.permission).toBe("granted");
  expect(await Notification.requestPermission()).toBe("granted");
  const heard = [];
  expect(await Notification.requestPermission((p) => heard.push(p))).toBe("granted");
  expect(heard).toEqual(["granted"]);
});

test("constructing shows through a notification request and fires `show` on the host's answer", async () => {
  const events = [];
  const n = new Notification("Build finished", { body: "3 tests passed", tag: "build", silent: true, data: { id: 7 } });
  expect([n.title, n.body, n.tag, n.silent, n.data]).toEqual(["Build finished", "3 tests passed", "build", true, { id: 7 }]);
  const req = sent.at(-1);
  // `data` stays in JS; the host gets the desktop fields (async shell pattern, like dialog).
  expect(req).toMatchObject({
    t: "notification",
    op: "show",
    appName: "gpuijs",
    title: "Build finished",
    body: "3 tests passed",
    icon: "",
    tag: "build",
    silent: true,
  });
  expect(typeof req.window).toBe("number"); // the focused window, when one is open
  expect(req.data).toBeUndefined();
  n.onclick = () => events.push("onclick");
  n.addEventListener("show", () => events.push("show"));
  n.onshow = () => events.push("onshow");
  shown(req, 101);
  await tick();
  expect(events).toEqual(["show", "onshow"]);
  expect(n._nativeId).toBe(101);
  n.close();
});

test("option defaults and coercion", async () => {
  const n = new Notification(42);
  expect([n.title, n.body, n.icon, n.tag, n.silent, n.data]).toEqual(["42", "", "", "", false, null]);
  expect(sent.at(-1)).toMatchObject({ t: "notification", op: "show", title: "42", body: "", silent: false });
  shown(sent.at(-1));
  await tick();
  n.close();
  expect(() => new Notification()).toThrow(TypeError);
});

test("a failed show fires `error` once and closes the instance", async () => {
  const events = [];
  const n = new Notification("Nope");
  n.addEventListener("error", () => events.push("error"));
  n.addEventListener("close", () => events.push("close"));
  failed(sent.at(-1));
  await tick();
  n.close(); // already finished: no close message, no second event
  expect(events).toEqual(["error"]);
  expect(sent.at(-1)).toMatchObject({ t: "notification", op: "show" });
});

test("close() asks the host to dismiss and fires `close` once, even if the daemon echoes it", async () => {
  const events = [];
  const n = new Notification("Dismiss me");
  const req = sent.at(-1);
  shown(req);
  await tick();
  n.addEventListener("close", () => events.push("close"));
  n.close();
  n.close();
  expect(sent.at(-1)).toMatchObject({ t: "notification", op: "close", nid: n._id });
  // The daemon's NotificationClosed for our CloseNotification arrives after: no double.
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: n._id, name: "close", reason: 3 });
  expect(events).toEqual(["close"]);
});

test("host signals dispatch click (with the action) and close (with the reason); unknown ids are ignored", async () => {
  const events = [];
  const n = new Notification("Click me");
  shown(sent.at(-1));
  await tick();
  n.addEventListener("click", (e) => events.push(["click", e.action]));
  n.addEventListener("close", (e) => events.push(["close", e.reason]));
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: 99999, name: "click" });
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: n._id, name: "click", action: "default" });
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: n._id, name: "close", reason: 2 });
  expect(events).toEqual([
    ["click", "default"],
    ["close", 2],
  ]);
});

test("a new notification with a live tag closes the one it replaces", async () => {
  const events = [];
  const first = new Notification("One", { tag: "chat" });
  shown(sent.at(-1), 201);
  await tick();
  first.addEventListener("close", () => events.push("first-closed"));
  const second = new Notification("Two", { tag: "chat" });
  expect(events).toEqual(["first-closed"]);
  shown(sent.at(-1), 202);
  await tick();
  // The daemon may still report the replaced entry closing; it is already finished.
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: first._id, name: "close", reason: 1 });
  expect(events).toEqual(["first-closed"]);
  second.close();
});

test("reassigning an on* handler replaces it; null clears it", async () => {
  const events = [];
  const n = new Notification("Handlers");
  shown(sent.at(-1));
  await tick();
  n.onclick = () => events.push("first");
  n.onclick = () => events.push("second");
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: n._id, name: "click", action: "default" });
  n.onclick = null;
  hostEvent({ t: "event", id: 0, window: 1, type: "notification", nid: n._id, name: "click", action: "default" });
  expect(events).toEqual(["second"]);
  expect(n.onclick).toBeNull();
  n.close();
});

test("env.js installs Notification as a global", async () => {
  const env = new URL("./env.js", import.meta.url).pathname;
  const p = Bun.spawnSync([
    "bun",
    "-e",
    `await import(${JSON.stringify(env)});
     const heard = [];
     const n = new Notification("Hi", { body: "there" });
     n.onerror = () => heard.push("error");
     await new Promise((r) => setTimeout(r, 20));
     const permission = await Notification.requestPermission();
     console.log(JSON.stringify([
       typeof Notification, Notification.permission, permission,
       n instanceof Notification, n instanceof EventTarget, n.title, heard,
       window.Notification === Notification,
     ]));`,
  ]);
  if (p.exitCode !== 0) throw new Error(p.stderr.toString());
  // No socket in this process: showing fails gracefully with an `error` event.
  expect(JSON.parse(p.stdout.toString())).toEqual([
    "function", "granted", "granted", true, true, "Hi", ["error"], true,
  ]);
});
