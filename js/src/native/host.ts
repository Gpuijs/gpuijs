import type { ReactNode } from "react";
import type { AppFrame, WindowOptions } from "../protocol/messages.ts";

export interface WindowRef {
  id: number;
}

/** Runtime services the native shell uses to communicate with the host and render windows. */
export interface ShellHost {
  start(options?: WindowOptions, id?: number): void;
  connect(): void;
  started(): boolean;
  windowStarted(id: number): boolean;
  scopedWindow(): number | null;
  send(message: AppFrame): void;
  render(element: ReactNode, window?: WindowRef | null): void;
}
