//! Native text field (`<input>`, and `<textarea>` with wrapped lines), adapted from gpui's
//! `examples/input.rs`.
//!
//! The native side owns the text so typing never waits on JS. Each edit sends `change` with an
//! increasing `seq`; a `value` prop from JS is applied only when it changed and is not older than
//! the last edit we sent, which keeps controlled inputs from losing keystrokes or the cursor.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding, KeyDownEvent,
    KeyUpEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    Refineable, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use serde_json::json;
use unicode_segmentation::*;

use crate::css::cascade::PlaceholderStyle;
use crate::editing::{clamp_offset_to_text, clamp_range_to_text};
use crate::protocol::Props;
use crate::render::Bridge;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
    ]
);

actions!(
    range_input,
    [
        RangeStepBack,
        RangeStepForward,
        RangeHome,
        RangeEnd,
        RangePageBack,
        RangePageForward,
    ]
);

const CONTEXT: &str = "TextInput";
const RANGE_CONTEXT: &str = "RangeInput";

/// Keys for a native `<input type=range>`: arrows step, Home/End jump to the ends, and the
/// page keys step by ten, as browsers' sliders do.
pub fn range_bindings() -> Vec<KeyBinding> {
    let ctx = Some(RANGE_CONTEXT);
    vec![
        KeyBinding::new("left", RangeStepBack, ctx),
        KeyBinding::new("down", RangeStepBack, ctx),
        KeyBinding::new("right", RangeStepForward, ctx),
        KeyBinding::new("up", RangeStepForward, ctx),
        KeyBinding::new("home", RangeHome, ctx),
        KeyBinding::new("end", RangeEnd, ctx),
        KeyBinding::new("pageup", RangePageForward, ctx),
        KeyBinding::new("pagedown", RangePageBack, ctx),
    ]
}

pub fn bindings() -> Vec<KeyBinding> {
    let ctx = Some(CONTEXT);
    vec![
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("cmd-a", SelectAll, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("cmd-v", Paste, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        KeyBinding::new("cmd-c", Copy, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("cmd-x", Cut, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("cmd-z", Undo, ctx),
        KeyBinding::new("ctrl-z", Undo, ctx),
        KeyBinding::new("cmd-shift-z", Redo, ctx),
        KeyBinding::new("ctrl-shift-z", Redo, ctx),
        KeyBinding::new("ctrl-y", Redo, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, ctx),
    ]
}

#[derive(Clone)]
struct EditSnapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

pub struct TextInput {
    id: u64,
    bridge: Bridge,
    props: Props,
    /// Seq of the last `change` sent to JS.
    seq: u64,
    focus_handle: FocusHandle,
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// A `<textarea>`: lines wrap, and Enter and the arrows work across them.
    multiline: bool,
    last_layout: Option<Layout>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    /// `pointer-events: none`, set by the root as it builds the field's box: presses pass through.
    pub inert: Rc<Cell<bool>>,
    /// The `::placeholder` style, set by the root as it builds the field's box.
    pub placeholder_style: Rc<RefCell<Option<PlaceholderStyle>>>,
    /// The `::selection` (text color, background), set likewise.
    pub selection_style: Rc<Cell<Option<(Option<gpui::Hsla>, Option<gpui::Hsla>)>>>,
    /// `field-sizing: content`, set likewise.
    pub grows: Rc<Cell<bool>>,
    /// Set when anything in the page listens for `copy`/`cut`/`paste` (see render): the
    /// clipboard actions then defer their default to JS's answer instead of running at once.
    /// Shared with the root and every other field.
    pub clipboard_listening: Rc<Cell<bool>>,
    /// Answers awaited, by the seq the event carried.
    clipboard_pending: std::collections::HashMap<u64, PendingClipboard>,
    clipboard_seq: u64,
}

/// A clipboard action whose default waits on JS's answer (see `clipboard_listening`): the
/// event went first, this runs only when the answer is not canceled. The operation reads the
/// field's state fresh when it runs — the answer takes milliseconds, so the selection the user
/// sees is the one it applies to.
enum PendingClipboard {
    /// Insert this clipboard text (already newline-flattened for a single-line field).
    Paste { text: String },
    Copy,
    Cut,
}

impl TextInput {
    pub fn new(id: u64, props: Props, multiline: bool, bridge: Bridge, cx: &mut Context<Self>) -> Self {
        TextInput {
            id,
            bridge,
            content: props.value.clone().unwrap_or_default().into(),
            props,
            seq: 0,
            focus_handle: cx.focus_handle(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            multiline,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            inert: Rc::default(),
            placeholder_style: Rc::default(),
            selection_style: Rc::default(),
            grows: Rc::default(),
            clipboard_listening: Rc::default(),
            clipboard_pending: std::collections::HashMap::new(),
            clipboard_seq: 0,
        }
    }

    /// The props this entity was last synced from (see `selection_applies_now` in render.rs).
    pub fn props(&self) -> &Props {
        &self.props
    }

    pub fn set_props(&mut self, props: Props, cx: &mut Context<Self>) {
        if accepts_value(&self.props, &props, self.seq, &self.content) {
            self.content = props.value.clone().unwrap_or_default().into();
            // The selection was made against the old text: clamp it to the new text's length
            // and char boundaries, or painting it could slice a multibyte char mid-way. A
            // collapsed caret stays collapsed (see `clamp_range_to_text`).
            self.selected_range = clamp_range_to_text(&self.content, self.selected_range.clone());
            self.marked_range = None;
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.report_selection();
            cx.notify();
        }
        self.props = props;
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn push_undo(&mut self) {
        let snapshot = self.snapshot();
        if self.undo_stack.last().is_none_or(|last| last.content != snapshot.content) {
            self.undo_stack.push(snapshot);
            if self.undo_stack.len() > 100 {
                self.undo_stack.remove(0);
            }
        }
        self.redo_stack.clear();
    }

    fn apply_snapshot(&mut self, snapshot: EditSnapshot, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        self.selected_range = clamp_range_to_text(&self.content, snapshot.selected_range);
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        self.edited();
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.snapshot();
        if let Some(previous) = self.undo_stack.pop() {
            self.redo_stack.push(current);
            self.apply_snapshot(previous, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.snapshot();
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(current);
            self.apply_snapshot(next, cx);
        }
    }

    fn edited(&mut self) {
        self.seq += 1;
        let range = clamp_range_to_text(&self.content, self.selected_range.clone());
        let direction = if range.is_empty() {
            "none"
        } else if self.selection_reversed {
            "backward"
        } else {
            "forward"
        };
        self.bridge.event(
            self.id,
            "change",
            json!({
                "value": self.content.as_ref(),
                "seq": self.seq,
                "selStart": self.offset_to_utf16(range.start),
                "selEnd": self.offset_to_utf16(range.end),
                "selDirection": direction,
            }),
        );
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if self.multiline && !k.modifiers.platform && !k.modifiers.control {
            match k.key.as_str() {
                "enter" => self.replace_text_in_range(None, "\n", window, cx),
                // A row up or down, at the same x.
                "up" | "down" => {
                    if let Some(layout) = &self.last_layout {
                        let at = layout.position(self.display_offset(self.cursor_offset()));
                        let dy = if k.key == "up" { -0.5 } else { 1.5 } * layout.line_height;
                        let ix = self.content_offset(layout.index(point(at.x, at.y + dy)));
                        if k.modifiers.shift { self.select_to(ix, cx) } else { self.move_to(ix, cx) }
                    }
                }
                _ => {}
            }
        }
        let key = match event.keystroke.key.as_str() {
            "enter" => "Enter",
            "escape" => "Escape",
            "tab" => "Tab",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            _ => return,
        };
        // Always reported: JS bubbles it, and an ancestor may listen (cmdk's list navigation).
        // With the modifiers, as the window observer reports them, so both reports of the same
        // press carry the same signature.
        let m = &event.keystroke.modifiers;
        self.bridge.event(
            self.id,
            "keydown",
            json!({ "key": key, "metaKey": m.platform, "ctrlKey": m.control, "shiftKey": m.shift, "altKey": m.alt }),
        );
    }

    /// The physical release of a key `on_key_down` reports: the same subset, on release, so
    /// a field's `onKeyUp` and DOM `keyup` listeners hear the real timing (auto-repeat
    /// pairs never reach here — the platform layer filters them).
    fn on_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        let key = match event.keystroke.key.as_str() {
            "enter" => "Enter",
            "escape" => "Escape",
            "tab" => "Tab",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            _ => return,
        };
        let m = &event.keystroke.modifiers;
        self.bridge.event(
            self.id,
            "keyup",
            json!({ "key": key, "metaKey": m.platform, "ctrlKey": m.control, "shiftKey": m.shift, "altKey": m.alt }),
        );
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled {
            return;
        }
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(window, event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(window, event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(window, event.position), cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.multiline { text } else { text.replace('\n', " ") };
            if !self.clipboard_listening.get() {
                self.replace_text_in_range(None, &text, window, cx);
                return;
            }
            // Deferred default: the `paste` event goes first, as a browser dispatches it before
            // the insertion, and the text is inserted only when JS's answer is not canceled
            // (see `clipboard_answer`). A `preventDefault()` there — the paste-as-plain-text
            // pattern, OTP handlers — means no insertion at all.
            self.defer_clipboard("paste", PendingClipboard::Paste { text: text.clone() }, &text);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        // A password field copies nothing, as in a browser: the real text never reaches the
        // clipboard (and no bullets either).
        if self.is_masked() {
            return;
        }
        let range = clamp_range_to_text(&self.content, self.selected_range.clone());
        if range.is_empty() {
            return;
        }
        if !self.clipboard_listening.get() {
            // Editing copy/cut ignore the result, as before: no JS promise to reject.
            let _ = cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            return;
        }
        let text = self.content[range].to_string();
        self.defer_clipboard("copy", PendingClipboard::Copy, &text);
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        // Suppressed entirely with copy (see above): no clipboard write, no deletion.
        if self.is_masked() {
            return;
        }
        let range = clamp_range_to_text(&self.content, self.selected_range.clone());
        if range.is_empty() {
            return;
        }
        if !self.clipboard_listening.get() {
            let _ = cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx);
            return;
        }
        let text = self.content[range].to_string();
        self.defer_clipboard("cut", PendingClipboard::Cut, &text);
    }

    /// `replace_text_in_range` without the window the trait signature carries (it goes unused):
    /// the deferred clipboard default runs it from the root's message handling, where there is
    /// no window.
    fn replace_content(&mut self, range_utf16: Option<Range<usize>>, new_text: &str, cx: &mut Context<Self>) {
        if self.props.disabled {
            return;
        }
        let range = clamp_range_to_text(
            &self.content,
            range_utf16
                .as_ref()
                .map(|range_utf16| self.range_from_platform(range_utf16))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );

        self.push_undo();
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        self.edited();
        cx.notify();
    }

    /// Sends the clipboard event for JS to dispatch (cancelable, with `text` already in its
    /// `clipboardData`) and queues the default behind its answer.
    fn defer_clipboard(&mut self, kind: &str, pending: PendingClipboard, text: &str) {
        self.clipboard_seq += 1;
        let seq = self.clipboard_seq;
        self.clipboard_pending.insert(seq, pending);
        self.bridge.event(self.id, kind, json!({ "seq": seq, "text": text }));
    }

    /// JS's answer to a deferred clipboard event: run the default unless a handler canceled
    /// it. A canceled copy/cut with `override_text` (the handler's `clipboardData.setData`)
    /// writes that instead of the selection, as in a browser. The selection is read fresh:
    /// the answer takes milliseconds, and what the user still sees selected is what applies.
    pub fn clipboard_answer(
        &mut self,
        seq: u64,
        prevented: bool,
        override_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.clipboard_pending.remove(&seq) else {
            return;
        };
        let write = |text: String| {
            let _ = cx.write_to_clipboard(ClipboardItem::new_string(text));
        };
        let selected = |input: &TextInput| {
            let range = clamp_range_to_text(&input.content, input.selected_range.clone());
            (!range.is_empty() && !input.is_masked()).then(|| input.content[range].to_string())
        };
        match pending {
            PendingClipboard::Paste { text } => {
                if !prevented {
                    self.replace_content(None, &text, cx);
                }
            }
            PendingClipboard::Copy | PendingClipboard::Cut => {
                let cut = matches!(pending, PendingClipboard::Cut);
                match (prevented, override_text) {
                    (true, None) => {}
                    (true, Some(text)) => write(text),
                    (false, _) => {
                        if let Some(text) = selected(self) {
                            write(text);
                        }
                    }
                }
                // The deletion a canceled cut never performs either: nothing about the
                // selection was the handler's to keep otherwise.
                if cut && !prevented {
                    self.replace_content(None, "", cx);
                }
            }
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_offset_to_text(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.report_selection();
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        let offset = if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        };
        clamp_offset_to_text(&self.content, offset)
    }

    // Inside a transformed container the layout geometry is untransformed, so the press is
    // inverse-mapped into local space first — the same inverse hit-testing picks with.
    fn index_for_mouse_position(&self, window: &Window, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let position = window
            .inverse_transform_at(position)
            .map(|inverse| inverse.apply(position))
            .unwrap_or(position);
        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        // The layout measures the displayed text (bullets for a password); map its offset
        // back to the value's.
        let display_len = if self.is_masked() {
            self.content.chars().count() * MASK_CHAR.len_utf8()
        } else {
            self.content.len()
        };
        self.content_offset(layout.index(position - bounds.origin).min(display_len))
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_offset_to_text(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.report_selection();
        cx.notify()
    }

    /// Whether this field masks its text (`type=password`, see `is_password`).
    fn is_masked(&self) -> bool {
        is_password(&self.props, self.multiline)
    }

    /// The offset a platform text-input range names, in content bytes: for a masked field the
    /// platform sees bullets (one UTF-16 unit per character), so its offsets count characters.
    fn platform_offset_to_byte(&self, offset: usize) -> usize {
        if self.is_masked() {
            byte_offset_of_char(&self.content, offset)
        } else {
            self.offset_from_utf16(offset)
        }
    }

    /// The platform offset a content byte offset names (see `platform_offset_to_byte`).
    fn byte_to_platform_offset(&self, offset: usize) -> usize {
        if self.is_masked() {
            char_index_of_byte(&self.content, offset)
        } else {
            self.offset_to_utf16(offset)
        }
    }

    fn range_from_platform(&self, range: &Range<usize>) -> Range<usize> {
        self.platform_offset_to_byte(range.start)..self.platform_offset_to_byte(range.end)
    }

    fn range_to_platform(&self, range: &Range<usize>) -> Range<usize> {
        self.byte_to_platform_offset(range.start)..self.byte_to_platform_offset(range.end)
    }

    /// Where a content offset sits in the displayed text: under masking it is the bullet
    /// offset, otherwise the offset itself.
    fn display_offset(&self, offset: usize) -> usize {
        if self.is_masked() {
            display_offset_for_content(&self.content, offset)
        } else {
            offset
        }
    }

    /// The content offset a displayed-text offset names (the inverse of `display_offset`).
    fn content_offset(&self, display: usize) -> usize {
        if self.is_masked() {
            content_offset_for_display(&self.content, display)
        } else {
            display
        }
    }

    /// Reports the selection to JS, in JS string (UTF-16) offsets into the real value, so
    /// `selectionStart`/`selectionEnd`/`selectionDirection` read what the field shows.
    fn report_selection(&self) {
        let range = clamp_range_to_text(&self.content, self.selected_range.clone());
        let direction = if range.is_empty() {
            "none"
        } else if self.selection_reversed {
            "backward"
        } else {
            "forward"
        };
        self.bridge.event(
            self.id,
            "selection",
            json!({
                "selStart": self.offset_to_utf16(range.start),
                "selEnd": self.offset_to_utf16(range.end),
                "selDirection": direction,
            }),
        );
    }

    /// Sets the selection from JS (`setSelectionRange`/`select()`), in UTF-16 offsets into
    /// the real value; `backward` puts the caret at the start. Reported back like any move.
    pub fn set_selection_utf16(&mut self, start: usize, end: usize, backward: bool, cx: &mut Context<Self>) {
        let a = clamp_offset_to_text(&self.content, self.offset_from_utf16(start));
        let b = clamp_offset_to_text(&self.content, self.offset_from_utf16(end));
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        self.selected_range = lo..hi;
        self.selection_reversed = backward && lo != hi;
        self.report_selection();
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        utf8_offset_for_utf16(&self.content, offset)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

/// The byte offset in `text` a UTF-16 offset names: past the end is the end, and an offset
/// inside a surrogate pair lands after its char — always a char boundary.
fn utf8_offset_for_utf16(text: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in text.chars() {
        if utf16_count >= offset {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

/// The bullet a password field draws for each character (U+2022), as browsers draw.
pub const MASK_CHAR: char = '\u{2022}';

/// Whether these props are a masked (password) field: a single-line `<input type=password>`.
/// Read from the live props, so toggling `type` between `password` and `text` masks and
/// unmasks the same field, as in a browser.
fn is_password(props: &Props, multiline: bool) -> bool {
    !multiline
        && props
            .attrs
            .get("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("password"))
}

/// A password's display text: one bullet per character, so the character count (and with it
/// caret and selection positions by character) is the value's own; only byte offsets differ,
/// which `display_offset_for_content` maps between.
fn masked_text(content: &str) -> String {
    content.chars().map(|_| MASK_CHAR).collect()
}

/// The byte offset in the masked display text a content byte offset names: one bullet
/// (3 bytes) per character before it, a mid-char offset rounding down to its char's bullet.
fn display_offset_for_content(content: &str, offset: usize) -> usize {
    let at = clamp_offset_to_text(content, offset);
    content[..at].chars().count() * MASK_CHAR.len_utf8()
}

/// The content byte offset a masked display byte offset names (see `display_offset_for_content`).
fn content_offset_for_display(content: &str, display: usize) -> usize {
    byte_offset_of_char(content, display / MASK_CHAR.len_utf8())
}

/// The char index a content byte offset names (mid-char rounds down to its char).
fn char_index_of_byte(content: &str, offset: usize) -> usize {
    let at = clamp_offset_to_text(content, offset);
    content[..at].chars().count()
}

/// The byte offset of the `n`th character of `content` (past the end is its length).
fn byte_offset_of_char(content: &str, n: usize) -> usize {
    content.char_indices().nth(n).map_or(content.len(), |(at, _)| at)
}

/// A range's limits and step: browsers' defaults (0, 100, 1), an unparsable or non-positive
/// step is 1, and `step="any"` disables snapping (`None`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeSpec {
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
}

fn range_spec(props: &Props) -> RangeSpec {
    let num = |k: &str| props.attrs.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let min = num("min").unwrap_or(0.0);
    let max = num("max").filter(|m| *m >= min).unwrap_or_else(|| if num("max").is_some() { min } else { 100.0 }.max(min));
    let step = match props.attrs.get("step").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("any") => None,
        Some(raw) => raw.parse::<f64>().ok().filter(|s| *s > 0.0 && s.is_finite()).or(Some(1.0)),
        None => Some(1.0),
    };
    RangeSpec { min, max, step }
}

/// A range value clamped to [min, max] and snapped to the step grid anchored at min, as a
/// browser's value sanitization does (the maximum itself is always allowed, step or not).
fn sanitize_range(spec: RangeSpec, value: f64) -> f64 {
    let value = if value.is_finite() { value } else { (spec.min + spec.max) / 2.0 };
    let clamped = value.clamp(spec.min, spec.max);
    // The limits themselves are always allowed values (a slider at the far end reads max,
    // step or not); anything between snaps to the nearest grid point within them.
    if clamped == spec.min || clamped == spec.max {
        return clamped;
    }
    match spec.step {
        Some(step) if step > 0.0 => (spec.min + ((clamped - spec.min) / step).round() * step).clamp(spec.min, spec.max),
        _ => clamped,
    }
}

/// The sanitized value a range field shows for a raw `value` prop: an unparsable value is the
/// midpoint (snapped), as in a browser.
fn sanitize_range_value(props: &Props, raw: Option<&str>) -> f64 {
    let spec = range_spec(props);
    let parsed = raw.and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    sanitize_range(spec, parsed.unwrap_or((spec.min + spec.max) / 2.0))
}

/// A range value as its string form: an integer when whole, otherwise the shortest decimal
/// (step arithmetic dust like 0.30000000000004 is rounded away at 10 decimal places).
fn format_range_value(value: f64) -> String {
    let rounded = (value * 1e10).round() / 1e10;
    if rounded == 0.0 {
        return "0".into();
    }
    if rounded == rounded.trunc() && rounded.abs() < 9e15 {
        return format!("{}", rounded as i64);
    }
    let fixed = format!("{rounded:.10}");
    fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Whether a `value` prop from JS should overwrite the native text.
fn accepts_value(old: &Props, new: &Props, sent_seq: u64, content: &str) -> bool {
    new.value != old.value
        && new.seq.unwrap_or(0) >= sent_seq
        && new.value.as_deref().unwrap_or("") != content
}

/// The value a slider shows after new props arrive: a fresh JS value overtakes the shown one
/// (the `accepts_value` rule), and a limits/step change re-derives the shown value from that
/// same (unchanged) controlled value under the new limits. Re-sanitizing the shown value
/// instead would lose it: tightened limits clamp the thumb, and relaxed limits would then
/// leave it clamped while JS's value getter — which sanitizes the controlled value under the
/// current limits on every read — reports the original. A render older than the last step
/// reported (`seq` behind) is stale and never re-derives, so a drag awaiting JS is kept
/// (re-sanitized, as before). With no value at all and nothing reported yet, the shown value
/// is the midpoint, which likewise re-derives under the new limits.
fn range_value_after_props(old: &Props, new: &Props, sent_seq: u64, shown: f64) -> f64 {
    if accepts_value(old, new, sent_seq, &format_range_value(shown)) {
        return sanitize_range_value(new, new.value.as_deref());
    }
    if new.seq.unwrap_or(0) >= sent_seq && range_spec(old) != range_spec(new) {
        match &new.value {
            Some(_) => return sanitize_range_value(new, new.value.as_deref()),
            None if sent_seq == 0 => return sanitize_range_value(new, None),
            None => {}
        }
    }
    sanitize_range(range_spec(new), shown)
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = clamp_range_to_text(&self.content, self.range_from_platform(&range_utf16));
        actual_range.replace(self.range_to_platform(&range));
        // A masked field reports bullets to the platform, never its text.
        Some(if self.is_masked() {
            MASK_CHAR.to_string().repeat(self.content[range].chars().count())
        } else {
            self.content[range].to_string()
        })
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_platform(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_platform(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_content(range_utf16, new_text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled {
            return;
        }
        let range = clamp_range_to_text(
            &self.content,
            range_utf16
                .as_ref()
                .map(|range_utf16| self.range_from_platform(range_utf16))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );

        self.push_undo();
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(clamp_range_to_text(
                &self.content,
                range.start..range.start + new_text.len(),
            ));
        } else {
            self.marked_range = None;
        }
        // `new_selected_range_utf16` is in UTF-16 units of the new (marked) text, placed at
        // the replaced range's start in the new content.
        self.selected_range = clamp_range_to_text(
            &self.content,
            new_selected_range_utf16
                .as_ref()
                .map(|r| {
                    range.start + utf8_offset_for_utf16(new_text, r.start)
                        ..range.start + utf8_offset_for_utf16(new_text, r.end)
                })
                .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len()),
        );
        self.edited();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = clamp_range_to_text(&self.content, self.range_from_platform(&range_utf16));
        // The layout measures the displayed text, so positions are display offsets.
        let (start, end) = (
            layout.position(self.display_offset(range.start)),
            layout.position(self.display_offset(range.end)),
        );
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end.x, end.y + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        let display_index = self.last_layout.as_ref()?.index(local);
        Some(self.byte_to_platform_offset(self.content_offset(display_index)))
    }
}

/// The shaped text: one wrapped line per `\n`-separated line, with its byte offset and top.
#[derive(Clone)]
struct Layout {
    lines: Vec<(usize, Pixels, WrappedLine)>,
    line_height: Pixels,
}

impl Layout {
    fn line_of(&self, ix: usize) -> Option<&(usize, Pixels, WrappedLine)> {
        self.lines.iter().rev().find(|(start, ..)| *start <= ix)
    }

    /// The top left of the caret before byte `ix`.
    fn position(&self, ix: usize) -> Point<Pixels> {
        let Some((start, top, line)) = self.line_of(ix) else {
            return Point::default();
        };
        let at = line.position_for_index(ix - start, self.line_height).unwrap_or_default();
        point(at.x, at.y + *top)
    }

    /// The byte offset closest to `p`.
    fn index(&self, p: Point<Pixels>) -> usize {
        let Some((start, top, line)) =
            self.lines.iter().rev().find(|(_, top, _)| *top <= p.y).or(self.lines.first())
        else {
            return 0;
        };
        let height = line.size(self.line_height).height;
        let y = (p.y - *top).clamp(px(0.0), (height - px(1.0)).max(px(0.0)));
        start + line.closest_index_for_position(point(p.x, y), self.line_height).unwrap_or_else(|ix| ix)
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    layout: Option<Layout>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        // The box's size when it has one; else the field's own, as browsers size them.
        style.size.width = relative(1.).into();
        style.size.height = match input.multiline {
            true => relative(1.).into(),
            false => window.line_height().into(),
        };
        let attr = |k: &str, default: f32| {
            input.props.attrs.get(k).and_then(|v| v.trim().parse::<f32>().ok()).filter(|n| *n > 0.0).unwrap_or(default)
        };
        let text = window.text_style();
        let font_size = text.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        // shortcut: average character widths, 0.55em (sans) and 0.6em (monospace), not the font's.
        let width = match input.multiline {
            // Chrome counts a scrollbar's width in.
            true => font_size * 0.6 * attr("cols", 20.0) + px(15.0),
            false => font_size * 0.55 * attr("size", 20.0),
        };
        let rows = attr("rows", 2.0);
        let (multiline, grows) = (input.multiline, input.grows.get());
        let content = input.content.clone();
        let run = text.to_run(content.len());
        let layout = window.request_measured_layout(style, move |known, _, window, _| {
            let width = known.width.unwrap_or(width);
            let height = known.height.unwrap_or_else(|| match (multiline, grows) {
                (false, _) => line_height,
                (true, false) => line_height * rows,
                (true, true) => {
                    let lines = window
                        .text_system()
                        .shape_text(content.clone(), font_size, std::slice::from_ref(&run), Some(width), None)
                        .map_or(1, |l| l.iter().map(|l| l.wrap_boundaries().len() + 1).sum::<usize>());
                    line_height * lines.max(1) as f32
                }
            });
            size(width, height)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        // Ranges are kept valid against the content they were made in; sanitize the copies
        // anyway, so nothing here can split the shown text mid-char after a value change.
        let selected_range = clamp_range_to_text(&content, input.selected_range.clone());
        let marked_range = input.marked_range.as_ref().map(|m| clamp_range_to_text(&content, m.clone()));
        let cursor = input.cursor_offset();
        let style = window.text_style();

        // The shown text and its style: placeholder text (in its `::placeholder` style when a
        // rule sets one, else the field color at half opacity), bullets for a password field
        // (the value keeps the real text; only this display is masked, and offsets into it are
        // mapped by `display_offset_for_content`), else the value itself.
        let masked = input.is_masked();
        let (display_text, text_color, shown) = if content.is_empty() {
            let placeholder = input.props.placeholder.clone().unwrap_or_default();
            let mut shown = style.clone();
            let mut color = style.color.opacity(0.5);
            if let Some(ph) = input.placeholder_style.borrow().clone() {
                if let Some(r) = &ph.text {
                    shown.refine(r);
                }
                color = ph.color.opacity(ph.opacity.unwrap_or(1.0));
            }
            (SharedString::from(placeholder), color, shown)
        } else if masked {
            (SharedString::from(masked_text(&content)), style.color, style.clone())
        } else {
            (content.clone(), style.color, style.clone())
        };
        // The marked/selected ranges in displayed-text offsets, for the runs and outlines below.
        let in_display = |r: &Range<usize>| {
            if masked {
                display_offset_for_content(&content, r.start)..display_offset_for_content(&content, r.end)
            } else {
                r.clone()
            }
        };
        let dselected = in_display(&selected_range);
        let dmarked = marked_range.as_ref().map(in_display);

        let run = TextRun {
            len: display_text.len(),
            font: shown.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
            letter_spacing: shown.letter_spacing,
            break_words: false,
        };
        // Runs break at the marked (composing) and selected ranges: marked text is underlined,
        // selected text takes its `::selection` color when CSS sets one.
        let (sel_color, sel_bg) = input.selection_style.get().unwrap_or((None, None));
        let len = display_text.len();
        let mut cuts = vec![0, len];
        if let Some(m) = &dmarked {
            cuts.push(m.start.min(len));
            cuts.push(m.end.min(len));
        }
        if !dselected.is_empty() {
            cuts.push(dselected.start.min(len));
            cuts.push(dselected.end.min(len));
        }
        cuts.sort_unstable();
        cuts.dedup();
        let runs: Vec<TextRun> = cuts
            .windows(2)
            .filter_map(|w| {
                let (a, b) = (w[0], w[1]);
                if a >= b {
                    return None;
                }
                let in_marked = dmarked.as_ref().is_some_and(|m| a >= m.start && b <= m.end);
                let in_selected = !dselected.is_empty()
                    && a >= dselected.start
                    && b <= dselected.end;
                let color = if in_selected {
                    sel_color.unwrap_or(text_color)
                } else {
                    text_color
                };
                Some(TextRun {
                    len: b - a,
                    underline: in_marked.then(|| UnderlineStyle {
                        offset: None,
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    color,
                    ..run.clone()
                })
            })
            .collect();
        let runs = if runs.is_empty() { vec![run] } else { runs };

        let font_size = shown.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        // An `<input>` is one line: a newline in its value shows as a space (same byte length).
        let (text, wrap) = match input.multiline {
            true => (display_text, Some(bounds.size.width)),
            false => (display_text.replace('\n', " ").into(), None),
        };
        let shaped = window
            .text_system()
            .shape_text(text, font_size, &runs, wrap, None)
            .unwrap_or_default();
        let (mut start, mut top, mut lines) = (0, px(0.0), Vec::new());
        for line in shaped {
            let (len, height) = (line.len(), line.size(line_height).height);
            lines.push((start, top, line));
            (start, top) = (start + len + 1, top + height.max(line_height));
        }
        let layout = Layout { lines, line_height };

        let at = |ix: usize| bounds.origin + layout.position(ix);
        let (selection, cursor) = if selected_range.is_empty() {
            let caret = Bounds::new(at(in_display(&(cursor..cursor)).start), size(px(1.), line_height));
            (Vec::new(), Some(fill(caret, style.color)))
        } else {
            let (a, b) = (at(dselected.start), at(dselected.end));
            let highlight: gpui::Hsla = sel_bg.unwrap_or_else(|| gpui::rgba(0x3b82f640).into());
            let row = |y: Pixels, from: Pixels, to: Pixels| {
                fill(Bounds::from_corners(point(from, y), point(to, y + line_height)), highlight)
            };
            let mut rows = vec![];
            if a.y == b.y {
                rows.push(row(a.y, a.x, b.x));
            } else {
                rows.push(row(a.y, a.x, bounds.right()));
                let mut y = a.y + line_height;
                while y < b.y {
                    rows.push(row(y, bounds.left(), bounds.right()));
                    y += line_height;
                }
                rows.push(row(b.y, bounds.left(), b.x));
            }
            (rows, None)
        };
        PrepaintState {
            layout: Some(layout),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selection.drain(..) {
            window.paint_quad(selection)
        }
        let layout = prepaint.layout.take().unwrap();
        for (_, top, line) in &layout.lines {
            let origin = bounds.origin + point(px(0.0), *top);
            line.paint(origin, layout.line_height, TextAlign::Left, None, window, cx)
                .ok();
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(layout);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let el = div().size_full().flex().key_context(CONTEXT);
        let el = if self.multiline { el.items_start() } else { el.items_center() };
        if self.props.disabled {
            return el.child(TextElement { input: cx.entity() });
        }
        let el = el
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up));
        if self.inert.get() {
            return el.child(TextElement { input: cx.entity() });
        }
        el.cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The thumb's width in px: its center travels the track less this much, as in Chrome's slider.
const RANGE_THUMB: f32 = 14.5;

/// A native `<input type=range>`: a slider the host paints and moves itself, so dragging and
/// the arrow keys never wait on JS (a stepped `change`, with the new value and seq, is all JS
/// hears). State is persistent across rebuilds: a controlled slider re-rendering mid-drag
/// keeps its drag, which closures rebuilt per frame would lose.
pub struct RangeInput {
    id: u64,
    bridge: Bridge,
    props: Props,
    seq: u64,
    focus: FocusHandle,
    /// The sanitized value shown (see `sanitize_range`); the string form is what JS reads.
    value: f64,
    dragging: bool,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// `accent-color`, set by the root as it builds the field's box.
    pub accent: Rc<Cell<Option<Hsla>>>,
    /// `pointer-events: none`, set likewise.
    pub inert: Rc<Cell<bool>>,
}

impl RangeInput {
    pub fn new(id: u64, props: Props, bridge: Bridge, cx: &mut Context<Self>) -> Self {
        let value = sanitize_range_value(&props, props.value.as_deref());
        RangeInput {
            id,
            bridge,
            value,
            props,
            seq: 0,
            focus: cx.focus_handle(),
            dragging: false,
            bounds: Rc::default(),
            accent: Rc::default(),
            inert: Rc::default(),
        }
    }

    pub fn set_props(&mut self, props: Props, cx: &mut Context<Self>) {
        // See `range_value_after_props`: fresh values and limits changes track the controlled
        // value under the current limits; only a stale render keeps (re-sanitized) shown value.
        let next = range_value_after_props(&self.props, &props, self.seq, self.value);
        if next != self.value {
            self.value = next;
            cx.notify();
        }
        self.props = props;
    }

    fn spec(&self) -> RangeSpec {
        range_spec(&self.props)
    }

    fn readonly(&self) -> bool {
        self.props.attrs.get("readonly").is_some_and(|v| !v.trim().eq_ignore_ascii_case("false"))
    }

    /// Whether a press or key may change the value: not disabled (unfocusable), not readonly
    /// (focusable, but arrows and drags do nothing).
    fn interactive(&self) -> bool {
        !self.props.disabled && !self.readonly()
    }

    fn edited(&mut self) {
        self.seq += 1;
        self.bridge.event(
            self.id,
            "change",
            json!({ "value": format_range_value(self.value), "seq": self.seq }),
        );
    }

    fn set_value(&mut self, value: f64, cx: &mut Context<Self>) {
        if !self.interactive() {
            return;
        }
        let value = sanitize_range(self.spec(), value);
        if value != self.value {
            self.value = value;
            self.edited();
            cx.notify();
        }
    }

    fn step(&mut self, steps: f64, cx: &mut Context<Self>) {
        // With `step="any"` the arrows still move by 1, as in a browser.
        let by = self.spec().step.unwrap_or(1.0);
        self.set_value(self.value + steps * by, cx);
    }

    fn step_back(&mut self, _: &RangeStepBack, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1.0, cx)
    }

    fn step_forward(&mut self, _: &RangeStepForward, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1.0, cx)
    }

    fn page_back(&mut self, _: &RangePageBack, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-10.0, cx)
    }

    fn page_forward(&mut self, _: &RangePageForward, _: &mut Window, cx: &mut Context<Self>) {
        self.step(10.0, cx)
    }

    fn home(&mut self, _: &RangeHome, _: &mut Window, cx: &mut Context<Self>) {
        let min = self.spec().min;
        self.set_value(min, cx)
    }

    fn end(&mut self, _: &RangeEnd, _: &mut Window, cx: &mut Context<Self>) {
        let max = self.spec().max;
        self.set_value(max, cx)
    }

    /// The value at window x: the thumb's center travels the track less its own width.
    fn value_at(&self, x: Pixels) -> Option<f64> {
        let bounds = self.bounds.get()?;
        let spec = self.spec();
        let f = ((x - bounds.left() - px(RANGE_THUMB) / 2.0) / (bounds.size.width - px(RANGE_THUMB)).max(px(1.0)))
            .clamp(0.0, 1.0);
        Some(spec.min + f64::from(f) * (spec.max - spec.min))
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        if !self.interactive() {
            return;
        }
        self.dragging = true;
        if let Some(value) = self.value_at(event.position.x) {
            self.set_value(value, cx);
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging
            && let Some(value) = self.value_at(event.position.x)
        {
            self.set_value(value, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.dragging = false;
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, _: &mut Context<Self>) {
        let k = &event.keystroke;
        let key = match k.key.as_str() {
            "left" => "ArrowLeft",
            "right" => "ArrowRight",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            "home" => "Home",
            "end" => "End",
            "pageup" => "PageUp",
            "pagedown" => "PageDown",
            _ => return,
        };
        let m = &k.modifiers;
        self.bridge.event(
            self.id,
            "keydown",
            json!({ "key": key, "metaKey": m.platform, "ctrlKey": m.control, "shiftKey": m.shift, "altKey": m.alt }),
        );
    }
}

impl Render for RangeInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let spec = self.spec();
        let at = if spec.max > spec.min {
            ((self.value - spec.min) / (spec.max - spec.min)).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let disabled = self.props.disabled;
        let ink: Hsla = if disabled {
            gpui::rgb(0xbdbdbd).into()
        } else {
            self.accent.get().unwrap_or_else(|| gpui::rgb(0x0075ff).into())
        };
        let thumb = px(RANGE_THUMB);
        let track = div()
            .absolute()
            .left_0()
            .right_0()
            .top(relative((1.0 - 0.47) / 2.0))
            .h(relative(0.47))
            .rounded_full()
            .overflow_hidden()
            .bg(gpui::rgb(0xefefef))
            .border(px(0.5))
            .border_color(gpui::rgb(0xb2b2b2))
            .child(div().h_full().w(relative(at)).bg(ink));
        let knob = div()
            .absolute()
            .top(relative(0.5))
            .mt(-thumb / 2.0)
            .left(relative(at))
            .ml(-thumb * at)
            .size(thumb)
            .rounded_full()
            .bg(ink)
            .border(px(0.5))
            .border_color(gpui::rgba(0x00000033));
        let bounds = self.bounds.clone();
        let drawn = div()
            .relative()
            .size_full()
            .child(track)
            .child(knob)
            .child(gpui::canvas(move |b, _, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full());
        if disabled || self.inert.get() {
            // Disabled (or inert): painted only, no focus, keys or pointer of its own.
            return div().size_full().child(drawn);
        }
        div()
            .size_full()
            .key_context(RANGE_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::step_back))
            .on_action(cx.listener(Self::step_forward))
            .on_action(cx.listener(Self::page_back))
            .on_action(cx.listener(Self::page_forward))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .cursor(CursorStyle::PointingHand)
            .child(drawn)
    }
}

impl Focusable for RangeInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(value: &str, seq: u64) -> Props {
        Props {
            value: Some(value.into()),
            seq: Some(seq),
            ..Default::default()
        }
    }

    #[test]
    fn utf16_offsets_land_on_char_boundaries() {
        // "á😀": á is 1 UTF-16 unit / 2 bytes, 😀 is 2 units / 4 bytes.
        assert_eq!(utf8_offset_for_utf16("á😀", 0), 0);
        assert_eq!(utf8_offset_for_utf16("á😀", 1), 2);
        assert_eq!(utf8_offset_for_utf16("á😀", 2), 6, "inside the surrogate pair is past the char");
        assert_eq!(utf8_offset_for_utf16("á😀", 3), 6);
        assert_eq!(utf8_offset_for_utf16("á😀", 99), 6);
    }

    #[test]
    fn a_replaced_value_keeps_the_selection_usable() {
        // What `set_props` does to the selection it kept when JS replaces the value: byte
        // offsets of the old text against the new, shorter or differently encoded one.
        let kept = |new: &str, old: Range<usize>| clamp_range_to_text(new, old);
        assert_eq!(kept("á", 0..4), 0..2, "shorter text clamps to its end");
        assert_eq!(kept("áé😀", 1..3), 0..4, "offsets inside multibyte chars round outward");
        assert_eq!(kept("", 2..4), 0..0);
        assert_eq!(kept("áé😀", 8..8), 8..8, "a caret at the end stays a caret");
        // A collapsed caret the new text puts mid-char snaps to a boundary and stays
        // collapsed: the next keystroke must not replace a char nobody selected.
        assert_eq!(kept("áé😀", 1..1), 0..0);
        assert_eq!(kept("áé😀", 3..3), 2..2);
        assert_eq!(kept("áé😀", 6..6), 4..4);
        assert_eq!(kept("áé😀", 99..99), 8..8);
        for new in ["", "á", "áé😀x"] {
            for a in 0..10 {
                for b in 0..10 {
                    let r = kept(new, a..b);
                    assert!(r.start <= r.end && new.is_char_boundary(r.start) && new.is_char_boundary(r.end), "{new:?} {a}..{b} -> {r:?}");
                    assert!(a != b || r.is_empty(), "a caret stays a caret: {new:?} {a}..{b} -> {r:?}");
                    let _ = &new[r];
                }
            }
        }
    }

    #[test]
    fn password_masking_maps_offsets_by_character() {
        // "hé😀": h (1 byte), é (2 bytes, 1 UTF-16 unit), 😀 (4 bytes, 2 units).
        let content = "hé😀";
        assert_eq!(masked_text(content), "•••");
        assert_eq!(masked_text(""), "");
        // Display offsets are one bullet (3 bytes) per character.
        assert_eq!(display_offset_for_content(content, 0), 0);
        assert_eq!(display_offset_for_content(content, 1), 3);
        assert_eq!(display_offset_for_content(content, 3), 6);
        assert_eq!(display_offset_for_content(content, 7), 9);
        assert_eq!(display_offset_for_content(content, 99), 9, "past the end is the end");
        assert_eq!(display_offset_for_content(content, 2), 3, "mid-char rounds down to its char");
        // And back: a mid-bullet display offset belongs to that bullet's character.
        assert_eq!(content_offset_for_display(content, 0), 0);
        assert_eq!(content_offset_for_display(content, 4), 1);
        assert_eq!(content_offset_for_display(content, 6), 3);
        assert_eq!(content_offset_for_display(content, 99), 7);
        for at in [0usize, 1, 3, 7] {
            assert_eq!(content_offset_for_display(content, display_offset_for_content(content, at)), at);
        }
        assert_eq!(char_index_of_byte(content, 7), 3);
        assert_eq!(byte_offset_of_char(content, 2), 3);
        assert_eq!(byte_offset_of_char(content, 99), 7);
    }

    #[test]
    fn password_type_detection() {
        let with_type = |t: &str| Props {
            attrs: [( "type".to_string(), t.to_string())].into(),
            ..Default::default()
        };
        assert!(is_password(&with_type("password"), false));
        assert!(is_password(&with_type("Password"), false), "the type enumerated value is case-insensitive");
        assert!(!is_password(&with_type("text"), false));
        assert!(!is_password(&with_type("password"), true), "a textarea never masks");
        assert!(!is_password(&Props::default(), false));
    }

    #[test]
    fn range_values_sanitize_and_format() {
        let spec = |min: f64, max: f64, step: Option<f64>| RangeSpec { min, max, step };
        // Defaults and midpoint.
        let plain = Props::default();
        assert_eq!(sanitize_range_value(&plain, None), 50.0);
        assert_eq!(sanitize_range_value(&plain, Some("abc")), 50.0);
        assert_eq!(sanitize_range_value(&plain, Some("250")), 100.0, "clamped to max");
        assert_eq!(sanitize_range_value(&plain, Some("-5")), 0.0, "clamped to min");
        // Snapping to a step grid anchored at min; the maximum itself is always allowed.
        assert_eq!(sanitize_range(spec(0.0, 100.0, Some(3.0)), 10.0), 9.0);
        assert_eq!(sanitize_range(spec(0.0, 10.0, Some(6.0)), 10.0), 10.0, "max beats the grid");
        assert_eq!(sanitize_range(spec(0.0, 10.0, Some(3.0)), 10.0), 10.0, "max itself is allowed");
        assert_eq!(sanitize_range(spec(0.0, 10.0, Some(3.0)), 250.0), 10.0, "past max clamps to max, unsnapped");
        assert_eq!(sanitize_range(spec(10.0, 90.0, Some(5.0)), 32.0), 30.0);
        assert_eq!(sanitize_range(spec(0.0, 1.0, None), 0.37), 0.37, "step=any does not snap");
        // Attrs drive the spec: step=any, a bad step is 1, max below min collapses to min.
        let attrs = |pairs: &[(&str, &str)]| Props {
            attrs: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..Default::default()
        };
        assert_eq!(range_spec(&attrs(&[("step", "any")])).step, None);
        assert_eq!(range_spec(&attrs(&[("step", "0")])).step, Some(1.0));
        assert_eq!(range_spec(&attrs(&[("step", "x")])).step, Some(1.0));
        assert_eq!(range_spec(&attrs(&[("min", "50"), ("max", "10")])).max, 50.0);
        assert_eq!(sanitize_range_value(&attrs(&[("min", "10"), ("max", "90"), ("step", "5")]), Some("32")), 30.0);
        // String forms: integers bare, fractions without float dust.
        assert_eq!(format_range_value(50.0), "50");
        assert_eq!(format_range_value(-0.0), "0");
        assert_eq!(format_range_value(0.30000000000000004), "0.3");
        assert_eq!(format_range_value(2.5), "2.5");
        assert_eq!(format_range_value(sanitize_range(spec(0.0, 1.0, Some(0.1)), 0.37)), "0.4");
    }

    #[test]
    fn slider_limits_tighten_then_relax_track_the_controlled_value() {
        // A controlled slider at 80 under max=100: tightening max to 50 clamps the shown
        // value, but relaxing it again must restore the controlled value — the thumb tracks
        // what JS's value getter (sanitizing the controlled value under current limits)
        // reports, in both directions.
        let slider = |value: Option<&str>, max: f64, step: Option<f64>, seq: u64| {
            let mut attrs: Vec<(String, String)> = vec![
                ("type".into(), "range".into()),
                ("max".into(), max.to_string()),
            ];
            if let Some(step) = step {
                attrs.push(("step".into(), step.to_string()));
            }
            Props {
                attrs: attrs.into_iter().collect(),
                value: value.map(Into::into),
                seq: Some(seq),
                ..Default::default()
            }
        };
        let wide = slider(Some("80"), 100.0, None, 0);
        let shown = sanitize_range_value(&wide, wide.value.as_deref());
        assert_eq!(shown, 80.0);
        let tight = slider(Some("80"), 50.0, None, 0);
        let shown = range_value_after_props(&wide, &tight, 0, shown);
        assert_eq!(shown, 50.0, "tightened limits clamp the thumb");
        let relaxed = slider(Some("80"), 100.0, None, 0);
        assert_eq!(
            range_value_after_props(&tight, &relaxed, 0, shown),
            80.0,
            "relaxed limits restore the controlled value, not the clamped thumb position"
        );
        // A step change re-snaps the controlled value under the new grid.
        let stepped = slider(Some("83"), 100.0, Some(10.0), 0);
        assert_eq!(range_value_after_props(&wide, &stepped, 0, 83.0), 80.0);
        // A stale render (its seq is behind the last step reported) never re-derives: a
        // drag awaiting JS keeps its value, only re-sanitized under the new limits.
        assert_eq!(range_value_after_props(&tight, &relaxed, 3, 60.0), 60.0);
        assert_eq!(range_value_after_props(&wide, &tight, 3, 60.0), 50.0);
        // No controlled value and nothing reported yet: the midpoint tracks the limits.
        let none_wide = slider(None, 100.0, None, 0);
        let none_tight = slider(None, 50.0, None, 0);
        let mid = range_value_after_props(&none_wide, &none_tight, 0, 50.0);
        assert_eq!(mid, 25.0);
        assert_eq!(range_value_after_props(&none_tight, &none_wide, 0, mid), 50.0);
        // No controlled value after the user moved it: the native value stays authoritative.
        assert_eq!(range_value_after_props(&slider(None, 50.0, None, 2), &slider(None, 100.0, None, 2), 2, 25.0), 25.0);
    }

    #[test]
    fn controlled_value_rules() {
        // Typed "a" then "ab" (seq 2); JS's render of seq 1 arrives late and must be ignored.
        assert!(!accepts_value(&props("", 0), &props("a", 1), 2, "ab"));
        // JS caught up: same text, nothing to do.
        assert!(!accepts_value(&props("a", 1), &props("ab", 2), 2, "ab"));
        // JS transformed the latest edit (uppercase): apply it.
        assert!(accepts_value(&props("", 0), &props("A", 1), 1, "a"));
        // JS cleared the field after submit.
        assert!(accepts_value(&props("hello", 5), &props("", 5), 5, "hello"));
        // An unchanged defaultValue-style prop never clobbers typed text.
        assert!(!accepts_value(&props("x", 0), &props("x", 0), 3, "xyz"));
    }
}
