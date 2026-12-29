// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The battery icon in the panel, and what its popup shows.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use cosmic_applets_config::battery::BatteryAppletConfig;
use cosmic_gpui::applet::{Applet, PanelAnchor, Popup, autosize, follow_config, launch_activated};
use cosmic_gpui::{CosmicTheme, icon, lookup_icon, rgba};
use cosmic_services::brightness::Brightness;
use cosmic_services::upower::{self, Battery as BatteryReading};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, MouseButton, Window, div, prelude::*, px};
use rustc_hash::FxHashMap;

use crate::backend::{
    self, Power, PowerProfileRequest, get_charging_limit, set_charging_limit, unset_charging_limit,
};
use crate::config::APP_ID;
use crate::dgpu::{self, Entry, GpuUpdate};
use crate::levels::{self, Levels, Reading};
use crate::view::Menu;

/// How long after a slider moved reports of the level are ignored, so that
/// the echo of an earlier write does not pull the handle back.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct Gpu {
    pub name: String,
    /// Whether its list of users is unfolded.
    pub unfolded: bool,
    pub users: Option<Vec<Entry>>,
}

/// One backlight.
#[derive(Default)]
pub struct Backlight {
    pub level: Option<i32>,
    pub max: Option<i32>,
    moved: Option<Instant>,
}

impl Backlight {
    fn report(&mut self, reading: Brightness) {
        match reading {
            Brightness::Max(max) => self.max = Some(max),
            Brightness::Level(level) => {
                if self.moved.is_none_or(|moved| moved.elapsed() > SETTLE) {
                    self.level = Some(level);
                }
            }
        }
    }

    fn move_to(&mut self, level: i32) {
        self.level = Some(level);
        self.moved = Some(Instant::now());
    }
}

pub struct Battery {
    applet: Applet,
    popup: Popup,
    config: BatteryAppletConfig,
    /// `None` until UPower answers.
    pub battery: Option<BatteryReading>,
    /// `None` where thresholds are not supported.
    pub charging_limit: Option<bool>,
    pub screen: Backlight,
    pub keyboard: Backlight,
    levels: Levels,
    pub profile: Power,
    profiles: mpsc::UnboundedSender<PowerProfileRequest>,
    pub gpus: FxHashMap<PathBuf, Gpu>,
    look_at_gpus: tokio::sync::mpsc::UnboundedSender<()>,
}

/// The battery icon for a charge of `percent`.
pub fn battery_icon_name(percent: f64, on_battery: bool, limited: bool) -> String {
    let level = match percent {
        p if p > 95.0 && !limited => 100,
        p if p > 80.0 && !limited => 90,
        p if p > 65.0 => 80,
        p if p > 35.0 => 50,
        p if p > 20.0 => 35,
        p if p > 14.0 => 20,
        p if p > 9.0 => 10,
        p if p > 5.0 => 5,
        _ => 0,
    };
    let limited = if limited { "limited-" } else { "" };
    let charging = if on_battery { "" } else { "charging-" };
    format!("cosmic-applet-battery-level-{level}-{limited}{charging}symbolic")
}

/// The screen's brightness from 0 to 1, as cosmic-osd and the settings daemon
/// work it out.
pub fn screen_fraction(level: i32, max: i32) -> f64 {
    let (level, max) = (i64::from(level), i64::from(max.max(1)));
    if max <= 20 {
        // Coarse panels, with twenty levels or fewer.
        (5 * (level + 1).min(20)) as f64 / 100.0
    } else {
        ((level * 100 + max / 2) / max).clamp(1, 100) as f64 / 100.0
    }
}

/// Moves a slider's `level` onto a step the screen has.
pub fn snap_screen_level(level: i32, max: i32) -> i32 {
    if max <= 0 || max > 20 {
        return level;
    }
    let (level, max) = (i64::from(level), i64::from(max));
    let step = ((level * 20 + max / 2) / max).clamp(0, 20);
    ((step * max + 10) / 20) as i32
}

fn brightness_icon_name(fraction: Option<f64>) -> String {
    let step = match fraction {
        Some(f) if f < 0.011 => "off",
        Some(f) if f < 0.333 => "low",
        Some(f) if f < 0.666 => "medium",
        Some(_) => "high",
        None => "off",
    };
    format!("cosmic-applet-battery-display-brightness-{step}-symbolic")
}

impl Battery {
    pub fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let mut batteries = Box::pin(upower::battery());
        let (battery_sender, mut battery_receiver) = mpsc::unbounded();
        cosmic_gpui::applet::spawn_tokio(async move {
            while let Some(reading) = batteries.next().await {
                if battery_sender.unbounded_send(reading).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(reading) = battery_receiver.next().await {
                let applied = this.update(cx, |this, cx| {
                    this.battery = Some(reading);
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        let (levels, mut readings) = levels::connect();
        cx.spawn(async move |this, cx| {
            while let Some(reading) = readings.next().await {
                let applied = this.update(cx, |this, cx| {
                    match reading {
                        Reading::Screen(reading) => this.screen.report(reading),
                        Reading::Keyboard(reading) => this.keyboard.report(reading),
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        let (profiles, mut profile_receiver) = backend::connect();
        cx.spawn(async move |this, cx| {
            while let Some(profile) = profile_receiver.next().await {
                let applied = this.update(cx, |this, cx| {
                    this.profile = profile;
                    // A profile can change the keyboard's backlight.
                    this.levels.read_keyboard.send(()).ok();
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        let (look_at_gpus, mut gpu_updates) = dgpu::connect();
        cx.spawn(async move |this, cx| {
            while let Some(update) = gpu_updates.next().await {
                let applied = this.update(cx, |this, cx| {
                    match update {
                        GpuUpdate::On(path, name, users) => {
                            let gpu = this.gpus.entry(path).or_default();
                            gpu.name = name;
                            gpu.users = users;
                        }
                        GpuUpdate::Off(path) => {
                            this.gpus.remove(&path);
                        }
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        let config = follow_config(APP_ID, cx, |this: &mut Self, config, cx| {
            this.config = config;
            cx.notify();
        });
        let this = Self {
            applet,
            popup: Popup::default(),
            config,
            battery: None,
            charging_limit: None,
            screen: Backlight::default(),
            keyboard: Backlight::default(),
            levels,
            profile: Power::default(),
            profiles,
            gpus: FxHashMap::default(),
            look_at_gpus,
        };
        this.read_charging_limit(cx);
        this
    }

    fn read_charging_limit(&self, cx: &mut Context<Self>) {
        let (sender, receiver) = futures::channel::oneshot::channel();
        cosmic_gpui::applet::spawn_tokio(async move {
            sender.send(get_charging_limit().await.ok()).ok();
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(limit)) = receiver.await {
                this.update(cx, |this, cx| {
                    this.charging_limit = Some(limit);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn set_charging_limit(&mut self, limit: bool, cx: &mut Context<Self>) {
        self.charging_limit = Some(limit);
        cosmic_gpui::applet::spawn_tokio(async move {
            let result = if limit {
                set_charging_limit().await
            } else {
                unset_charging_limit().await
            };
            if let Err(error) = result {
                tracing::error!(%error, "could not set the charging limit");
            }
        });
        cx.notify();
    }

    pub fn set_profile(&self, profile: Power) {
        self.profiles
            .unbounded_send(PowerProfileRequest::Set(profile))
            .ok();
    }

    pub fn set_screen_level(&mut self, level: i32, cx: &mut Context<Self>) {
        let level = snap_screen_level(level, self.screen.max.unwrap_or_default());
        if self.screen.level != Some(level) {
            self.screen.move_to(level);
            self.levels.screen.send(level).ok();
            cx.notify();
        }
    }

    pub fn set_keyboard_level(&mut self, level: i32, cx: &mut Context<Self>) {
        if self.keyboard.level != Some(level) {
            self.keyboard.move_to(level);
            self.levels.keyboard.send(level).ok();
            cx.notify();
        }
    }

    pub fn toggle_gpu(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        if let Some(gpu) = self.gpus.get_mut(path) {
            gpu.unfolded = !gpu.unfolded;
            cx.notify();
        }
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Command::new("cosmic-settings");
        command.arg("power");
        let launched = launch_activated(command, window, cx);
        cx.spawn(async move |this, cx| {
            launched.await;
            this.update(cx, |this, cx| this.popup.close(cx)).ok();
        })
        .detach();
    }

    pub fn has_battery(&self) -> bool {
        self.battery != Some(BatteryReading::Absent)
    }

    pub fn icon_name(&self) -> String {
        match self.battery {
            Some(BatteryReading::Present {
                percent,
                on_battery,
                ..
            }) => battery_icon_name(percent, on_battery, self.charging_limit.unwrap_or_default()),
            _ => "battery-symbolic".into(),
        }
    }

    pub fn screen_fraction(&self) -> Option<f64> {
        Some(screen_fraction(self.screen.level?, self.screen.max?))
    }

    pub fn screen_icon_name(&self) -> String {
        brightness_icon_name(self.screen_fraction())
    }

    /// Without a battery the icon stands for what the popup still offers.
    fn panel_icon_name(&self) -> String {
        if self.has_battery() {
            self.icon_name()
        } else if self.screen.level.is_some() {
            self.screen_icon_name()
        } else if self.keyboard.level.is_some() && self.keyboard.max.is_some_and(|max| max > 0) {
            "keyboard-brightness-symbolic".into()
        } else {
            "plugged-into-power-symbolic".into()
        }
    }

    fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.popup.is_open(cx) {
            // What may have changed without telling.
            self.levels.read_keyboard.send(()).ok();
            self.profiles.unbounded_send(PowerProfileRequest::Get).ok();
            self.look_at_gpus.send(()).ok();
            if self.charging_limit.is_none() {
                self.read_charging_limit(cx);
            }
        }
        let applet = cx.entity();
        self.popup.toggle(&self.applet, window, cx, |_, cx| {
            cx.new(|cx| Menu::new(applet, cx))
        });
    }
}

impl Render for Battery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let color = rgba(theme.background(theme.frosted_applets).on);
        let accent = rgba(theme.accent_color());
        let horizontal = self.applet.is_horizontal();

        let mut button = self.applet.button("battery", cx);
        if !horizontal {
            button = button.flex_col().h_auto().w_full();
        }
        if let Some(path) = lookup_icon(&self.panel_icon_name()) {
            button = button.child(icon(path, self.applet.icon_size(true), color));
        }
        if let Some(BatteryReading::Present { percent, .. }) = self.battery
            && self.config.show_percentage
        {
            button = button
                .gap(self.applet.padding().1)
                .px(self.applet.padding().0)
                .child(self.applet.text(format!("{percent:.0}%")));
        }
        let button = button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| this.toggle_popup(window, cx)),
        );

        // A dot shows that a discrete GPU is awake, on the edge of the screen.
        let mut content = div().flex().relative().child(button);
        if !self.gpus.is_empty() {
            let dot = div().size(px(4.0)).rounded_full().bg(accent);
            let edge = div().absolute().flex().justify_center().items_center();
            let edge = match self.applet.anchor {
                PanelAnchor::Top => edge.top(px(2.0)).left_0().right_0(),
                PanelAnchor::Bottom => edge.bottom(px(2.0)).left_0().right_0(),
                PanelAnchor::Left => edge.left(px(2.0)).top_0().bottom_0(),
                PanelAnchor::Right => edge.right(px(2.0)).top_0().bottom_0(),
            };
            content = content.child(edge.child(dot));
        }
        autosize(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_shows_the_charge() {
        let name = |p, b, l| battery_icon_name(p, b, l);
        assert_eq!(
            name(99.0, true, false),
            "cosmic-applet-battery-level-100-symbolic"
        );
        assert_eq!(
            name(99.0, false, true),
            "cosmic-applet-battery-level-80-limited-charging-symbolic"
        );
        assert_eq!(
            name(3.0, true, false),
            "cosmic-applet-battery-level-0-symbolic"
        );
    }

    #[test]
    fn coarse_screens_move_in_their_own_steps() {
        assert_eq!(screen_fraction(0, 10), 0.05);
        assert_eq!(screen_fraction(500, 1000), 0.5);
        assert_eq!(screen_fraction(0, 1000), 0.01);
        assert_eq!(snap_screen_level(7, 10), 7);
        assert_eq!(snap_screen_level(37, 1000), 37);
    }
}
