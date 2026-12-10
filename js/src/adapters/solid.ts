// `@gpuijs/core/solid`: a Solid app in the window. Import it first, before anything that loads Solid.
import "../env/env.ts";
import type { JSX } from "solid-js";
import { render as mount } from "solid-js/web";
import { Window, bodyForWindow, withWindow } from "./index.ts";
export * from "./index.ts";

/** Renders `() => <App />` into the window; returns a function that unmounts it. */
export function render(code: () => JSX.Element, win?: Window): () => void {
  const target = win ?? Window.getAllWindows()[0] ?? new Window();
  return withWindow(target, () => mount(code, bodyForWindow(target) as unknown as Parameters<typeof mount>[1]));
}
