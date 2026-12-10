// Host -> JS: NDJSON over the Unix socket in GPUIJS_SOCKET. JS -> host: frames (commits in
// binary, see wire.ts; the rest JSON) written with blocking writes to the pipe in GPUIJS_IN, so
// every message is out before JS blocks waiting for a layout answer on the pipe in GPUIJS_SYNC
// (see `waitForHost`). stdout stays free for console.log.
import net from "node:net";
import { openSync, readSync, writeSync } from "node:fs";
import { encodeCommit } from "./wire.ts";

import type { AppFrame, HostMessage, LayoutAnswer } from "./messages.ts";

let answers: number | null = null;
let output: number | null = null;

export function connect(onMessage: (message: HostMessage) => void): (message: AppFrame) => void {
  const path = process.env.GPUIJS_SOCKET;
  if (!path) throw new Error("gpuijs: GPUIJS_SOCKET is not set; launch this bundle through the gpuijs host");

  const socket = net.connect(path);
  socket.setEncoding("utf8");
  let buf = "";
  socket.on("data", (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i);
      buf = buf.slice(i + 1);
      if (line) onMessage(JSON.parse(line));
    }
  });
  // The host owns our lifetime: when it quits, the socket closes.
  socket.on("close", () => process.exit(0));
  socket.on("error", (err) => {
    console.error("[gpuijs] socket error:", err);
    process.exit(1);
  });
  output ??= openSync(pipePath("GPUIJS_IN"), "w");
  return sendToHost;
}

/** The input pipe also carries requests that don't need a socket or a window. */
export function sendToHost(message: AppFrame) {
  const out = output ??= openSync(pipePath("GPUIJS_IN"), "w");
  const bytes = frame(message);
  for (let at = 0; at < bytes.length; ) at += writeSync(out, bytes, at);
}

/** One app → host frame (exported for the wire-format tests). */
export function frame(msg: AppFrame) {
  const bytes = msg.t === "commit" ? encodeCommit(msg.ops, HEAD) : msg.t === "pixels" ? pixels(msg) : json(msg);
  // Frame: a u8 kind (0 JSON, 1 binary commit, 2 canvas pixels), the u32 length of what
  // follows, then the u32 id of the window the message is for.
  bytes[0] = msg.t === "commit" ? 1 : msg.t === "pixels" ? 2 : 0;
  const head = new DataView(bytes.buffer, bytes.byteOffset);
  head.setUint32(1, bytes.length - HEAD, true);
  head.setUint32(5, msg.window ?? 1, true);
  return bytes;
}

const HEAD = 9;
function json(msg: AppFrame) {
  const body = Buffer.from(JSON.stringify(msg));
  const frame = Buffer.allocUnsafe(HEAD + body.length);
  body.copy(frame, HEAD);
  return frame;
}

// A canvas's id, width and height as u32s, then its RGBA rows (`decode_pixels` in src/protocol.rs).
function pixels({ id, width, height, data }: Extract<AppFrame, { t: "pixels" }>) {
  const frame = Buffer.allocUnsafe(HEAD + 12 + data.length);
  frame.writeUInt32LE(id, HEAD);
  frame.writeUInt32LE(width, HEAD + 4);
  frame.writeUInt32LE(height, HEAD + 8);
  frame.set(data, HEAD + 12);
  return frame;
}

function pipePath(name: "GPUIJS_IN" | "GPUIJS_SYNC") {
  const path = process.env[name];
  if (!path) throw new Error(`gpuijs: ${name} is not set; launch this bundle through the gpuijs host`);
  return path;
}

/** Blocks until the host writes one line to the answer pipe; parsed. */
export function waitForHost<T = LayoutAnswer>(): T {
  answers ??= openSync(pipePath("GPUIJS_SYNC"), "r");
  const chunks = [];
  const chunk = Buffer.alloc(64 * 1024);
  for (;;) {
    const n = readSync(answers, chunk, 0, chunk.length, null);
    const end = chunk.subarray(0, n).indexOf(10);
    // The host answers once per request, so a line never runs into the next one.
    chunks.push(Buffer.from(chunk.subarray(0, end < 0 ? n : end)));
    if (end >= 0 || n === 0) return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  }
}
