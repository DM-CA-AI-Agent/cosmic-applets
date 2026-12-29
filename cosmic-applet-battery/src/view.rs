// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The applet's popup.

use std::path::PathBuf;
use std::time::Duration;

use cosmic_gpui::applet::{menu_button, menu_divider, menu_row, popup_container};
use cosmic_gpui::{CosmicTheme, Slider, icon, lookup_icon, rgba, switch};
use cosmic_services::upower::Battery as BatteryReading;
use gpui::{AnyElement, App, Context, Entity, Window, div, prelude::*, px};

use crate::app::Battery;
use crate::backend::Power;
use crate::fl;

pub struct Menu {
    applet: Entity<Battery>,
}

fn symbol(name: &str, size: f32, cx: &App) -> Option<AnyElement> {
    let theme = CosmicTheme::get(cx);
    let color = rgba(theme.background(theme.frosted_applets).on);
    lookup_icon(name).map(|path| icon(path, px(size), color))
}

fn caption(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div().text_size(px(12.0)).child(text.into())
}

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs > 60 {
        let min = secs / 60;
        if min > 60 {
            format!("{}:{:02}", min / 60, min % 60)
        } else {
            format!("{}{}", min, fl!("minutes"))
        }
    } else {
        format!("{}{}", secs, fl!("seconds"))
    }
}

impl Menu {
    pub fn new(applet: Entity<Battery>, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        Self { applet }
    }

    fn charge(&self, cx: &App) -> Option<AnyElement> {
        let applet = self.applet.read(cx);
        let Some(BatteryReading::Present {
            on_battery,
            percent,
            time_to_empty,
        }) = applet.battery
        else {
            return None;
        };
        let description = if !on_battery || time_to_empty.is_zero() {
            format!("{percent:.0}%")
        } else {
            format!(
                "{} {} ({percent:.0}%)",
                format_duration(time_to_empty),
                fl!("until-empty"),
            )
        };
        Some(
            menu_row(cx)
                .children(symbol(&applet.icon_name(), 24.0, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(fl!("battery"))
                        .child(caption(description)),
                )
                .into_any_element(),
        )
    }

    fn profile(
        &self,
        profile: Power,
        id: &'static str,
        name: String,
        description: String,
        cx: &App,
    ) -> AnyElement {
        let chosen = self.applet.read(cx).profile == profile;
        let applet = self.applet.clone();
        menu_button(id, cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(caption(description)),
            )
            .children(
                chosen
                    .then(|| symbol("emblem-ok-symbolic", 12.0, cx))
                    .flatten(),
            )
            .on_click(move |_, _, cx| applet.read(cx).set_profile(profile))
            .into_any_element()
    }

    /// An icon, a slider and a percentage.
    fn level(
        &self,
        id: &'static str,
        icon_name: &str,
        (level, max): (i32, i32),
        percent: f64,
        set: fn(&mut Battery, i32, &mut Context<Battery>),
        cx: &App,
    ) -> AnyElement {
        let applet = self.applet.clone();
        let fraction = level as f32 / max.max(1) as f32;
        let slider = Slider::new(id, fraction).on_change(move |value, _, cx| {
            let level = (value * max as f32).round() as i32;
            applet.update(cx, |applet, cx| set(applet, level, cx));
        });
        menu_row(cx)
            .children(symbol(icon_name, 24.0, cx))
            .child(slider)
            .child(
                div()
                    .w(px(44.0))
                    .flex_none()
                    .text_right()
                    .whitespace_nowrap()
                    .child(format!("{percent:.0}%")),
            )
            .into_any_element()
    }

    /// The discrete GPUs which are awake, and what is keeping them so.
    fn gpus(&self, rows: &mut Vec<AnyElement>, cx: &App) {
        let applet = self.applet.read(cx);
        if applet.gpus.is_empty() {
            return;
        }
        let theme = CosmicTheme::get(cx);
        rows.push(
            menu_row(cx)
                .child(div().flex_1().child(fl!("dgpu-running")))
                .child(
                    div()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(rgba(theme.accent_color())),
                )
                .into_any_element(),
        );
        rows.push(menu_divider(cx).into_any_element());

        let mut gpus: Vec<(&PathBuf, _)> = applet.gpus.iter().collect();
        gpus.sort_by_key(|(path, _)| *path);
        for (index, (path, gpu)) in gpus.into_iter().enumerate() {
            let Some(users) = &gpu.users else {
                continue;
            };
            let entity = self.applet.clone();
            let path = path.clone();
            let arrow = if gpu.unfolded {
                "go-down-symbolic"
            } else {
                "go-up-symbolic"
            };
            rows.push(
                menu_button(("gpu", index), cx)
                    .child(div().flex_1().min_w_0().child(fl!(
                        "dgpu-applications",
                        gpu_name = format!("\"{}\"", gpu.name.trim())
                    )))
                    .children(symbol(arrow, 14.0, cx))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |applet, cx| applet.toggle_gpu(&path, cx));
                    })
                    .into_any_element(),
            );
            if gpu.unfolded {
                let list = users.iter().map(|user| {
                    let icon = user
                        .icon
                        .as_deref()
                        .and_then(|name| symbol(name, 12.0, cx))
                        .unwrap_or_else(|| div().w(px(12.0)).into_any_element());
                    menu_row(cx).child(icon).child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(user.name.clone()))
                            .child(caption(user.secondary.clone())),
                    )
                });
                rows.push(
                    div()
                        .id(("gpu-users", index))
                        .max_h(px(300.0))
                        .overflow_y_scroll()
                        .children(list)
                        .into_any_element(),
                );
            }
            rows.push(menu_divider(cx).into_any_element());
        }
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = Vec::new();
        if let Some(charge) = self.charge(cx) {
            rows.push(charge);
            rows.push(menu_divider(cx).into_any_element());
        }
        rows.push(self.profile(
            Power::Battery,
            "profile-battery",
            fl!("battery"),
            fl!("battery-desc"),
            cx,
        ));
        rows.push(self.profile(
            Power::Balanced,
            "profile-balanced",
            fl!("balanced"),
            fl!("balanced-desc"),
            cx,
        ));
        rows.push(self.profile(
            Power::Performance,
            "profile-performance",
            fl!("performance"),
            fl!("performance-desc"),
            cx,
        ));
        rows.push(menu_divider(cx).into_any_element());

        let applet = self.applet.read(cx);
        let limit = applet.charging_limit.filter(|_| applet.has_battery());
        let screen = applet.screen.level.zip(applet.screen.max);
        let screen_percent = applet.screen_fraction().unwrap_or_default() * 100.0;
        let screen_icon = applet.screen_icon_name();
        let keyboard = applet
            .keyboard
            .level
            .zip(applet.keyboard.max.filter(|&max| max > 0));

        if let Some(limit) = limit {
            let applet = self.applet.clone();
            rows.push(
                menu_row(cx)
                    .child(div().flex_1().child(fl!("max-charge")))
                    .child(switch("max-charge", limit, cx).on_click(move |_, _, cx| {
                        applet.update(cx, |applet, cx| applet.set_charging_limit(!limit, cx));
                    }))
                    .into_any_element(),
            );
            rows.push(menu_divider(cx).into_any_element());
        }
        if let Some(screen) = screen {
            rows.push(self.level(
                "screen-brightness",
                &screen_icon,
                screen,
                screen_percent,
                Battery::set_screen_level,
                cx,
            ));
        }
        if let Some((level, max)) = keyboard {
            rows.push(self.level(
                "keyboard-brightness",
                "keyboard-brightness-symbolic",
                (level, max),
                100.0 * f64::from(level) / f64::from(max),
                Battery::set_keyboard_level,
                cx,
            ));
        }
        if screen.is_some() || keyboard.is_some() {
            rows.push(menu_divider(cx).into_any_element());
        }

        self.gpus(&mut rows, cx);

        let applet = self.applet.clone();
        rows.push(
            menu_button("settings", cx)
                .child(fl!("power-settings"))
                .on_click(move |_, window, cx| {
                    applet.update(cx, |applet, cx| applet.open_settings(window, cx));
                })
                .into_any_element(),
        );
        popup_container(div().flex().flex_col().children(rows), cx)
    }
}
