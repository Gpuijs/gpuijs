//! CSS hover follows the topmost pointer hit and its DOM ancestors.

use gpui::{DispatchPhase, FileDropEvent, MouseExitEvent, MouseMoveEvent, WeakEntity, Window};

use crate::css::cascade::PSEUDO_TEXT;

use super::Root;

impl Root {
    pub(super) fn install_css_hover_events(this: &WeakEntity<Self>, window: &mut Window) {
        let moved = this.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let _ = moved.update(cx, |root, cx| {
                    if root.update_css_hover(window.hover_target()) {
                        cx.notify();
                    }
                });
            }
        });
        let exited = this.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let _ = exited.update(cx, |root, cx| {
                    if root.update_css_hover(None) {
                        cx.notify();
                    }
                });
            }
        });
        let exited = this.clone();
        window.on_mouse_event(move |_: &FileDropEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let _ = exited.update(cx, |root, cx| {
                    if root.update_css_hover(window.hover_target()) {
                        cx.notify();
                    }
                });
            }
        });
    }

    pub(super) fn reconcile_css_hover(&mut self, window: &Window) -> bool {
        // Stop the settling draw here if hover itself moved a box away from the pointer.
        // The next input or scene update gets another chance to test the current layout.
        if std::mem::take(&mut self.hover_redraw) || !self.has_css_hover() {
            return false;
        }
        let changed = self.update_css_hover(window.prepaint_hover_target());
        self.hover_redraw = changed;
        changed
    }

    pub(super) fn has_css_hover(&self) -> bool {
        !self.css_hover.is_empty() || !self.hover_styled.is_empty() || !self.groups.is_empty()
    }

    fn update_css_hover(&mut self, hit: Option<u64>) -> bool {
        let path = std::iter::successors(hit.map(|tag| tag & (PSEUDO_TEXT - 1)), |id| {
            self.tree.nodes.get(id)?.parent
        });
        let hovered: Vec<_> = path
            .filter(|id| self.hover_styled.contains(id) || self.groups.contains_key(id))
            .collect();
        if self.css_hover == hovered {
            return false;
        }
        let previous = std::mem::replace(&mut self.css_hover, hovered);
        for id in previous.iter().copied() {
            if !self.css_hover.contains(&id) && self.tree.nodes.contains_key(&id) {
                self.change_state(id, |state| state.hovered = false);
            }
        }
        for index in 0..self.css_hover.len() {
            let id = self.css_hover[index];
            if !previous.contains(&id) {
                self.change_state(id, |state| state.hovered = true);
            }
        }
        true
    }
}
