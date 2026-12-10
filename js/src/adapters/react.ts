// `@gpuijs/core/react`: a React app in the window, with the `window`/`document` React libraries expect.
// Import it first, before those libraries load.
import "../env/env.ts";
import type { ReactNode } from "react";
import { Window } from "../native/native.ts";
export * from "./index.ts";

/** Renders into `win`, or the app's first `Window` (opening a default one if the app made none). */
export function render(element: ReactNode, win?: Window): void {
  (win ?? Window.getAllWindows()[0] ?? new Window()).render(element);
}
