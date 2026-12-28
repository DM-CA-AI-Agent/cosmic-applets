// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod localize;

use std::process::Command;

use cosmic_config::CosmicConfigEntry;
use cosmic_gpui::applet::{
    Applet, Popup, autosize, launch_activated, menu_button, menu_divider, menu_row,
    popup_container, spawn_tokio,
};
use cosmic_gpui::{CosmicTheme, lookup_icon, switch};
use cosmic_services::accessibility::{
    self, AccessibilityEvent, AccessibilityRequest, ColorFilter, Sender,
};
use cosmic_theme::{CosmicPalette, Theme, ThemeBuilder};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Entity, MouseButton, Window, div, prelude::*};

const APP_ID: &str = "com.system76.CosmicAppletA11y";

pub fn run() {
    localize::localize();
    Applet::from_env().run(APP_ID, |applet, _, cx| cx.new(|cx| A11y::new(applet, cx)));
}

struct A11y {
    applet: Applet,
    popup: Popup,
    /// Requests for the screen reader, while D-Bus answers.
    reader: Option<mpsc::UnboundedSender<bool>>,
    reader_enabled: bool,
    /// Requests for the compositor, while it offers the protocol.
    compositor: Option<Sender>,
    /// The protocol version, which says what the compositor can do.
    version: u32,
    magnifier: bool,
    inverted: bool,
    filtered: bool,
    /// What was last asked for, until the theme follows.
    high_contrast: Option<bool>,
}

impl A11y {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let (states, mut reader_states) = mpsc::unbounded();
        let (reader, requests) = mpsc::unbounded();
        spawn_tokio(async move {
            if let Err(error) = accessibility::screen_reader(states, requests).await {
                tracing::error!(%error, "cannot reach the screen reader");
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(enabled) = reader_states.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.reader_enabled = enabled;
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.reader = None;
                this.reader_enabled = false;
                cx.notify();
            })
            .ok();
        })
        .detach();

        let compositor = match accessibility::compositor(1) {
            Ok((sender, mut events)) => {
                cx.spawn(async move |this, cx| {
                    while let Some(event) = events.next().await {
                        let updated = this.update(cx, |this, cx| this.compositor_event(event, cx));
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Some(sender)
            }
            Err(error) => {
                tracing::error!(%error, "cannot reach the compositor");
                None
            }
        };

        Self {
            applet,
            popup: Popup::default(),
            reader: Some(reader),
            reader_enabled: false,
            compositor,
            version: 0,
            magnifier: false,
            inverted: false,
            filtered: false,
            high_contrast: None,
        }
    }

    fn compositor_event(&mut self, event: AccessibilityEvent, cx: &mut Context<Self>) {
        match event {
            AccessibilityEvent::Bound(version) => self.version = version,
            AccessibilityEvent::Magnifier(enabled) => self.magnifier = enabled,
            AccessibilityEvent::ScreenFilter { inverted, .. } => self.inverted = inverted,
            AccessibilityEvent::Closed => {
                self.compositor = None;
                self.version = 0;
                self.magnifier = false;
                self.inverted = false;
                self.filtered = false;
            }
        }
        cx.notify();
    }

    fn ask_compositor(&self, request: AccessibilityRequest) {
        if let Some(compositor) = &self.compositor {
            let _ = compositor.send(request);
        }
    }

    fn set_screen_reader(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(reader) = &self.reader
            && reader.unbounded_send(enabled).is_ok()
        {
            self.reader_enabled = enabled;
            cx.notify();
        }
    }

    fn set_magnifier(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.magnifier = enabled;
        self.ask_compositor(AccessibilityRequest::Magnifier(enabled));
        cx.notify();
    }

    fn set_screen_filter(&mut self, inverted: bool, filtered: bool, cx: &mut Context<Self>) {
        self.inverted = inverted;
        self.filtered = filtered;
        self.ask_compositor(AccessibilityRequest::ScreenFilter {
            inverted,
            filter: filtered.then_some(ColorFilter::Unknown),
        });
        cx.notify();
    }

    fn set_high_contrast(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.high_contrast = Some(enabled);
        std::thread::spawn(move || write_high_contrast(enabled));
        cx.notify();
    }
}

/// Switches both the dark and the light theme to or from high contrast.
fn write_high_contrast(enabled: bool) {
    let set_hc = |is_dark: bool| {
        let builder_config = if is_dark {
            ThemeBuilder::dark_config()?
        } else {
            ThemeBuilder::light_config()?
        };
        let mut builder = match ThemeBuilder::get_entry(&builder_config) {
            Ok(b) => b,
            Err((errs, b)) => {
                tracing::warn!("{errs:?}");
                b
            }
        };

        builder.palette = if is_dark {
            if enabled {
                CosmicPalette::HighContrastDark(builder.palette.inner())
            } else {
                CosmicPalette::Dark(builder.palette.inner())
            }
        } else if enabled {
            CosmicPalette::HighContrastLight(builder.palette.inner())
        } else {
            CosmicPalette::Light(builder.palette.inner())
        };
        builder.write_entry(&builder_config)?;

        let new_theme = builder.build();

        let theme_config = if is_dark {
            Theme::dark_config()?
        } else {
            Theme::light_config()?
        };

        new_theme.write_entry(&theme_config)?;

        Result::<(), cosmic_config::Error>::Ok(())
    };
    if let Err(err) = set_hc(true) {
        tracing::warn!("{err:?}");
    }
    if let Err(err) = set_hc(false) {
        tracing::warn!("{err:?}");
    }
}

impl Render for A11y {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon("preferences-desktop-accessibility-symbolic") {
            Some(path) => self.applet.icon_button("button", path, cx),
            None => self.applet.button("button", cx),
        };
        div().size_full().child(autosize(button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                let applet = this.applet.clone();
                let source = cx.entity();
                this.popup.toggle(&applet, window, cx, |_, cx| {
                    cx.new(|cx| Menu::new(source, cx))
                });
            }),
        )))
    }
}

/// The contents of the popup.
struct Menu {
    source: Entity<A11y>,
}

impl Menu {
    fn new(source: Entity<A11y>, cx: &mut Context<Self>) -> Self {
        cx.observe(&source, |_, _, cx| cx.notify()).detach();
        Self { source }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Command::new("cosmic-settings");
        command.arg("accessibility");
        let opened = launch_activated(command, window, cx);
        cx.spawn_in(window, async move |_, cx| {
            opened.await;
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
    }

    /// A row with a switch that shows `on` and calls `set` with its opposite.
    fn toggle(
        &self,
        id: &'static str,
        label: String,
        on: bool,
        set: impl Fn(&mut A11y, bool, &mut Context<A11y>) + 'static,
        cx: &App,
    ) -> gpui::Div {
        let source = self.source.clone();
        menu_row(cx)
            .child(div().flex_1().child(label))
            .child(switch(id, on, cx).on_click(move |_, _, cx| {
                source.update(cx, |this, cx| set(this, !on, cx));
            }))
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let a11y = self.source.read(cx);
        let (reader_available, reader, version) =
            (a11y.reader.is_some(), a11y.reader_enabled, a11y.version);
        let (magnifier, inverted, filtered) = (a11y.magnifier, a11y.inverted, a11y.filtered);
        let contrast = a11y
            .high_contrast
            .unwrap_or_else(|| is_high_contrast(CosmicTheme::get(cx)));

        let settings = menu_button("settings", cx)
            .child(fl!("settings"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        let list = div()
            .flex()
            .flex_col()
            .when(reader_available, |list| {
                list.child(self.toggle(
                    "reader",
                    fl!("screen-reader"),
                    reader,
                    A11y::set_screen_reader,
                    cx,
                ))
            })
            .when(version >= 1, |list| {
                list.child(self.toggle(
                    "magnifier",
                    fl!("magnifier"),
                    magnifier,
                    A11y::set_magnifier,
                    cx,
                ))
            })
            .when(version >= 2, |list| {
                list.child(self.toggle(
                    "invert",
                    fl!("invert-colors"),
                    inverted,
                    move |this, on, cx| this.set_screen_filter(on, this.filtered, cx),
                    cx,
                ))
            })
            .when(version >= 3, |list| {
                list.child(self.toggle(
                    "filter",
                    fl!("filter-colors"),
                    filtered,
                    move |this, on, cx| this.set_screen_filter(this.inverted, on, cx),
                    cx,
                ))
            })
            .child(self.toggle(
                "contrast",
                fl!("high-contrast"),
                contrast,
                A11y::set_high_contrast,
                cx,
            ))
            .child(menu_divider(cx))
            .child(settings);
        popup_container(list, cx)
    }
}

fn is_high_contrast(theme: &Theme) -> bool {
    theme.is_high_contrast
}
