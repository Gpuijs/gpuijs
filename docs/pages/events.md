# Events

Event handlers work as they do in the browser, with capture and bubbling phases, `stopPropagation()` and `preventDefault()`. React event props behave as in react-dom. Vue (`@click`, `v-model`) and Solid (`onClick`, `on:click`) handlers are DOM listeners on host nodes, covered under [DOM listeners](#dom-listeners). The host only reports the events your app listens for, so a node without handlers costs nothing per pointer move.

## React event props

| Prop | Fires when |
| --- | --- |
| `onClick` | The primary button is pressed and released on the element |
| `onMouseDown`, `onPointerDown` | The primary button is pressed |
| `onMouseUp`, `onPointerUp` | The primary button is released |
| `onMouseMove`, `onPointerMove` | The pointer moves over the element |
| `onMouseEnter`, `onPointerEnter` | The pointer enters the element (doesn't bubble) |
| `onMouseLeave`, `onPointerLeave` | The pointer leaves the element (doesn't bubble) |
| `onContextMenu` | The right mouse button is pressed |
| `onDragStart` | A drag of a `draggable` element starts (past a few px of movement with the button held); canceling it aborts the drag |
| `onDragEnter`, `onDragOver`, `onDragLeave` | The pointer enters, moves over, or leaves an element during a drag; canceling enter/over is what allows a drop there |
| `onDrag` | The pointer moves during a drag (on the source) |
| `onDrop` | The button is released over an element whose `dragenter`/`dragover` was canceled |
| `onDragEnd` | The drag ends, on the source — after a drop, a missed drop, or Escape |
| `onKeyDown` | A key is pressed while the element, or something inside it, has focus |
| `onChange`, `onInput` | A text field's value changes, a checkbox or radio toggles, or a `<select>` option is picked |
| `onFocus`, `onBlur` | The element or a descendant gains or loses focus (these bubble, as React's do) |
| `onSubmit` | A form is submitted by a submit button or Enter in a text field |
| `onAnimationEnd` | A CSS `@keyframes` animation finishes (not `infinite` ones); carries `animationName` and `elapsedTime` |
| `onTransitionEnd` | A CSS transition finishes, one event per property in `transition-property`; carries `propertyName` and `elapsedTime` |

Every bubbling event also has a capture form: `onClickCapture`, `onPointerDownCapture`, `onKeyDownCapture` and so on.

The `Mouse` and `Pointer` names map to the same host events. The pointer is always a mouse (`pointerType: "mouse"`, `isPrimary: true`).

### Not supported yet

`onKeyPress` and `onTouch*` never fire. (In-app HTML5 drag and drop does fire — see [Drag and drop](#drag-and-drop).)

`onScroll` fires when the host scrolls a container, and `scrollTop`/`scrollLeft` read the current offset. `onWheel` is cancelable, as in a browser: a handler that calls `preventDefault()` (React or DOM, capture or bubble) stops the host's scrolling for that event, so a chart or map can zoom and pan itself instead. The host still applies its scroll first and undoes exactly that delta when JS answers canceled — before the frame presents — so canceling is per event; a handler that also scrolls the same container programmatically in the same dispatch has that movement undone with it. With no `wheel` listener anywhere, scrolling is immediate and never waits for an answer. `onKeyUp` fires on the physical release of the key: holding a key sends repeated `keydown`s (with `repeat: true`) and no `keyup` until the release.

## The event object

React handlers get a lightweight synthetic event:

| Field | Value |
| --- | --- |
| `type` | The event name (`click`, `keydown`, ...) |
| `target`, `currentTarget` | Host nodes |
| `clientX`, `clientY` | Pointer position in window coordinates |
| `pageX`, `pageY` | The same as `clientX`/`clientY` on React events |
| `key` | For `keydown`/`keyup`: the DOM `KeyboardEvent.key` (`"Enter"`, `"Escape"`, `"a"`, ...) |
| `repeat` | For `keydown`: whether this press is an auto-repeat of a key already held |
| `ctrlKey`, `metaKey`, `shiftKey`, `altKey` | Modifier state |
| `button` | Always `0` |
| `pointerType` | Always `"mouse"` |
| `defaultPrevented`, `preventDefault()`, `isDefaultPrevented()` | Cancel the default action (see below) |
| `stopPropagation()`, `isPropagationStopped()` | Stop the event in its current phase |
| `dataTransfer` | For drag events: the session's `DataTransfer` (see [Drag and drop](#drag-and-drop)) |
| `relatedTarget` | For `dragenter`/`dragleave`: the element entered from / left to |
| `nativeEvent` | The event itself |
| `persist()` | Does nothing, as in React 17+ |

For `onChange`, read the new value from `e.target.value` or `e.target.checked`.

## Propagation order

For a click, gpuijs follows the browser's order:

1. `document` listeners added with `{ capture: true }`.
2. React capture handlers (`onClickCapture`), from the root down to the target.
3. React bubble handlers (`onClick`), from the target up to the root.
4. DOM listeners (Vue and Solid handlers, and `addEventListener`) on the target and its ancestors, then on `document`, then on `window`.
5. The default action, unless something called `preventDefault()`.

All of this runs before any effect that React schedules for the event. This matters for libraries like Radix, which register "click outside" listeners in an effect after opening.

React events bubble through the **component** tree. A portal's events bubble to the component that rendered the portal.

## DOM listeners

`addEventListener` works on host nodes, `document` and `window`, and it's how Vue and Solid attach their handlers. For each host event, gpuijs dispatches the matching DOM events in browser order:

| Host event | DOM events dispatched |
| --- | --- |
| press | `pointerdown`, `mousedown` |
| release | `pointerup`, `mouseup` |
| click | `click` |
| move | `pointermove`, `mousemove` |
| enter | `pointerover`, `pointerenter`, `mouseover`, `mouseenter` |
| leave | `pointerout`, `pointerleave`, `mouseout`, `mouseleave` |
| key press | `keydown` |
| key release | `keyup` |
| text edit | `input` (plus `change` for a `<select>`) |
| checkbox or radio toggle | `input`, `change` |
| focus, blur | `focus` and `focusin`, `blur` and `focusout` |

Pointer and mouse events are `PointerEvent`/`MouseEvent` instances with `clientX`/`clientY`, `pageX`/`pageY` (relative to `<body>`, so they follow page scrolling), screen/movement coordinates, `button`, `buttons`, modifier keys, `detail`, `pointerType`, `pointerId`, pressure and `isPrimary`. Keyboard events are `KeyboardEvent` instances with `key`, modifiers, `code`, legacy `keyCode`/`which` and `getModifierState()`. Events have a `composedPath()` that runs from the target up to `document` and `window`.

Adding a DOM listener for one of the pointer types (or `keydown`) on a host node tells the host to start reporting that event for the node, just as a React prop would. Fields report edits and focus changes without being asked. Form submission (a submit button, or Enter in a text field) dispatches a `submit` event every framework hears: Vue's `@submit` and Solid's `onSubmit` as DOM/delegated handlers, then React's `onSubmit`.

### Pointer capture

`el.setPointerCapture(pointerId)`, `releasePointerCapture(pointerId)` and `hasPointerCapture(pointerId)` work. While a node holds capture, pointer moves and the release go to it wherever the pointer is, and the activation click of that release targets the capturing node even when capture was explicitly released during `pointerup` (including the `dblclick` of a captured second click). `hasPointerCapture()` changes immediately; `gotpointercapture` and `lostpointercapture` are dispatched when the pending capture change is processed before the next pointer event. Capture moves pointer boundary events (`pointerover`/`pointerout` and their mouse/enter/leave counterparts) to the capture target, suppresses physical hover transitions while captured, and restores the boundary at the physical target after release. Capture ends after explicit release, the final pointer release, or removal of the capturing node; removal defers `lostpointercapture` to `document` before the next pointer event. Capture requires the active mouse pointer (`1` today) and a connected element, and setting it without a pressed button has no effect, as in a browser. Drag handles, sliders and drawers (vaul) rely on this.

### Drag and drop

In-app HTML5 drag and drop works for elements with `draggable` (`draggable={true}`, `draggable="true"`, or `el.draggable = true`; the innermost draggable ancestor of the pressed element is the source, unless the press started in a text field, which keeps it). Pressing one and moving a few px with the button held fires `dragstart` on the source with a fresh `DataTransfer` to fill (`e.dataTransfer.setData("text/plain", id)`); canceling `dragstart` — or the `mousedown` — aborts the drag and the press stays ordinary.

While dragging, `dragenter`/`dragleave` fire as the element under the pointer changes (each bubbling from its target, with the other as `relatedTarget`), `dragover` fires on every move over the current element, and `drag` fires on the source. **A drop only happens where `dragenter` or `dragover` was canceled** (`e.preventDefault()`); releasing anywhere else fires no `drop`. `dragend` always fires on the source when the session ends, with `dataTransfer.dropEffect` set to the operation performed (`"copy"`/`"link"`/`"move"`, or `"none"` when there was no drop). Escape cancels a running drag the same way (a `keydown` to the page is not delivered for it, and the release's click is suppressed). During a drag the ordinary `mousemove`/`mouseup` do not fire, and no `click` follows the release.

`DataTransfer` follows the browser modes: `setData` works in `dragstart`; during `dragenter`/`dragover`/`dragleave` the data is protected — `types` and `items` (the string items set) are visible but `getData` returns `""`; in `drop` it reads back. `effectAllowed` (set by the source in `dragstart`) and the `dropEffect` a target sets while handling `dragover` negotiate per spec: a requested operation the source did not allow performs no drop, and with no requested operation the modifiers (Ctrl/Shift) or the allowed set decide. The cursor follows the result — copy, alias (link), grabbing (move: GPUI has no move cursor), and not-allowed where no drop is allowed — through an injected `* { cursor: ... !important }` sheet like react-resizable-panels'.

DOM listeners (`addEventListener("dragstart", …)` and friends, as Vue, Solid and SortableJS use) receive the same events, bubbling to `document` and `window`. Pointer-capture libraries (dnd-kit, vaul-style drags) are unaffected: they never set `draggable`.

### Dropping OS files

Dragging files in from the OS file manager (or another app) fires the same `dragenter`/`dragover`/`dragleave`/`drop` sequence as the pointer moves over the window — there is no `dragstart`/`drag`/`dragend`, since the source isn't in the page. The allow-a-drop rule is the same: cancel `dragenter` or `dragover` (`e.preventDefault()`) where a drop should land. Leaving the window fires `dragleave` on the last target and no `drop`.

`dataTransfer.files` carries one `File` per dropped path during the whole drag (so `dragover` handlers can check names and sizes before the drop), `dataTransfer.types` includes `"Files"`, and `dataTransfer.items` has a `kind: "file"` item per file (`getAsFile()`). A `File` reports `name`, `size`, `type` (guessed from the extension) and `lastModified`, and reads lazily from disk — `text()`, `arrayBuffer()`, `stream()` and `slice()` work as usual, without the bytes crossing the host. As a gpuijs extension, `file.path` is the dropped file's source path. The operation is a copy; nothing is moved or deleted. Dropping a directory lists it as an entry whose reads fail.

```tsx
<div
  onDragOver={(e) => e.preventDefault()}
  onDrop={async (e) => {
    for (const f of e.dataTransfer.files) console.log(f.name, await f.text())
  }}
/>
```

Not in v1: dragging out to other apps, custom drag images (no drag preview is rendered; `setDragImage` is accepted and ignored), and cross-window drags (a drag stays in the window it started in; a release delivered to another window never drops, and the next press in the source window abandons the stale session). `<img>` and link default-draggable behavior is not implemented — set `draggable` explicitly.

### Clipboard events

`copy`, `cut` and `paste` fire in native text fields (`<input>`, `<textarea>`) and in `contentEditable` content with their browser semantics, as `ClipboardEvent`s carrying a `clipboardData` DataTransfer:

- In a `paste`, `clipboardData` is pre-filled with the clipboard text and read-only, as in a browser. With no listener — or a listener that does not cancel — the text is inserted. `e.preventDefault()` cancels the insertion.
- In a `copy`/`cut`, `clipboardData` starts empty and writable. With no cancel, the selection is written to the clipboard (and deleted, for a cut). `e.preventDefault()` skips the default; whatever the handler then wrote with `clipboardData.setData("text/plain", ...)` is what reaches the clipboard instead — the standard trick for copying a rewritten selection. Canceling with no `setData` leaves the clipboard untouched.

In editable content a copy can carry `text/html` beside the plain text: copying a selection writes the plain text to the system clipboard, and a paste back inside the app sees the HTML form again while the clipboard still holds that copy. One deliberate difference from a browser: when any field in the window has a clipboard listener, the field's copy/paste/cut is deferred until the event has been dispatched (a frame or so), and the default then applies to the text as it is at that moment — an edit typed in between is not lost. With no clipboard listeners anywhere there is no deferral at all: the default is immediate.

### Events on `document`

Pointer presses, releases, clicks and moves that no element reported still reach `document` and `window`. They're dispatched from the innermost box under the pointer (or `<body>`), so "click outside" detection works.

## Keyboard

Every key press in the window is reported as a `keydown`, whether or not anything is focused:

- If an element JavaScript focused (`el.focus()`) has focus, the event goes to it first and bubbles through its `onKeyDown` handlers, then to `document` and `window`. This is how menus handle Escape and arrow keys.
- Otherwise it goes straight to `document` and `window` listeners. Use this for app-wide shortcuts:

```tsx
useEffect(() => {
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "k" && e.metaKey) setPaletteOpen(true)
  }
  document.addEventListener("keydown", onKey)
  return () => document.removeEventListener("keydown", onKey)
}, [])
```

A focused **text field** keeps most keys to itself (typing, Backspace, Left/Right, Cmd+A/C/V/X, Home/End). It reports `Enter`, `Escape`, `Tab`, `ArrowUp` and `ArrowDown` to its `onKeyDown`, and those bubble. That's enough for cmdk-style list navigation.

Named keys use DOM names: `Escape`, `Enter`, `Tab`, `Backspace`, `Delete`, `" "` (space), `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Home`, `End`, `PageUp` and `PageDown`. Other keys report the character typed.

`keyup` fires when the key is physically released, at the element focused then, with the modifiers held at the release — so a handler measuring how long a key was held, or clearing pressed-key state on release, sees the real timing. A held key auto-repeats as `keydown`s with `repeat: true` and no `keyup` in between. Modifier keys pressed on their own (`Shift`, `Control`, `Alt`, `Meta`) don't fire `keydown`/`keyup` by themselves; they arrive as the modifier flags on other keys' events.

> [!TIP]
> For shortcuts that should show in the menu bar, use a menu item's `accelerator` instead. See [Menus](menus.html#accelerators).

## Focus

Text fields take focus when clicked. Any host node can be focused from JavaScript with `el.focus()`, and `document.activeElement` (or [`activeElement()`](api.html#activeelement)) reports it. When focus changes, `onBlur` fires on the old element and `onFocus` on the new one.

When the focused element leaves the document — removed by the framework or by a script — focus falls back to `<body>`, so keyboard presses never reach the detached element.

The host matches `:focus`, `:focus-within` and `:focus-visible`. `:focus-visible` matches for text fields, and for other elements after keyboard use, as browsers decide.

Tab moves focus as a browser's does: positive `tabindex` first in ascending order, then the interactive elements and `tabindex="0"` ones in tree order, wrapping at the end. `Shift+Tab` walks backwards. Disabled controls, `tabindex="-1"` and hidden subtrees (a closed `<details>` or `<dialog>`, the `hidden` attribute, `display: none`) are skipped, and a modal `<dialog>` traps the cycle inside itself. Hidden subtrees skip everything except a closed `<details>`' first `<summary>` and what's inside it. Focusable also means `contenteditable` editing hosts and a `<details>`' first `<summary>`. Moving focus scrolls the element into view; `el.focus({ preventScroll: true })` opts out.

**Enter or Space presses the focused `<summary>`, `<button>` or — Enter only — link.** Its click handlers run and the click's default actions follow, exactly as a mouse click: a `<summary>` toggles its `<details>`, a submit button submits.

> [!NOTE]
> Clicking a button doesn't focus it.

## Default actions

After the handlers run, unless one called `preventDefault()`:

- **Checkbox or radio clicked:** it toggles and fires `onChange`. A radio unchecks the uncontrolled radios in its `name` group.
- **Label clicked:** it clicks its control (`htmlFor`, or the checkbox, radio or input inside it), or focuses a text field.
- **Submit button clicked**, or **Enter in a text field:** the button's form (its `form` attribute, or its nearest `<form>`) gets `onSubmit`. Buttons default to `type="submit"`, as in HTML. Disabled buttons don't submit.

See [Forms and inputs](forms.html).

## Hover and active styles

`:hover` and `:active` are handled by the host without any JavaScript. Hover styles apply natively as the pointer moves, so they're instant even while JavaScript is busy. `group-hover:` and `.group:hover .x` work. `pointer-events: none` lets presses and hover pass through to what's underneath.

## Cursors

The `cursor` property sets the mouse cursor: `pointer`, `text`, `grab`, `grabbing`, `not-allowed`, `crosshair`, the resize cursors and more. See [CSS support](css.html#interaction).
