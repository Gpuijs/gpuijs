//! The host's window, elements, layout, text and painting on macOS. Derived from GPUI 0.2.2
//! (Apache-2.0, Zed Industries); painting goes through egui (platform/egui/).
#![allow(clippy::type_complexity, clippy::collapsible_else_if)]

#[macro_use]
mod action;
mod app;

mod arc_cow;
mod arena;
mod asset_cache;
mod assets;
mod bounds_tree;
mod collections;
mod clip;
mod color;
/// The default colors used by this crate.
pub mod colors;
mod element;
mod elements;
mod executor;
mod geometry;
mod global;
mod input;
mod interactive;
mod key_dispatch;
mod keymap;
mod path_builder;
mod platform;
pub mod prelude;
/// gpuijs patch: opt-in frame timings (`GPUIJS_PROFILE`).
pub mod profile;
mod refineable;
mod scene;
mod shared_string;
mod style;
mod styled;
mod subscription;
mod svg_renderer;
mod tab_stop;
mod taffy;
mod text_system;
mod util;
mod view;
mod window;

mod seal {
    /// A mechanism for restricting implementations of a trait to only those in this crate.
    /// See: <https://predr.ag/blog/definitive-guide-to-sealed-traits-in-rust/>
    pub trait Sealed {}
}

pub use crate::refineable::*;
pub use crate::util::Timeout;
pub use action::*;
pub use anyhow::Result;
pub use app::*;
pub use arc_cow::ArcCow;
pub(crate) use arena::*;
pub use asset_cache::*;
pub use assets::*;
pub use clip::{Clip, ClipMove};
pub use color::*;
pub use ctor::ctor;
pub use element::*;
pub use elements::*;
pub use executor::*;
pub use geometry::*;
pub use global::*;
pub use input::*;
pub use interactive::*;
use key_dispatch::*;
pub use keymap::*;
pub use path_builder::*;
pub use platform::*;
pub use scene::*;
pub use shared_string::*;
pub use smol::Timer;
pub use style::*;
pub use styled::*;
pub use subscription::*;
use svg_renderer::*;
pub(crate) use tab_stop::*;
pub use taffy::{AvailableSpace, LayoutId};
pub use text_system::*;
pub use view::*;
pub use window::*;

use std::any::Any;
use taffy::TaffyLayoutEngine;

/// The context trait, allows the different contexts in this crate to be used
/// interchangeably for certain operations.
pub trait AppContext {
    /// The result type for this context, used for async contexts that
    /// can't hold a direct reference to the application context.
    type Result<T>;

    /// Create a new entity in the app context.
    #[expect(
        clippy::wrong_self_convention,
        reason = "`App::new` is an ubiquitous function for creating entities"
    )]
    fn new<T: 'static>(
        &mut self,
        build_entity: impl FnOnce(&mut Context<T>) -> T,
    ) -> Self::Result<Entity<T>>;

    /// Update a entity in the app context.
    fn update_entity<T, R>(
        &mut self,
        handle: &Entity<T>,
        update: impl FnOnce(&mut T, &mut Context<T>) -> R,
    ) -> Self::Result<R>
    where
        T: 'static;

    /// Update a window for the given handle.
    fn update_window<T, F>(&mut self, window: AnyWindowHandle, f: F) -> Result<T>
    where
        F: FnOnce(AnyView, &mut Window, &mut App) -> T;
}

/// A flatten equivalent for anyhow `Result`s.
pub trait Flatten<T> {
    /// Convert this type into a simple `Result<T>`.
    fn flatten(self) -> Result<T>;
}

impl<T> Flatten<T> for Result<Result<T>> {
    fn flatten(self) -> Result<T> {
        self?
    }
}

impl<T> Flatten<T> for Result<T> {
    fn flatten(self) -> Result<T> {
        self
    }
}
