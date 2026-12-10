import { sendToHost, waitForHost } from "../protocol/transport.ts";

const answers = new Map<string, boolean>();

export function cssSupports(query: string, ...args: [value?: string]): boolean {
  if (arguments.length === 0) throw new TypeError("CSS.supports requires an argument");
  if (!process.env.GPUIJS_CSS_SUPPORTS || !process.env.GPUIJS_SYNC) return false;
  const text = String(query);
  const value = args.length ? String(args[0]) : undefined;
  const key = JSON.stringify([text, value]);
  const cached = answers.get(key);
  if (cached !== undefined) return cached;
  sendToHost({ t: "supports", query: text, value, window: 0 });
  const supported = waitForHost<boolean>();
  if (answers.size >= 256) answers.clear();
  answers.set(key, supported);
  return supported;
}
