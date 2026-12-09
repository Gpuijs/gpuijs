// In-app HTML5 drag and drop, synthesized from the pointer events the host already
// hit-tests and reports: a press on a `draggable` element, held down past a small
// movement threshold, becomes a drag session firing the HTML5 DnD events
// (`dragstart`, `dragenter`, `dragover`, `dragleave`, `drag`, `drop`, `dragend`)
// through the renderer's React + DOM pipelines, with one shared `DataTransfer`.
//
// The renderer resolves each host pointer message to the node under the pointer and
// asks this session about it first: `move`/`up` return true when the message became
// drag events (the ordinary pointer event is then swallowed, as a browser swallows
// `mousemove`/`mouseup`/`click` during a native drag). Drags out to other apps and
// cross-window drags are out of scope (see docs/pages/events.md).
//
// OS file drops ride the same session with `external: true`: the host forwards
// gpui's platform file-drag steps as `filedrop` messages (the renderer routes them
// to `externalEnter`/`externalMove`/`externalExit`/`externalDrop`), and the
// transfer carries the dropped files. There is no in-page source, so no
// `dragstart`/`drag`/`dragend`, and the OS draws the drag cursor itself.
//
// `hooks.fireDrag(type, target, fields)` dispatches one drag event (capture listeners,
// React handlers, then bubbling DOM listeners, as for every other event) and reports
// whether it was canceled. `hooks.sourceOf(target)` finds the draggable source for a
// press target, `hooks.isAlive(node)` whether the host still has the node, and
// `hooks.setCursor(effect)` shows the drag cursor ("copy"/"link"/"move"/"not-allowed").
import { DataTransfer, osFileFromPath } from "./editing.js";

// Presses move a few px before a drag rather than a click/selection starts (browsers
// use ~4-5px): squared, so the check stays cheap.
const START_DISTANCE_SQ = 25;

// The operations an `effectAllowed` permits.
function allowedOps(effectAllowed) {
  switch (effectAllowed) {
    case "copy":
      return ["copy"];
    case "copyLink":
      return ["copy", "link"];
    case "copyMove":
      return ["copy", "move"];
    case "link":
      return ["link"];
    case "linkMove":
      return ["link", "move"];
    case "move":
      return ["move"];
    case "none":
      return [];
    default: // "all" / "uninitialized"
      return ["copy", "link", "move"];
  }
}

export function createDragSession(hooks) {
  let pending = null; // { source, x, y }: pressed on a draggable, threshold not crossed
  let session = null; // { source, dt, current, allowed, effect, requested, mods, x, y }
  // A real drag eats the click that follows its release, as in a browser.
  let suppressClick = false;

  const fieldsOf = (msg, dt, relatedTarget = null, at = null) => ({
    clientX: msg.clientX ?? at?.x ?? 0,
    clientY: msg.clientY ?? at?.y ?? 0,
    ctrlKey: Boolean(msg.ctrlKey),
    metaKey: Boolean(msg.metaKey),
    shiftKey: Boolean(msg.shiftKey),
    altKey: Boolean(msg.altKey),
    dataTransfer: dt,
    relatedTarget,
  });

  // The modifier keys `negotiate` reads.
  const modsOf = (msg) => ({ ctrlKey: Boolean(msg?.ctrlKey), shiftKey: Boolean(msg?.shiftKey) });

  // One drag event. The transfer's mode follows the event, as in the spec: writable
  // while the source fills it (`dragstart`), hidden while moving, readable at `drop`.
  function send(type, target, msg, dt, relatedTarget = null) {
    dt._dragMode(type === "dragstart" ? "readwrite" : type === "drop" ? "readonly" : "protected");
    if (type === "dragenter" || type === "dragover") dt._beginDropEffect();
    const res = hooks.fireDrag(type, target, fieldsOf(msg, dt, relatedTarget, session));
    if ((type === "dragenter" || type === "dragover") && dt._dropEffectTouched && session) session.requested = dt.dropEffect;
    return res;
  }

  // The operation a canceled `dragenter`/`dragover` asks for, negotiated against the
  // source's `effectAllowed`: what the handler set with `dropEffect`, else the modifiers'
  // operation, else the first permitted — "none" when nothing permitted was asked for.
  function negotiate(dt, msg) {
    const allowed = allowedOps(dt.effectAllowed);
    if (session.requested != null) return allowed.includes(session.requested) ? session.requested : "none";
    if (!allowed.length) return "none";
    const want = msg.ctrlKey && msg.shiftKey ? "link" : msg.ctrlKey ? "copy" : msg.shiftKey ? "move" : null;
    if (want && allowed.includes(want)) return want;
    return ["copy", "link", "move"].find((op) => allowed.includes(op)) ?? "none";
  }

  // A drop is allowed where `dragenter` or `dragover` was canceled while over the
  // target — and the negotiated operation is one at all. Eligibility is recomputed
  // from the current move: a `dragover` that completes uncanceled withdraws acceptance
  // granted by an earlier `dragover` on the same target (`over` resets it each move,
  // and a canceled `dragenter` on entry still counts for that entry move only).
  function noteAllowed(dt, msg, res, type) {
    if (type === "dragover") session.allowed = res.defaultPrevented || session.enterAccepted;
    else if (res.defaultPrevented) session.allowed = true;
    session.effect = session.allowed ? negotiate(dt, msg) : "none";
    session.mods = modsOf(msg);
    dt._setDropEffect(session.effect);
  }

  function cursor() {
    // An OS file drag's cursor is the OS's own; the injected sheet is for in-app drags.
    if (session.external) return;
    hooks.setCursor?.(session.allowed && session.effect !== "none" ? session.effect : "not-allowed");
  }

  // The current target, as a move (or the release) puts the pointer over `target`:
  // `dragleave` on the target left and `dragenter` on the one entered when it changes
  // (each bubbling from its target, with the other as `relatedTarget`), then `dragover`
  // on every move, and `drag` on the source.
  function over(target, msg) {
    session.x = msg.clientX ?? session.x ?? 0;
    session.y = msg.clientY ?? session.y ?? 0;
    session.enterAccepted = false;
    // A new move means a new negotiation: drop any operation an earlier move's
    // handlers asked for, so modifiers/acceptance are read from this move alone.
    session.requested = null;
    if (target !== session.current) {
      const prev = session.current;
      session.current = target;
      session.allowed = false;
      session.effect = "none";
      session.dt._setDropEffect("none");
      if (prev && hooks.isAlive(prev)) send("dragleave", prev, msg, session.dt, target);
      if (target && hooks.isAlive(target)) {
        noteAllowed(session.dt, msg, send("dragenter", target, msg, session.dt, prev), "dragenter");
        session.enterAccepted = session.allowed;
      }
    }
    if (target && hooks.isAlive(target)) noteAllowed(session.dt, msg, send("dragover", target, msg, session.dt), "dragover");
    session.enterAccepted = false;
    if (session.source) send("drag", session.source, msg, session.dt);
    cursor();
  }

  // Ends the session: `drop` first where allowed, then `dragend` on the source always,
  // carrying the operation performed ("none" when there was no drop).
  function finish(msg, target, { known = true, bundledClick = false } = {}) {
    const { source, dt } = session;
    // A release with no preceding move over its element (synthetic streams do this):
    // enter and over it first, so its handlers decide the drop as they would have.
    if (known && target && target !== session.current && hooks.isAlive(target)) over(target, msg);
    // A modifier pressed/released since the last move renegotiated nothing (no move
    // fired `dragenter`/`dragover`): re-run the negotiation with the release's keys
    // when they differ from the last negotiated ones, so the drop and `dragend`
    // report the operation for the key state at release (their event fields already
    // carry the release message's modifiers). Acceptance is unchanged — only a
    // canceled `dragenter`/`dragover` grants it. (An `over` just above already
    // negotiated with these keys, so `mods` then matches and this does not re-run.)
    const mods = modsOf(msg);
    if (session.allowed && (!session.mods || session.mods.ctrlKey !== mods.ctrlKey || session.mods.shiftKey !== mods.shiftKey)) {
      session.effect = negotiate(dt, msg);
      session.mods = mods;
      dt._setDropEffect(session.effect);
    }
    const dropped = Boolean(session.allowed && session.effect !== "none" && session.current && hooks.isAlive(session.current));
    let result = dropped ? session.effect : "none";
    if (dropped) {
      dt._setDropEffect(result);
      // The negotiated effect is what the `drop` handler sees; a drop nobody
      // canceled performed no operation, so `dragend` must say "none" (a source
      // acting on the negotiated effect would lose its original). There is no
      // default drop action here to apply instead.
      if (!send("drop", session.current, msg, dt).defaultPrevented) result = "none";
    }
    session = null;
    dt._setDropEffect(result);
    dt._dragMode("protected");
    hooks.setCursor?.(null);
    if (source) {
      // A release the host bundled with its click already swallowed that click; an
      // element release is followed by a separate click message, suppressed below.
      // (An OS drop has no source and the host sends no click after it.)
      suppressClick = !bundledClick;
      hooks.fireDrag("dragend", source, fieldsOf(msg, dt));
    }
    return true;
  }

  return {
    /** Whether a press is pending or a drag is running (moves/releases belong to it). */
    interested: () => Boolean(pending || session),
    active: () => Boolean(session),
    /** Any press: a click suppressed for a finished drag belongs to that press only. */
    notePress() {
      suppressClick = false;
    },
    /** After an uncanceled `mousedown`: remember a possible drag (see `move`). */
    begin(target, msg) {
      suppressClick = false;
      if (session || pending || !target || !hooks.isAlive(target)) return false;
      const source = hooks.sourceOf(target);
      if (!source) return false;
      pending = { source, x: msg.clientX ?? 0, y: msg.clientY ?? 0 };
      return true;
    },
    /** A move over `target`: true when it became drag events rather than a `mousemove`. */
    move(target, msg) {
      if (session) {
        over(target ?? session.current, msg);
        return true;
      }
      if (!pending) return false;
      const dx = (msg.clientX ?? pending.x) - pending.x;
      const dy = (msg.clientY ?? pending.y) - pending.y;
      if (dx * dx + dy * dy <= START_DISTANCE_SQ) return false;
      if (!hooks.isAlive(pending.source)) {
        pending = null;
        return false;
      }
      const dt = new DataTransfer();
      session = { source: pending.source, dt, current: null, allowed: false, effect: "none", requested: null, mods: null, enterAccepted: false, x: pending.x, y: pending.y };
      pending = null;
      // Canceling `dragstart` aborts the session outright: no dragend, and the rest of
      // the press (release, click) goes to the page as ordinary pointer events again.
      if (send("dragstart", session.source, msg, dt).defaultPrevented) {
        session = null;
        return true;
      }
      over(target, msg);
      return true;
    },
    /** A release: true when it ended a drag (see `finish`), false for an ordinary one. */
    up(target, msg, opts) {
      // Released before the threshold: an ordinary press, its mouseup/click untouched.
      if (pending) {
        pending = null;
        return false;
      }
      if (!session) return false;
      return finish(msg, target, opts);
    },
    /** Escape: cancel a running drag (`dragend` still fires); a pending one just lapses. */
    escape(msg) {
      if (!session) {
        pending = null;
        return false;
      }
      const { source, dt, x, y } = session;
      session = null;
      pending = null;
      dt._setDropEffect("none");
      hooks.setCursor?.(null);
      if (source) {
        suppressClick = true;
        hooks.fireDrag("dragend", source, fieldsOf(msg, dt, null, { x, y }));
      }
      return true;
    },
    /** The click after a real drag must not fire: consumes the suppression, once. */
    takeSuppressClick() {
      const take = suppressClick;
      suppressClick = false;
      return take;
    },
    /** An OS file drag entered the window over `target` carrying `paths`. */
    externalEnter(target, msg, paths) {
      const files = (paths ?? []).map(osFileFromPath);
      if (session && !session.external) {
        pending = null;
        session = null;
        suppressClick = false;
        hooks.setCursor?.(null);
      }
      if (session?.external) {
        session.dt._setFiles(files);
        over(target ?? session.current, msg);
        return true;
      }
      if (!target || !hooks.isAlive(target)) return false;
      const dt = new DataTransfer();
      dt._setFiles(files);
      session = { source: null, external: true, dt, current: null, allowed: false, effect: "none", requested: null, mods: null, enterAccepted: false, x: msg.clientX ?? 0, y: msg.clientY ?? 0 };
      pending = null;
      suppressClick = false;
      over(target, msg);
      return true;
    },
    /** An OS file drag moved over `target`: false when no external drag is running. */
    externalMove(target, msg) {
      if (!session?.external) return false;
      over(target ?? session.current, msg);
      return true;
    },
    /** An OS file drag left the window: `dragleave` on the last target, no `dragend`. */
    externalExit(msg) {
      if (!session?.external) return false;
      const { dt, current, x, y } = session;
      session = null;
      pending = null;
      dt._setDropEffect("none");
      dt._dragMode("protected");
      hooks.setCursor?.(null);
      if (current && hooks.isAlive(current)) hooks.fireDrag("dragleave", current, fieldsOf(msg, dt, null, { x, y }));
      return true;
    },
    /** An OS file drag was released over `target` (see `finish` for the negotiation). */
    externalDrop(target, msg) {
      if (!session?.external && session) return false;
      if (!session) this.externalEnter(target, msg, msg.paths);
      if (!session?.external) return false;
      return finish(msg, target, { known: true, bundledClick: true });
    },
    /** The window went away mid-drag: forget the session without firing into it. */
    reset() {
      pending = null;
      session = null;
      suppressClick = false;
      hooks.setCursor?.(null);
    },
  };
}
