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
| `onDoubleClick` | The primary button is clicked twice in quick succession |
| `onWheel` | The wheel or trackpad scrolls over the element |
| `onKeyDown` | A key is pressed while the element, or something inside it, has focus |
| `onKeyUp` | Right after `onKeyDown`, not when the key is released |
| `onKeyPress` | In a text field with key listeners, a key that types a character, after `onKeyDown` |
| `onChange`, `onInput` | A text field's value changes, a checkbox or radio toggles, or a `<select>` option is picked |
| `onFocus`, `onBlur` | The element or a descendant gains or loses focus (these bubble, as React's do) |
| `onSubmit` | A form is submitted by a submit button or Enter in a text field |

Every bubbling event also has a capture form: `onClickCapture`, `onPointerDownCapture`, `onKeyDownCapture` and so on.

The `Mouse` and `Pointer` names map to the same host events. The pointer is always a mouse (`pointerType: "mouse"`, `isPrimary: true`).

### Not supported yet

`onDrag*`, `onDrop`, `onTouch*`, `onCopy`/`onPaste` and `onAnimationEnd`/`onTransitionEnd` never fire. `onScroll` fires once per frame that scrolled (see [Layout: scrolling](layout.html#scrolling)).

## The event object

React handlers get a lightweight synthetic event:

| Field | Value |
| --- | --- |
| `type` | The event name (`click`, `keydown`, ...) |
| `target`, `currentTarget` | Host nodes |
| `clientX`, `clientY` | Pointer position in window coordinates |
| `pageX`, `pageY` | The same as `clientX`/`clientY` on React events |
| `key` | For `keydown`: the DOM `KeyboardEvent.key` (`"Enter"`, `"Escape"`, `"a"`, ...) |
| `deltaX`, `deltaY`, `deltaMode` | For `wheel`: how far it scrolls, in pixels (`deltaMode` `0`) or lines (`1`). Positive `deltaY` scrolls down |
| `ctrlKey`, `metaKey`, `shiftKey`, `altKey` | Modifier state |
| `button` | Always `0` |
| `pointerType` | Always `"mouse"` |
| `defaultPrevented`, `preventDefault()`, `isDefaultPrevented()` | Cancel the default action (see below) |
| `stopPropagation()`, `isPropagationStopped()` | Stop the event in its current phase |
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
| wheel | `wheel`, then `mousewheel` (the legacy name, which CodeMirror 5 listens for) |
| enter | `pointerover`, `pointerenter`, `mouseover`, `mouseenter` |
| leave | `pointerout`, `pointerleave`, `mouseout`, `mouseleave` |
| key press | `keydown`, `keypress` for a key typing into a field with key listeners, then `keyup` right after |
| text edit | `input` (plus `change` for a `<select>`) |
| checkbox or radio toggle | `input`, `change` |
| focus, blur | `focus` and `focusin`, `blur` and `focusout` |

DOM events have `clientX`/`clientY`, `pageX`/`pageY` (relative to `<body>`, so they follow page scrolling), `button`, `buttons`, `pointerType`, `isPrimary` and a `composedPath()` that runs from the target up to `document` and `window`.

Adding a DOM listener for one of the pointer types (or `keydown`) on a host node tells the host to start reporting that event for the node, just as a React prop would. Fields report edits and focus changes without being asked. Form submission (a submit button, or Enter in a text field) reaches React's `onSubmit` only; Vue and Solid apps handle the button's click or the field's Enter key instead.

A `wheel` or `mousewheel` listener can cancel scrolling, as in Chrome. When a node has one that wasn't added with `{ passive: true }`, the host leaves the scrolling to JavaScript. After the listeners run, the nearest box that can scroll that way scrolls, unless one called `preventDefault()`. Its `scroll` event fires as the next frame begins, once for all the ticks before it, as a browser fires it. That frame shows the new offset together with what the listeners drew for it, so an editor that draws only the lines in view (CodeMirror) never shows blank ones. React's `onWheel` is passive, as in React 17+, and can't cancel.

Pointer moves and wheel ticks that arrive while JavaScript is busy are merged, as a browser merges them per frame. The moves become the last one, and the wheel ticks become one with their deltas added up. A scrollbar drag in a slow editor follows the pointer instead of replaying every move.

### Pointer capture

`el.setPointerCapture()`, `releasePointerCapture()` and `hasPointerCapture()` work. While a node holds capture, pointer moves and the release go to it wherever the pointer is, and the release ends the capture. Drag handles, sliders and drawers (vaul) rely on this.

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

A focused **text field** without key listeners of its own keeps most keys to itself (typing, Backspace, Left/Right, Cmd+A/C/V/X, Home/End). It reports `Enter`, `Escape`, `Tab`, `ArrowUp` and `ArrowDown` to its `onKeyDown`, and those bubble. That's enough for cmdk-style list navigation.

A text field with a `keydown` listener (or `onKeyDown`, `onKeyPress`, `onKeyUp`) gets every key first, as in a browser: `keydown`, then `keypress` for a typed character, then `keyup`, all bubbling to `document`. What the key does in the field waits for them: the character goes in, Backspace deletes, the arrows move, unless a listener calls `preventDefault()`. CodeMirror 5 works this way (its shortcuts, undo, and closing brackets as you type them). Cmd+C, Cmd+V and Cmd+X act at once and aren't reported. An input method's composition (accents, CJK) also goes in at once.

Named keys use DOM names: `Escape`, `Enter`, `Tab`, `Backspace`, `Delete`, `" "` (space), `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Home`, `End`, `PageUp` and `PageDown`. Other keys report the character typed.

> [!TIP]
> For shortcuts that should show in the menu bar, use a menu item's `accelerator` instead. See [Menus](menus.html#accelerators).

## Focus

Text fields take focus when clicked. A press anywhere else takes focus away, unless a `mousedown` listener calls `preventDefault()`, as in a browser (CodeMirror keeps its hidden field focused that way). Any host node can be focused from JavaScript with `el.focus()`, and `document.activeElement` (or [`activeElement()`](api.html#activeelement)) reports it. When focus changes, `onBlur` fires on the old element and `onFocus` on the new one.

The host matches `:focus`, `:focus-within` and `:focus-visible`. `:focus-visible` matches for text fields, and for other elements after keyboard use, as browsers decide.

> [!NOTE]
> Tab doesn't move focus between elements yet, and clicking a button doesn't focus it.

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
