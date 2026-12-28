// Copyright 2024 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod localize;
mod wayland;

use std::process::Command;

use cctk::{
    cosmic_protocols::keyboard_layout::v1::client::zcosmic_keyboard_layout_v1::ZcosmicKeyboardLayoutV1,
    wayland_client::{Connection, Proxy},
};
use cosmic_comp_config::{CosmicCompConfig, XkbConfig};
use cosmic_gpui::applet::{
    Applet, Popup, autosize, follow_config, launch, menu_button, menu_divider, popup_container,
    privileged_socket,
};
use cosmic_gpui::{CosmicTheme, caption};
use futures::StreamExt;
use gpui::{Context, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*};
use xkb_data::KeyboardLayout;

pub const ID: &str = "com.system76.CosmicAppletInputSources";

pub fn run() {
    let socket = privileged_socket();
    localize::localize();

    let known = match xkb_data::all_keyboard_layouts() {
        Ok(layouts) => layouts.layout_list.layout,
        Err(error) => {
            tracing::error!(?error, "could not get keyboard layouts data");
            return;
        }
    };
    let connection = match socket {
        Some(socket) => Some(Connection::from_socket(socket)),
        // The panel's own socket belongs to GPUI: connecting here would take it
        // and leave the applet with nothing to draw on.
        None if std::env::var_os("WAYLAND_SOCKET").is_some() => {
            tracing::warn!("no privileged socket, so the active layout is unknown");
            None
        }
        None => Some(Connection::connect_to_env()),
    };
    let connection = connection.and_then(|connection| {
        connection
            .map_err(|error| tracing::error!(%error, "cannot follow the keyboard layout"))
            .ok()
    });

    Applet::from_env().run(ID, move |applet, _, cx| {
        cx.new(|cx| InputSources::new(applet, known, connection, cx))
    });
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct ActiveLayout {
    layout: String,
    description: String,
    variant: String,
}

struct InputSources {
    applet: Applet,
    popup: Popup,
    known: Vec<KeyboardLayout>,
    active: Vec<ActiveLayout>,
    keyboard_layout: Option<ZcosmicKeyboardLayoutV1>,
    current: usize,
}

impl InputSources {
    fn new(
        applet: Applet,
        known: Vec<KeyboardLayout>,
        connection: Option<Connection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let config: CosmicCompConfig = follow_config(
            "com.system76.CosmicComp",
            cx,
            |this: &mut Self, config: CosmicCompConfig, cx| {
                this.active = active_layouts(&this.known, &config.xkb_config);
                cx.notify();
            },
        );
        if let Some(connection) = connection {
            let mut events = wayland::spawn(connection);
            cx.spawn(async move |this, cx| {
                while let Some(event) = events.next().await {
                    let updated = this.update(cx, |this, cx| {
                        match event {
                            wayland::Event::KeyboardLayout(layout) => {
                                this.keyboard_layout = Some(layout);
                            }
                            wayland::Event::Group(group) => this.current = group,
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            applet,
            popup: Popup::default(),
            active: active_layouts(&known, &config.xkb_config),
            known,
            keyboard_layout: None,
            current: 0,
        }
    }

    /// What the panel shows, such as `us` or `de (neo)`.
    fn label(&self) -> String {
        match self.active.get(self.current) {
            Some(l) if !l.variant.is_empty() => format!("{} ({})", l.layout, l.variant),
            Some(l) => l.layout.clone(),
            None => String::new(),
        }
    }

    fn select(&self, group: usize) {
        if let Some(keyboard_layout) = &self.keyboard_layout {
            keyboard_layout.set_group(group as u32);
            if let Some(backend) = keyboard_layout.backend().upgrade() {
                let _ = backend.flush();
            }
        }
    }
}

impl Render for InputSources {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = self
            .applet
            .text_button("button", self.label(), cx)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let applet = this.applet.clone();
                    let source = cx.entity();
                    this.popup.toggle(&applet, window, cx, |_, cx| {
                        cx.new(|cx| Menu::new(source, cx))
                    });
                }),
            );
        div()
            .size_full()
            .font_family(CosmicTheme::font_family(cx))
            .child(autosize(button))
    }
}

/// The contents of the popup.
struct Menu {
    source: Entity<InputSources>,
}

impl Menu {
    fn new(source: Entity<InputSources>, cx: &mut Context<Self>) -> Self {
        cx.observe(&source, |_, _, cx| cx.notify()).detach();
        Self { source }
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source.read(cx);
        let (layouts, current) = (source.active.clone(), source.current);
        let rows = layouts.into_iter().enumerate().map(|(group, layout)| {
            let source = self.source.clone();
            menu_button(("layout", group), cx)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .when(group == current, |d| d.font_weight(FontWeight::BOLD))
                                .child(SharedString::from(layout.description)),
                        )
                        .child(caption(layout.layout)),
                )
                .on_click(move |_, _, cx| source.read(cx).select(group))
        });
        let has_layouts = !self.source.read(cx).active.is_empty();
        let list = div()
            .flex()
            .flex_col()
            .children(rows.collect::<Vec<_>>())
            .when(has_layouts, |d| d.child(menu_divider(cx)))
            .child(
                menu_button("keyboard-settings", cx)
                    .child(fl!("keyboard-settings"))
                    .on_click(|_, window, _| {
                        let mut command = Command::new("cosmic-settings");
                        command.arg("keyboard");
                        launch(command);
                        window.remove_window();
                    }),
            );
        popup_container(list, cx)
    }
}

/// The layouts of `xkb`, with the names `known` gives them.
fn active_layouts(known: &[KeyboardLayout], xkb: &XkbConfig) -> Vec<ActiveLayout> {
    let mut active_layouts = Vec::new();

    let layouts = xkb.layout.split_terminator(',');

    let variants = xkb
        .variant
        .split_terminator(',')
        .chain(std::iter::repeat(""));

    'outer: for (layout, variant) in layouts.zip(variants) {
        for xkb_layout in known {
            if layout != xkb_layout.name() {
                continue;
            }

            if variant.is_empty() {
                let active_layout = ActiveLayout {
                    description: xkb_layout.description().to_owned(),
                    layout: layout.to_owned(),
                    variant: variant.to_owned(),
                };

                active_layouts.push(active_layout);
                continue 'outer;
            }

            let Some(xkb_variants) = xkb_layout.variants() else {
                continue;
            };

            for xkb_variant in xkb_variants {
                if variant != xkb_variant.name() {
                    continue;
                }

                let active_layout = ActiveLayout {
                    description: xkb_variant.description().to_owned(),
                    layout: layout.to_owned(),
                    variant: variant.to_owned(),
                };

                active_layouts.push(active_layout);
                continue 'outer;
            }
        }
    }

    active_layouts
}
