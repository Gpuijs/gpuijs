//! Provides a [calloop] event source from [XDG Desktop Portal] events
//!
//! This module uses the [ashpd] crate

use ashpd::desktop::settings::{ColorScheme, Settings};
use calloop::channel::Channel;
use calloop::{EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use smol::stream::StreamExt;

use crate::{BackgroundExecutor, WindowAppearance};

pub enum Event {
    WindowAppearance(WindowAppearance),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorTheme(String),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorSize(u32),
}

pub struct XDPEventSource {
    channel: Channel<Event>,
}

impl XDPEventSource {
    pub fn new(executor: &BackgroundExecutor) -> Self {
        let (sender, channel) = calloop::channel::channel();

        let background = executor.clone();

        executor
            .spawn(async move {
                let settings = Settings::new().await?;

                // gpuijs patch: when the portal has no color-scheme setting (a backend
                // without it, e.g. a pre-42 GNOME), fall back to the gtk-theme setting:
                // its initial value and live changes, read as dark when the theme name
                // says so. The color-scheme stream below is then skipped, so the two
                // never disagree about which event wins.
                let scheme_supported = match settings.color_scheme().await {
                    Ok(initial_appearance) => {
                        sender.send(Event::WindowAppearance(WindowAppearance::from_native(
                            initial_appearance,
                        )))?;
                        true
                    }
                    Err(_) => {
                        if let Ok(theme) = settings
                            .read::<String>("org.gnome.desktop.interface", "gtk-theme")
                            .await
                        {
                            sender
                                .send(Event::WindowAppearance(appearance_from_gtk_theme(&theme)))?;
                        }
                        if let Ok(mut theme_changed) = settings
                            .receive_setting_changed_with_args::<String>(
                                "org.gnome.desktop.interface",
                                "gtk-theme",
                            )
                            .await
                        {
                            let sender = sender.clone();
                            background
                                .spawn(async move {
                                    while let Some(theme) = theme_changed.next().await {
                                        let theme = theme?;
                                        sender.send(Event::WindowAppearance(
                                            appearance_from_gtk_theme(&theme),
                                        ))?;
                                    }
                                    anyhow::Ok(())
                                })
                                .detach();
                        }
                        false
                    }
                };
                if let Ok(initial_theme) = settings
                    .read::<String>("org.gnome.desktop.interface", "cursor-theme")
                    .await
                {
                    sender.send(Event::CursorTheme(initial_theme))?;
                }

                // If u32 is used here, it throws invalid type error
                if let Ok(initial_size) = settings
                    .read::<i32>("org.gnome.desktop.interface", "cursor-size")
                    .await
                {
                    sender.send(Event::CursorSize(initial_size as u32))?;
                }

                if let Ok(mut cursor_theme_changed) = settings
                    .receive_setting_changed_with_args(
                        "org.gnome.desktop.interface",
                        "cursor-theme",
                    )
                    .await
                {
                    let sender = sender.clone();
                    background
                        .spawn(async move {
                            while let Some(theme) = cursor_theme_changed.next().await {
                                let theme = theme?;
                                sender.send(Event::CursorTheme(theme))?;
                            }
                            anyhow::Ok(())
                        })
                        .detach();
                }

                if let Ok(mut cursor_size_changed) = settings
                    .receive_setting_changed_with_args::<i32>(
                        "org.gnome.desktop.interface",
                        "cursor-size",
                    )
                    .await
                {
                    let sender = sender.clone();
                    background
                        .spawn(async move {
                            while let Some(size) = cursor_size_changed.next().await {
                                let size = size?;
                                sender.send(Event::CursorSize(size as u32))?;
                            }
                            anyhow::Ok(())
                        })
                        .detach();
                }

                if scheme_supported {
                    let mut appearance_changed = settings.receive_color_scheme_changed().await?;
                    while let Some(scheme) = appearance_changed.next().await {
                        sender.send(Event::WindowAppearance(WindowAppearance::from_native(
                            scheme,
                        )))?;
                    }
                }

                anyhow::Ok(())
            })
            .detach();

        Self { channel }
    }
}

impl EventSource for XDPEventSource {
    type Event = Event;
    type Metadata = ();
    type Ret = ();
    type Error = anyhow::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        self.channel.process_events(readiness, token, |evt, _| {
            if let calloop::channel::Event::Msg(msg) = evt {
                (callback)(msg, &mut ())
            }
        })?;

        Ok(PostAction::Continue)
    }

    fn register(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.register(poll, token_factory)?;

        Ok(())
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.reregister(poll, token_factory)?;

        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.channel.unregister(poll)?;

        Ok(())
    }
}

impl WindowAppearance {
    fn from_native(cs: ColorScheme) -> WindowAppearance {
        match cs {
            ColorScheme::PreferDark => WindowAppearance::Dark,
            ColorScheme::PreferLight => WindowAppearance::Light,
            ColorScheme::NoPreference => WindowAppearance::Light,
        }
    }

    #[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
    fn set_native(&mut self, cs: ColorScheme) {
        *self = Self::from_native(cs);
    }
}

/// gpuijs patch: a gtk-theme name reads as dark when it says so (`Adwaita-dark`,
/// `Yaru-dark`); anything else is light. The same guess seeds the initial appearance
/// in `platform.rs` from `GTK_THEME`.
fn appearance_from_gtk_theme(theme: &str) -> WindowAppearance {
    if theme.to_ascii_lowercase().contains("dark") {
        WindowAppearance::Dark
    } else {
        WindowAppearance::Light
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowAppearance, appearance_from_gtk_theme};
    use ashpd::desktop::settings::ColorScheme;

    #[test]
    fn portal_color_schemes_map_to_appearances() {
        assert_eq!(
            WindowAppearance::from_native(ColorScheme::PreferDark),
            WindowAppearance::Dark
        );
        assert_eq!(
            WindowAppearance::from_native(ColorScheme::PreferLight),
            WindowAppearance::Light
        );
        assert_eq!(
            WindowAppearance::from_native(ColorScheme::NoPreference),
            WindowAppearance::Light
        );
    }

    #[test]
    fn gtk_theme_names_read_as_dark_only_when_they_say_so() {
        for dark in ["Adwaita-dark", "Yaru-dark", "Greybird-Dark", "DarkAdwaita"] {
            assert_eq!(
                appearance_from_gtk_theme(dark),
                WindowAppearance::Dark,
                "{dark}"
            );
        }
        for light in ["Adwaita", "Yaru", "Greybird", ""] {
            assert_eq!(
                appearance_from_gtk_theme(light),
                WindowAppearance::Light,
                "{light:?}"
            );
        }
    }
}
