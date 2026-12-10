import type { AppFrame } from "../protocol/messages.ts";

export function createRendererFrames(
  send: (frame: AppFrame) => void,
  dispatchSelectionChange = () => { globalThis.document?.dispatchEvent?.(new Event("selectionchange")); },
) {
  // `requestAnimationFrame`: every callback asked for runs as the display's next frame begins (the
  // host says when), with one timestamp, as in a browser; what they change is drawn in the frame
  // after. Timed by JS alone, they drifted against the display and an
  // animation's frames reached the screen unevenly. None run while the window is hidden
  // (minimised, covered, another Space), as browsers pause it in background tabs; they run once
  // it shows again.
  let hidden = false;
  const frameCallbacks = new Map<number, FrameRequestCallback>();
  let nextFrameId = 1;
  let frameAsked = false;
  function scheduleFrame() {
    if (frameAsked || hidden || !frameCallbacks.size) return;
    frameAsked = true;
    send({ t: "frame" });
  }
  function runFrame() {
    frameAsked = false;
    if (hidden) return;
    const now = performance.now();
    const callbacks = [...frameCallbacks.values()];
    frameCallbacks.clear();
    for (const callback of callbacks) {
      // As in a browser, one throwing doesn't stop the rest.
      try {
        callback(now);
      } catch (e) {
        queueMicrotask(() => {
          throw e;
        });
      }
    }
  }
  // The host draws an input's frame as soon as JS is done with it (see `Msg::Settled`): after
  // React's work for the event (microtasks) and anything it set off for "now" (0 ms timers).
  let settling = false;
  function settleSoon() {
    if (settling) return;
    settling = true;
    setTimeout(() => {
      settling = false;
      send({ t: "settled" });
    }, 0);
  }
  // `selectionchange` on `document`, once for any number of caret moves in a task.
  let selectionNotice: ReturnType<typeof setTimeout> | null = null;
  function notifySelection() {
    selectionNotice ??= setTimeout(() => {
      selectionNotice = null;
      dispatchSelectionChange();
    }, 0);
  }
  function setHidden(next: boolean) {
    if (hidden === next) return;
    hidden = next;
    globalThis.document?.dispatchEvent?.(new Event("visibilitychange"));
    scheduleFrame();
  }

  return {
    setHidden,
    runFrame,
    settleSoon,
    notifySelection,
    visibilityState: (): DocumentVisibilityState => hidden ? "hidden" : "visible",
    requestAnimationFrame(callback: FrameRequestCallback) {
      const id = nextFrameId++;
      frameCallbacks.set(id, callback);
      scheduleFrame();
      return id;
    },
    cancelAnimationFrame(id: number) {
      frameCallbacks.delete(id);
    },
    close() {
      frameCallbacks.clear();
      if (selectionNotice !== null) clearTimeout(selectionNotice);
      selectionNotice = null;
    },
  };
}
