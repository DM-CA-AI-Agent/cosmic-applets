// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod localize;
mod wayland;

use std::{os::unix::net::UnixStream, process::Command};

use cctk::sctk::reexports::calloop::channel::SyncSender;
use cosmic_comp_config::{CosmicCompConfig, TileBehavior};
use cosmic_config::{Config, ConfigSet, CosmicConfigEntry};
use cosmic_gpui::applet::{
    Applet, Popup, autosize, follow_config, launch, menu_button, menu_divider, menu_row,
    popup_container, privileged_socket,
};
use cosmic_gpui::{Button, ButtonKind, CosmicTheme, lookup_icon, switch};
use cosmic_protocols::workspace::v2::client::zcosmic_workspace_handle_v2::TilingState;
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, Entity, MouseButton, Window, div, prelude::*, px};
use wayland::AppRequest;

const ID: &str = "com.system76.CosmicAppletTiling";
const ON: &str = "com.system76.CosmicAppletTiling.On";
const OFF: &str = "com.system76.CosmicAppletTiling.Off";
const COMP: &str = "com.system76.CosmicComp";

pub fn run() {
    let socket = privileged_socket();
    localize::localize();
    Applet::from_env().run(ID, move |applet, _, cx| {
        cx.new(|cx| Tiling::new(applet, socket, cx))
    });
}

fn tiling_state(tiled: bool) -> TilingState {
    if tiled {
        TilingState::TilingEnabled
    } else {
        TilingState::FloatingOnly
    }
}

struct Tiling {
    applet: Applet,
    popup: Popup,
    config: CosmicCompConfig,
    store: Option<Config>,
    /// May differ from the configuration when behavior is per workspace.
    autotiled: bool,
    workspaces: SyncSender<AppRequest>,
}

impl Tiling {
    fn new(applet: Applet, socket: Option<UnixStream>, cx: &mut Context<Self>) -> Self {
        let mut config: CosmicCompConfig =
            follow_config(COMP, cx, |this: &mut Self, config, cx| {
                this.config = config;
                cx.notify();
            });
        let store = Config::new(COMP, CosmicCompConfig::VERSION)
            .map_err(|error| tracing::error!(%error, "cannot change the configuration"))
            .ok();
        // Global is removed in favor of per-workspace
        if let Some(store) = &store
            && let Err(error) = config.set_autotile_behavior(store, TileBehavior::PerWorkspace)
        {
            tracing::error!(%error, "Failed to set autotile behavior to PerWorkspace");
        }

        let (sender, mut states) = mpsc::unbounded();
        let workspaces = wayland::spawn_workspaces(socket, sender);
        cx.spawn(async move |this, cx| {
            while let Some(state) = states.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.autotiled = state == TilingState::TilingEnabled;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            applet,
            popup: Popup::default(),
            autotiled: config.autotile,
            config,
            store,
            workspaces,
        }
    }

    fn request(&self, request: AppRequest) {
        if let Err(error) = self.workspaces.send(request) {
            tracing::error!(?error, "Failed to send the tiling state update");
        }
    }

    /// Writes one setting, off the UI thread.
    fn store(&self, key: &'static str, value: bool) {
        let Some(store) = self.store.clone() else {
            return;
        };
        std::thread::spawn(move || {
            if let Err(error) = store.set(key, value) {
                tracing::error!(%error, "Failed to set {key} to {value}");
            }
        });
    }

    fn tile_current(&mut self, tiled: bool, cx: &mut Context<Self>) {
        self.autotiled = tiled;
        self.request(AppRequest::TilingState(tiling_state(tiled)));
        cx.notify();
    }

    fn tile_new(&mut self, tiled: bool, cx: &mut Context<Self>) {
        self.config.autotile = tiled;
        self.request(AppRequest::DefaultBehavior(tiling_state(tiled)));
        self.store("autotile", tiled);
        cx.notify();
    }

    fn set_active_hint(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.config.active_hint = shown;
        self.store("active_hint", shown);
        cx.notify();
    }
}

impl Render for Tiling {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon(if self.autotiled { ON } else { OFF }) {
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
    source: Entity<Tiling>,
}

impl Menu {
    fn new(source: Entity<Tiling>, cx: &mut Context<Self>) -> Self {
        cx.observe(&source, |_, _, cx| cx.notify()).detach();
        Self { source }
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tiling = self.source.read(cx);
        let (autotiled, new_tiled, hint) = (
            tiling.autotiled,
            tiling.config.autotile,
            tiling.config.active_hint,
        );
        let gap = px(CosmicTheme::get(cx).space_xxxs().into());
        let source = &self.source;

        let toggle_row = |label: String| menu_row(cx).child(div().flex_1().child(label));
        let shortcut = |label: String, keys: String| {
            menu_row(cx).child(div().flex_1().child(label)).child(keys)
        };
        let behavior = |id: &'static str, label: String, tiled: bool| {
            let source = source.clone();
            Button::new(id, label)
                .kind(if new_tiled == tiled {
                    ButtonKind::Suggested
                } else {
                    ButtonKind::Standard
                })
                .on_click(move |_, _, cx| {
                    source.update(cx, |this, cx| this.tile_new(tiled, cx));
                })
        };

        let current = {
            let source = source.clone();
            toggle_row(fl!("tile-current")).child(switch("current", autotiled, cx).on_click(
                move |_, _, cx| source.update(cx, |this, cx| this.tile_current(!autotiled, cx)),
            ))
        };
        let active_hint = {
            let source = source.clone();
            toggle_row(fl!("active-hint")).child(switch("hint", hint, cx).on_click(
                move |_, _, cx| source.update(cx, |this, cx| this.set_active_hint(!hint, cx)),
            ))
        };
        let new_workspace = menu_row(cx).child(
            div()
                .flex()
                .flex_col()
                .gap(gap)
                .child(fl!("new-workspace"))
                .child(
                    div()
                        .flex()
                        .gap(gap)
                        .child(behavior("tiled", fl!("tiled"), true))
                        .child(behavior("floating", fl!("floating"), false)),
                ),
        );
        let settings = menu_button("settings", cx)
            .child(fl!("window-management-settings"))
            .on_click(|_, window, _| {
                let mut command = Command::new("cosmic-settings");
                command.arg("window-management");
                launch(command);
                window.remove_window();
            });

        popup_container(
            div()
                .flex()
                .flex_col()
                .child(current)
                .child(menu_divider(cx))
                .child(new_workspace)
                .child(menu_divider(cx))
                .child(shortcut(
                    fl!("navigate-windows"),
                    format!("{} + {}", fl!("super"), fl!("arrow-keys")),
                ))
                .child(shortcut(
                    fl!("move-window"),
                    format!(
                        "{} + {} + {}",
                        fl!("shift"),
                        fl!("super"),
                        fl!("arrow-keys")
                    ),
                ))
                .child(shortcut(
                    fl!("toggle-floating-window"),
                    format!("{} + G", fl!("super")),
                ))
                .child(menu_divider(cx))
                .child(active_hint)
                .child(menu_divider(cx))
                .child(settings),
            cx,
        )
    }
}
