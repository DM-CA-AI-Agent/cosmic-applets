// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! A panel button that starts an application: the launcher, the app library
//! and the workspaces overview.

use std::{env, fs, path::PathBuf, process::Command};

use config::{CosmicPanelButtonConfig, IndividualConfig, Override};
use cosmic_config::{Config, CosmicConfigEntry};
use cosmic_gpui::applet::{Applet, PanelSize, Tooltip, autosize};
use cosmic_gpui::lookup_icon;
use freedesktop_desktop_entry::{DesktopEntry, default_paths, get_languages_from_env};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, SharedString, Window, div, prelude::*};

mod config;

const APP_ID: &str = "com.system76.CosmicPanelButton";

#[derive(Debug, Clone, Default)]
struct Desktop {
    name: String,
    icon: Option<String>,
    exec: String,
}

/// What the button shows: the icon, unless the panel is too thin to tell icons
/// apart or the user asked for text. Panels on the side only have room for
/// icons.
fn shows_icon(applet: &Applet, config: &IndividualConfig) -> bool {
    !applet.is_horizontal()
        || match config.force_presentation {
            Some(Override::Icon) => true,
            Some(Override::Text) => false,
            None => matches!(
                applet.size,
                PanelSize::S | PanelSize::M | PanelSize::L | PanelSize::XL
            ),
        }
}

/// This panel's settings.
fn panel_config(config: Option<&Config>, panel_name: &str) -> IndividualConfig {
    config
        .and_then(|config| CosmicPanelButtonConfig::get_entry(config).ok())
        .unwrap_or_default()
        .configs
        .remove(panel_name)
        .unwrap_or_default()
}

struct Button {
    applet: Applet,
    desktop: Desktop,
    icon: Option<PathBuf>,
    config: IndividualConfig,
    tooltip: Tooltip,
}

impl Button {
    fn new(applet: Applet, desktop: Desktop, cx: &mut Context<Self>) -> Self {
        let store = Config::new(APP_ID, CosmicPanelButtonConfig::VERSION)
            .map_err(|error| tracing::warn!(%error, "no configuration"))
            .ok();
        let config = panel_config(store.as_ref(), &applet.panel_name);
        if let Some(store) = store {
            Self::follow_config(store, cx);
        }
        Self {
            icon: desktop.icon.as_deref().and_then(lookup_icon),
            applet,
            desktop,
            config,
            tooltip: Tooltip::default(),
        }
    }

    fn follow_config(store: Config, cx: &mut Context<Self>) {
        let (sender, mut changes) = mpsc::unbounded();
        let watcher = store.watch(move |_, _| {
            sender.unbounded_send(()).ok();
        });
        let watcher = match watcher {
            Ok(watcher) => watcher,
            Err(error) => {
                tracing::warn!(%error, "not following configuration changes");
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let _watcher = watcher;
            while changes.next().await.is_some() {
                let updated = this.update(cx, |this, cx| {
                    this.config = panel_config(Some(&store), &this.applet.panel_name);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn launch(&self) {
        match Command::new("sh")
            .arg("-c")
            .arg(format!("exec {}", self.desktop.exec))
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(error) => tracing::error!(%error, "could not start {}", self.desktop.name),
        }
    }
}

impl Render for Button {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = self
            .icon
            .clone()
            .filter(|_| shows_icon(&self.applet, &self.config));
        let button = match icon {
            Some(icon) => self
                .applet
                .icon_button("button", icon, cx)
                .w(self.applet.window_size().width)
                .on_hover(cx.listener(|this, hovered, window, cx| {
                    let name = SharedString::from(this.desktop.name.clone());
                    let applet = this.applet.clone();
                    this.tooltip.hover(*hovered, &applet, name, window, cx);
                })),
            None => self
                .applet
                .button("button", cx)
                .px(self.applet.padding().0)
                .child(self.applet.text(self.desktop.name.clone())),
        };
        div()
            .size_full()
            .font_family(cosmic_gpui::CosmicTheme::font_family(cx))
            .child(autosize(button.on_click(cx.listener(|this, _, _, cx| {
                this.tooltip.hide(cx);
                this.launch();
            }))))
    }
}

/// Reads the name, icon and command of the desktop file `id`.
fn find_desktop(id: &str) -> Option<Desktop> {
    let filename = format!("{id}.desktop");
    let locales = get_languages_from_env();
    default_paths().find_map(|mut path| {
        path.push(&filename);
        let text = fs::read_to_string(&path).ok()?;
        let entry = DesktopEntry::from_str(&path, &text, Some(&locales)).ok()?;
        Some(Desktop {
            name: entry.name(&locales)?.into_owned(),
            icon: entry.icon().map(str::to_owned),
            exec: entry.exec()?.to_owned(),
        })
    })
}

pub fn run() {
    let Some(id) = env::args().nth(1) else {
        tracing::error!("requires a desktop file id as argument");
        std::process::exit(2);
    };
    let Some(desktop) = find_desktop(&id) else {
        tracing::error!("no usable desktop file '{id}.desktop' with a Name and an Exec");
        std::process::exit(1);
    };
    Applet::from_env().run(APP_ID, move |applet, _, cx| {
        cx.new(|cx| Button::new(applet, desktop, cx))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applet(anchor: &str, size: &str) -> Applet {
        Applet::from_vars(|name| match name {
            "COSMIC_PANEL_ANCHOR" => Some(anchor.to_owned()),
            "COSMIC_PANEL_SIZE" => Some(size.to_owned()),
            _ => None,
        })
    }

    fn forced(force_presentation: Option<Override>) -> IndividualConfig {
        IndividualConfig { force_presentation }
    }

    #[test]
    fn icons_by_default_except_on_the_thinnest_panel() {
        assert!(shows_icon(&applet("Top", "M"), &forced(None)));
        assert!(!shows_icon(&applet("Top", "XS"), &forced(None)));
    }

    #[test]
    fn the_user_can_choose_except_on_a_side_panel() {
        let text = forced(Some(Override::Text));
        assert!(!shows_icon(&applet("Bottom", "M"), &text));
        assert!(shows_icon(&applet("Left", "M"), &text));
        assert!(shows_icon(
            &applet("Top", "XS"),
            &forced(Some(Override::Icon))
        ));
    }
}
