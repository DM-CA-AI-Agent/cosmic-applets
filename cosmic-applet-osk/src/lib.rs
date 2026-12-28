// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use cosmic_config::CosmicConfigEntry;
use cosmic_gpui::applet::{Applet, autosize};
use cosmic_gpui::lookup_icon;
use cosmic_osk_config::Config;
use gpui::{Context, Window, div, prelude::*};

const APP_ID: &str = "com.system76.CosmicAppletOsk";

/// A button which keeps the on-screen keyboard shown, or lets it hide again.
struct Button {
    applet: Applet,
}

/// The keyboard follows its configuration, so writing to it is all it takes.
fn toggle_always_shown() {
    let handler = match Config::handler() {
        Ok(handler) => handler,
        Err(error) => {
            tracing::error!(%error, "failed to create OSK config handler");
            return;
        }
    };
    let mut config = Config::get_entry(&handler).unwrap_or_else(|(errors, config)| {
        tracing::warn!(?errors, "failed to parse OSK config");
        config
    });
    if let Err(error) = config.set_always_shown(&handler, !config.always_shown) {
        tracing::error!(%error, "failed to set OSK always_shown config");
    }
}

impl Render for Button {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon("input-keyboard-symbolic") {
            Some(path) => self.applet.icon_button("button", path, cx),
            None => self.applet.button("button", cx),
        };
        div()
            .size_full()
            .child(autosize(button.on_click(|_, _, cx| {
                cx.background_spawn(async { toggle_always_shown() })
                    .detach();
            })))
    }
}

pub fn run() {
    Applet::from_env().run(APP_ID, |applet, _, cx| cx.new(|_| Button { applet }));
}
