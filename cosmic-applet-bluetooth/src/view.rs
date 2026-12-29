// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The applet's popup.

use std::collections::HashMap;

use cosmic_gpui::applet::{menu_button, menu_divider, menu_row, popup_container};
use cosmic_gpui::{
    Button, ButtonKind, CosmicTheme, icon, lookup_icon, rgba, scroll, spinner, switch, title3,
};
use gpui::{AnyElement, App, Context, Entity, Window, div, prelude::*, px};

use crate::app::Bluetooth;
use crate::bluetooth::{BluerDevice, BluerDeviceStatus, BluerRequest};
use crate::fl;

/// Above this many rows the list of other devices scrolls.
const SCROLL_AFTER: usize = 10;
const SCROLL_HEIGHT: f32 = 300.0;

pub struct Menu {
    applet: Entity<Bluetooth>,
}

fn symbol(name: &str, size: f32, cx: &App) -> Option<AnyElement> {
    let theme = CosmicTheme::get(cx);
    let color = rgba(theme.background(theme.frosted_applets).on);
    lookup_icon(name).map(|path| icon(path, px(size), color))
}

fn battery_icon(percent: u8) -> &'static str {
    match percent {
        0..20 => "battery-caution-symbolic",
        20..40 => "battery-low-symbolic",
        _ => "battery-symbolic",
    }
}

/// What clicking a device in the list of known devices asks for.
fn click_request(device: &BluerDevice) -> Option<BluerRequest> {
    let address = device.address;
    match device.status {
        BluerDeviceStatus::Connected => Some(BluerRequest::DisconnectDevice(address)),
        BluerDeviceStatus::Disconnected => Some(BluerRequest::PairDevice(address)),
        BluerDeviceStatus::Paired => Some(BluerRequest::ConnectDevice(address)),
        BluerDeviceStatus::Connecting => Some(BluerRequest::CancelConnect(address)),
        BluerDeviceStatus::Disconnecting | BluerDeviceStatus::Pairing => None,
    }
}

/// The icon and name of a device, followed by whatever goes at its end.
fn device_content(device: &BluerDevice, cx: &App) -> gpui::Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(12.0))
        .children(symbol(device.icon, 16.0, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(device.name.clone()),
        )
}

impl Menu {
    pub fn new(applet: Entity<Bluetooth>, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| this.applet.update(cx, |applet, _| applet.menu_closed()))
            .detach();
        Self { applet }
    }

    fn row(
        &self,
        id: usize,
        content: impl IntoElement,
        request: Option<BluerRequest>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(request) = request else {
            return menu_row(cx).child(content).into_any_element();
        };
        let applet = self.applet.clone();
        menu_button(("device", id), cx)
            .child(content)
            .on_click(move |_, _, cx| {
                applet.update(cx, |applet, cx| applet.request(request.clone(), cx));
            })
            .into_any_element()
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let applet = self.applet.read(cx);
        let confirmation = applet.confirmation.as_ref()?;
        let device = confirmation.device.clone();
        let pin = confirmation.pin.clone();
        let question = fl!(
            "confirm-pin",
            HashMap::from([("deviceName", device.name.clone())])
        );
        let answer = |label: String, kind: ButtonKind, accept: bool| {
            let applet = self.applet.clone();
            Button::new(if accept { "confirm" } else { "cancel" }, label)
                .kind(kind)
                .on_click(move |_, _, cx| {
                    applet.update(cx, |applet, cx| applet.answer(accept, cx));
                })
        };
        let cancel = answer(fl!("cancel"), ButtonKind::Standard, false);
        let confirm = answer(fl!("confirm"), ButtonKind::Suggested, true);
        Some(
            div()
                .flex()
                .flex_col()
                .child(menu_row(cx).child(device_content(&device, cx)))
                .child(menu_row(cx).child(div().w_full().child(question)))
                .child(menu_row(cx).justify_center().child(title3(pin)))
                .child(menu_row(cx).justify_center().child(cancel).child(confirm))
                .into_any_element(),
        )
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let applet = self.applet.read(cx);
        let enabled = applet.state.bluetooth_enabled;
        let show_visible = applet.show_visible_devices;
        let asked_about = applet.confirmation.as_ref().map(|c| c.device.address);
        // The device which waits for its PIN is shown with the question.
        let devices: Vec<BluerDevice> = applet
            .state
            .devices
            .iter()
            .filter(|device| Some(device.address) != asked_about)
            .cloned()
            .collect();
        let theme = CosmicTheme::get(cx);
        let color = rgba(theme.background(theme.frosted_applets).on);

        let toggle = switch("bluetooth", enabled, cx).on_click({
            let applet = self.applet.clone();
            move |_, _, cx| {
                applet.update(cx, |applet, cx| {
                    applet.request(BluerRequest::SetBluetoothEnabled(!enabled), cx);
                });
            }
        });
        let mut content = vec![
            menu_row(cx)
                .child(div().flex_1().child(fl!("bluetooth")))
                .child(toggle)
                .into_any_element(),
        ];

        let known: Vec<_> = devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.status != BluerDeviceStatus::Disconnected)
            .collect();
        if !known.is_empty() {
            content.push(menu_divider(cx).into_any_element());
        }
        for (index, device) in known {
            let battery = device.battery_percent.map(|percent| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.0))
                    .children(symbol(battery_icon(percent), 14.0, cx))
                    .child(format!("{percent}%"))
            });
            let status = match device.status {
                BluerDeviceStatus::Connected => Some(fl!("connected").into_any_element()),
                BluerDeviceStatus::Connecting
                | BluerDeviceStatus::Disconnecting
                | BluerDeviceStatus::Pairing => {
                    Some(spinner(("busy", index), color).into_any_element())
                }
                BluerDeviceStatus::Paired | BluerDeviceStatus::Disconnected => None,
            };
            let row = device_content(device, cx)
                .children(battery)
                .children(status);
            content.push(self.row(index, row, click_request(device), cx));
        }

        if enabled {
            let arrow = if show_visible {
                "go-up-symbolic"
            } else {
                "go-down-symbolic"
            };
            content.push(menu_divider(cx).into_any_element());
            content.push(
                menu_button("other-devices", cx)
                    .child(div().flex_1().child(fl!("other-devices")))
                    .children(symbol(arrow, 16.0, cx))
                    .on_click({
                        let applet = self.applet.clone();
                        move |_, _, cx| {
                            applet.update(cx, |applet, cx| {
                                applet.show_visible_devices = !applet.show_visible_devices;
                                cx.notify();
                            });
                        }
                    })
                    .into_any_element(),
            );
        }

        let mut others: Vec<AnyElement> = Vec::new();
        others.extend(self.confirmation(cx));
        let mut rows = if asked_about.is_some() { 5 } else { 0 };
        if show_visible && enabled {
            for (index, device) in devices.iter().enumerate().filter(|(_, d)| {
                matches!(
                    d.status,
                    BluerDeviceStatus::Disconnected | BluerDeviceStatus::Pairing
                ) && (d.has_name() || d.is_known_device_type())
            }) {
                // Offset, as a device which is pairing is in both lists.
                let id = devices.len() + index;
                let request = Some(BluerRequest::PairDevice(device.address));
                others.push(self.row(id, device_content(device, cx), request, cx));
                rows += 1;
            }
        }
        let others = div().flex().flex_col().children(others);
        content.push(if rows > SCROLL_AFTER {
            scroll("others", others)
                .h(px(SCROLL_HEIGHT))
                .into_any_element()
        } else {
            others.into_any_element()
        });

        content.push(menu_divider(cx).into_any_element());
        content.push(
            menu_button("settings", cx)
                .child(fl!("settings"))
                .on_click({
                    let applet = self.applet.clone();
                    move |_, window, cx| {
                        applet.update(cx, |applet, cx| applet.open_settings(window, cx));
                    }
                })
                .into_any_element(),
        );
        popup_container(div().flex().flex_col().children(content), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_icon_follows_the_charge() {
        assert_eq!(battery_icon(5), "battery-caution-symbolic");
        assert_eq!(battery_icon(20), "battery-low-symbolic");
        assert_eq!(battery_icon(40), "battery-symbolic");
    }
}
