use std::any::Any;

/// Defines unit structs that are actions: `actions!(editor, [MoveUp, MoveDown])`.
#[macro_export]
macro_rules! actions {
    ($namespace:path, [ $( $(#[$attr:meta])* $name:ident),* $(,)? ]) => {
        $(
            $(#[$attr])*
            #[derive(Clone, PartialEq, Default, Debug)]
            pub struct $name;
            $crate::impl_action!($name, concat!(stringify!($namespace), "::", stringify!($name)));
        )*
    };
}

/// Implements [`Action`] for a type that is `Clone + PartialEq`, under the given name.
#[macro_export]
macro_rules! impl_action {
    ($type:ty, $name:expr) => {
        impl $crate::Action for $type {
            fn boxed_clone(&self) -> Box<dyn $crate::Action> {
                Box::new(self.clone())
            }

            fn partial_eq(&self, action: &dyn $crate::Action) -> bool {
                action
                    .as_any()
                    .downcast_ref::<Self>()
                    .is_some_and(|a| self == a)
            }

            fn name(&self) -> &'static str {
                $name
            }
        }
    };
}

/// A command that a key binding, a menu item or code dispatches to the focused element.
pub trait Action: Any + Send {
    /// Clone the action into a new box
    fn boxed_clone(&self) -> Box<dyn Action>;

    /// Do a partial equality check on this action and the other
    fn partial_eq(&self, action: &dyn Action) -> bool;

    /// Get the name of this action
    fn name(&self) -> &'static str;
}

impl std::fmt::Debug for dyn Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("dyn Action")
            .field("name", &self.name())
            .finish()
    }
}

impl dyn Action {
    /// Type-erase Action type.
    pub fn as_any(&self) -> &dyn Any {
        self as &dyn Any
    }
}
