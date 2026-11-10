// Host -> JS: NDJSON over the Unix socket in GPUIJS_SOCKET. JS -> host: frames (commits in
// binary, see wire.js; the rest JSON) written with blocking writes to the pipe in GPUIJS_IN, so
// every message is out before JS blocks waiting for a layout answer on the pipe in GPUIJS_SYNC
// (see `waitForHost`). stdout stays free for console.log.
// The real `process`, whatever an app does to the global one (see renderer.js).
import process from "node:process";
import net from "node:net";
import { openSync, readSync, writeSync } from "node:fs";
import { encodeCommit } from "./wire.js";

let answers = null;
let chunk = null;

export function connect(onMessage) {
  const path = process.env.GPUIJS_SOCKET;
  if (!path) throw new Error("gpuijs: GPUIJS_SOCKET is not set; launch this bundle through the gpuijs host");

  const socket = net.connect(path);
  socket.setEncoding("utf8");
  let buf = "";
  socket.on("data", (chunk) => {
    buf += chunk;
    const end = buf.lastIndexOf("\n");
    if (end < 0) return;
    const lines = buf.slice(0, end).split("\n");
    buf = buf.slice(end + 1);
    for (const msg of coalesce(lines.filter(Boolean).map((line) => JSON.parse(line)))) onMessage(msg);
  });
  // The host owns our lifetime: when its window closes, the socket closes.
  socket.on("close", () => process.exit(0));
  socket.on("error", (err) => {
    console.error("[gpuijs] socket error:", err);
    process.exit(1);
  });
  const out = openSync(process.env.GPUIJS_IN, "w");
  return (msg) => {
    const bytes = msg.t === "commit" ? encodeCommit(msg.ops, HEAD) : msg.t === "pixels" ? pixels(msg) : json(msg);
    // Frame: a u8 kind (0 JSON, 1 binary commit, 2 canvas pixels) and the u32 length of what follows.
    bytes[0] = msg.t === "commit" ? 1 : msg.t === "pixels" ? 2 : 0;
    new DataView(bytes.buffer, bytes.byteOffset).setUint32(1, bytes.length - HEAD, true);
    for (let at = 0; at < bytes.length; ) at += writeSync(out, bytes, at);
  };
}

// Pointer moves and wheel steps that queued up while JS was busy, as a browser coalesces them
// for its next frame: a move only its last (an editor's scrollbar drag redraws on each), wheel
// steps summed. One merges into the next of the same event to the same box when no other input
// came between; what isn't input (the scroll offsets and frames the host reports while JS scrolls
// a box) can. Of the host's notices that rects changed, the last is enough. A benchmark driver's
// settle checks go last (they ask for a reply once JS is done).
const NOT_INPUT = new Set(["frame", "scroll", "resize", "rects"]);
export function coalesce(msgs) {
  const out = [];
  const settles = [];
  // The kind of the last mergeable input and where it is in `out`.
  let open = null;
  for (const msg of msgs) {
    if (msg.type === "benchSettle") {
      settles.push(msg);
      continue;
    }
    // One read gets every changed rect: the last notice is enough.
    if (msg.type === "rects") {
      const before = out.findLastIndex((m) => m?.type === "rects");
      if (before >= 0) out[before] = null;
    }
    const kind = mergeable(msg);
    if (!kind) {
      if (!(msg.t === "event" && NOT_INPUT.has(msg.type))) open = null;
      out.push(msg);
      continue;
    }
    let next = msg;
    if (open?.kind === kind) {
      const last = out[open.at];
      out[open.at] = null;
      if (msg.type === "wheel") next = { ...msg, deltaX: last.deltaX + msg.deltaX, deltaY: last.deltaY + msg.deltaY };
    }
    open = { kind, at: out.length };
    out.push(next);
  }
  return out.filter(Boolean).concat(settles);
}

// What a message merges with (see `coalesce`), or null when it doesn't.
function mergeable(msg) {
  if (msg.t !== "event") return null;
  if (msg.type === "mousemove") return `move ${msg.id} ${msg.target}`;
  if (msg.type === "wheel") return `wheel ${msg.id} ${msg.deltaMode}`;
  if (msg.type === "document" && !/up|down|click/.test(msg.events)) return `document ${msg.events} ${msg.target}`;
  return null;
}

const HEAD = 5;
function json(msg) {
  const body = Buffer.from(JSON.stringify(msg));
  const frame = Buffer.allocUnsafe(HEAD + body.length);
  body.copy(frame, HEAD);
  return frame;
}

// A canvas's id, width and height as u32s, then its RGBA rows (`decode_pixels` in src/protocol.rs).
function pixels({ id, width, height, data }) {
  const frame = Buffer.allocUnsafe(HEAD + 12 + data.length);
  frame.writeUInt32LE(id, HEAD);
  frame.writeUInt32LE(width, HEAD + 4);
  frame.writeUInt32LE(height, HEAD + 8);
  frame.set(data, HEAD + 12);
  return frame;
}

/** Blocks until the host writes one line to the answer pipe; parsed. */
export function waitForHost() {
  answers ??= openSync(process.env.GPUIJS_SYNC, "r");
  const chunks = [];
  chunk ??= Buffer.allocUnsafe(64 * 1024);
  for (;;) {
    const n = readSync(answers, chunk, 0, chunk.length, null);
    const end = chunk.subarray(0, n).indexOf(10);
    // The host answers once per request, so a line never runs into the next one.
    chunks.push(Buffer.from(chunk.subarray(0, end < 0 ? n : end)));
    if (end >= 0 || n === 0) return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  }
}
