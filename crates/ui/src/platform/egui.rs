//! Draws scenes through egui: a scene is painted into a texture the window's size, only where it
//! differs from the last one, and an egui paint callback puts that texture on the window.

mod atlas;
mod damage;
mod renderer;
mod scroll;

pub(crate) use renderer::{Context, Renderer, new_renderer};
pub(crate) use scroll::Scroller;
