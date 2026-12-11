// React prop -> wire event name. Functions stay in JS; the host only learns which events to report.
const EVENTS: Record<string, string> = {
  onClick: "click",
  onAuxClick: "auxclick",
  onMouseDown: "mousedown",
  onPointerDown: "mousedown",
  onMouseUp: "mouseup",
  onPointerUp: "mouseup",
  onPointerEnter: "mouseenter",
  onPointerMove: "mousemove",
  onMouseMove: "mousemove",
  onPointerLeave: "mouseleave",
  onMouseEnter: "mouseenter",
  onMouseLeave: "mouseleave",
  onKeyDown: "keydown",
  onCopy: "copy",
  onCut: "cut",
  onPaste: "paste",
  onContextMenu: "contextmenu",
  onDoubleClick: "dblclick",
  onWheel: "wheel",
  onScroll: "scroll",
  onChange: "change",
  onInput: "change",
  onAnimationEnd: "animationend",
  onTransitionEnd: "transitionend",
};
// React's onScroll doesn't bubble (React 17 on), as the DOM's `scroll` on elements doesn't.
const NON_BUBBLING_TYPES = ["mouseenter", "mouseleave", "scroll"];
export const NON_BUBBLING = new Set(NON_BUBBLING_TYPES);
export const HANDLERS: Record<string, string[]> = {};
for (const [prop, wireType] of Object.entries(EVENTS)) {
  const type = /^onPointer(?:Down|Move|Up)$/.test(prop) ? prop.slice(2).toLowerCase() : wireType;
  (HANDLERS[type] ??= []).push(prop);
}
// Capture-phase props make the host report the event too.
for (const [prop, type] of Object.entries(EVENTS)) if (!NON_BUBBLING_TYPES.includes(type)) EVENTS[prop + "Capture"] = type;
// Key-ups are real: the host reports the physical release (see `DOM_EVENTS.keyup`).
EVENTS.onKeyUp = EVENTS.onKeyUpCapture = "keyup";
HANDLERS.keyup = ["onKeyUp"];
// Pointer capture lifecycle events are synthesized in JS (never reported by the host).
HANDLERS.gotpointercapture = ["onGotPointerCapture"];
HANDLERS.lostpointercapture = ["onLostPointerCapture"];
// `keypress` is synthesized from an uncanceled keydown (see renderer-events.ts); React still
// registers it through the host's keydown wire.
EVENTS.onKeyPress = EVENTS.onKeyPressCapture = "keydown";
HANDLERS.keypress = ["onKeyPress"];
export const EVENT_ENTRIES = Object.entries(EVENTS);
// Not reported by the host: synthesized here when a button or Enter submits a form. The
// lowercase spelling is read too: non-React JSX/`h()` props arrive as `onsubmit`, and it
// names the same handler (an `onsubmit = fn` assignment registers a DOM listener instead,
// which `dispatchSubmit`'s DOM dispatch already runs).
HANDLERS.submit = ["onSubmit", "onsubmit"];
// `reset` is synthesized the same way, from a reset button's click or `form.reset()`.
HANDLERS.reset = ["onReset", "onreset"];
// Nor is `invalid`: synthesized by constraint validation, which never runs native code here.
HANDLERS.invalid = ["onInvalid"];
// Editable content's `input` (see editing.ts); a field's onInput comes with its `change`.
HANDLERS.input = ["onInput"];
// HTML5 drag and drop (see dnd.ts): synthesized from pointer events, never reported
// by the host, so these props ask the host only for the pointer events driving them
// (see `wire`) and their handlers run through `fireDrag`.
export const DRAG_HANDLER_PROPS = {
  dragstart: ["onDragStart"],
  drag: ["onDrag"],
  dragend: ["onDragEnd"],
  dragenter: ["onDragEnter"],
  dragover: ["onDragOver"],
  dragleave: ["onDragLeave"],
  drop: ["onDrop"],
};
for (const [type, props] of Object.entries(DRAG_HANDLER_PROPS)) HANDLERS[type] = props;
// The DOM events each host mouse event becomes, in browser order, and whether they bubble.
// They reach listeners added with addEventListener on elements, then `document`.
export const DOM_EVENTS: Record<string, [type: string, bubbles: boolean][]> = {
  mousedown: [["pointerdown", true], ["mousedown", true]],
  mouseup: [["pointerup", true], ["mouseup", true]],
  click: [["click", true]],
  mousemove: [["pointermove", true], ["mousemove", true]],
  mouseenter: [["pointerover", true], ["pointerenter", false], ["mouseover", true], ["mouseenter", false]],
  mouseleave: [["pointerout", true], ["pointerleave", false], ["mouseout", true], ["mouseleave", false]],
  dblclick: [["dblclick", true]],
  contextmenu: [["contextmenu", true]],
  auxclick: [["auxclick", true]],
  wheel: [["wheel", true]],
};
// DOM listener type -> the host event that produces it, so DOM-only listeners get reported too.
export const WIRE_FOR_DOM: Record<string, string> = { keydown: "keydown" };
for (const [wire, types] of Object.entries(DOM_EVENTS)) for (const [type] of types) WIRE_FOR_DOM[type] = wire;
// Fields report these unasked, so they need no wiring. Typing is `input` (a <select> adds `change`):
// Vue's v-model and Solid's onInput listen for it.
// A DOM `keyup` listener asks the host for real key-ups (the host reports them unasked,
// like keydowns, so this wiring only matters for Solid's delegated `$$keyup` handlers).
WIRE_FOR_DOM.keyup = "keyup";
WIRE_FOR_DOM.keypress = "keydown";
// Drag events are synthesized in JS from pointer events (dnd.ts); a listener for one
// asks the host for the pointer event that drives it: presses for a source, moves
// while over a target, the release for the drop.
Object.assign(WIRE_FOR_DOM, { dragstart: "mousedown", drag: "mousemove", dragend: "mouseup", dragenter: "mousemove", dragover: "mousemove", dragleave: "mousemove", drop: "mouseup" });
// The host reports every scroll container's offset as it changes: no wiring.
Object.assign(DOM_EVENTS, {
  animationend: [["animationend", true]],
  transitionend: [["transitionend", true]],
  scroll: [["scroll", false]],
  keydown: [["keydown", true]],
  keyup: [["keyup", true]],
  copy: [["copy", true]],
  cut: [["cut", true]],
  paste: [["paste", true]],
  change: [["input", true]],
  focus: [["focus", false], ["focusin", true]],
  blur: [["blur", false], ["focusout", true]],
});

const EVENT_CONSTRUCTORS: [RegExp, keyof typeof globalThis][] = [
  [/^(?:pointer|gotpointercapture|lostpointercapture)/, "PointerEvent"],
  [/^wheel$/, "WheelEvent"],
  [/^(mouse|click$|dblclick$|auxclick$|contextmenu$)/, "MouseEvent"],
  [/^(drag|drop$)/, "DragEvent"],
  [/^key/, "KeyboardEvent"],
  [/^(focus|blur)/, "FocusEvent"],
  [/^(input|beforeinput)$/, "InputEvent"],
  [/^animation/, "AnimationEvent"],
  [/^transition/, "TransitionEvent"],
  [/^(copy|cut|paste)$/, "ClipboardEvent"],
  [/^composition/, "CompositionEvent"],
  [/^touch/, "TouchEvent"],
];
// In an app env.ts supplies the DOM event classes and their standard defaults; renderer unit tests
// run without it, so plain Events carry the same fields there.
type EventConstructor = new (type: string, init: EventInit & Record<string, unknown>) => Event;

export function makeDomEvent<Fields extends object>(type: string, options: EventInit, fields: Fields): Event & Fields {
  const name = EVENT_CONSTRUCTORS.find(([match]) => match.test(type))?.[1];
  const Ctor = name && globalThis[name];
  return typeof Ctor === "function" && Ctor.prototype instanceof Event ? new (Ctor as EventConstructor)(type, { ...options, ...fields }) as Event & Fields : Object.assign(new Event(type, options), fields);
}
// Media events, which the host reports (see `mediaEvent`); none bubble.
for (const prop of "onDurationChange onLoadedMetadata onLoadedData onCanPlay onCanPlayThrough onPlay onPlaying onPause onTimeUpdate onSeeked onEnded onError onVolumeChange onRateChange".split(" ")) {
  const type = prop.slice(2).toLowerCase();
  HANDLERS[type] = [prop];
  NON_BUBBLING.add(type);
}
for (const type of ["toggle", "cancel", "close", "load"]) {
  HANDLERS[type] = ["on" + type[0].toUpperCase() + type.slice(1)];
  NON_BUBBLING.add(type);
}
// React's onFocus/onBlur bubble (they are focusin/focusout).
HANDLERS.focus = ["onFocus"];
HANDLERS.blur = ["onBlur"];
