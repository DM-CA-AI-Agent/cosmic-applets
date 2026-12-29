// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-or-later

//! The applet's popup.

use cosmic_gpui::applet::{menu_button, menu_divider, menu_row, popup_container};
use cosmic_gpui::{
    Button, ButtonKind, CosmicTheme, TextInput, TextInputEvent, icon, lookup_icon, rgba, spinner,
    switch,
};
use gpui::{
    AnyElement, App, Context, Entity, Focusable, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use nmrs::ActiveConnectionState;
use secure_string::SecureString;

use crate::state::{
    AccessPoint, ActiveConnectionInfo, ConnectionSettings, DeviceState, NetworkType,
    NewConnectionState, wifi_icon,
};
use crate::{Network, fl};

const MAX_LIST_HEIGHT: f32 = 300.0;

/// The fields of the password form on show. The passwords live only here.
struct Form {
    /// Which network or VPN the form is for.
    key: SharedString,
    identity: Option<Entity<TextInput>>,
    password: Entity<TextInput>,
    _submit: Subscription,
}

pub struct Menu {
    applet: Entity<Network>,
    wifi_form: Option<Form>,
    vpn_form: Option<Form>,
}

fn symbol(name: &str, size: f32, cx: &App) -> Option<AnyElement> {
    let theme = CosmicTheme::get(cx);
    let color = rgba(theme.background(theme.frosted_applets).on);
    lookup_icon(name).map(|path| icon(path, px(size), color))
}

fn small(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(12.0)).child(text.into())
}

fn busy(id: impl Into<gpui::ElementId>, cx: &App) -> impl IntoElement {
    spinner(id, rgba(CosmicTheme::get(cx).accent_color()))
}

/// A name over its address, without the subnet mask.
fn name_and_address(name: &str, ip4_address: &Option<String>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(div().truncate().child(name.to_string()))
        .children(ip4_address.as_ref().map(|address| {
            let address = address.split('/').next().unwrap_or(address);
            small(format!("{}: {address}", fl!("ipv4")))
        }))
}

fn speed_text(speed: u32) -> String {
    let scaled = |unit: u32| {
        let value = f64::from(speed) / f64::from(unit);
        if value.fract() == 0.0 {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        }
    };
    if speed >= 1_000_000 {
        format!("{} {}", scaled(1_000_000), fl!("terabits-per-second"))
    } else if speed >= 1_000 {
        format!("{} {}", scaled(1_000), fl!("gigabits-per-second"))
    } else {
        format!("{speed} {}", fl!("megabits-per-second"))
    }
}

/// A heading which unfolds a list.
fn unfolder(id: &'static str, label: String, open: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let arrow = if open {
        "go-up-symbolic"
    } else {
        "go-down-symbolic"
    };
    menu_button(id, cx)
        .child(div().flex_1().child(label))
        .children(symbol(arrow, 16.0, cx))
}

fn scrolling(id: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    div()
        .id(id)
        .max_h(px(MAX_LIST_HEIGHT))
        .overflow_y_scroll()
        .children(rows)
        .into_any_element()
}

fn divider(cx: &App) -> AnyElement {
    menu_divider(cx).into_any_element()
}

/// The part of the popup around a form, centred.
fn panel() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .px(px(24.0))
        .py(px(8.0))
}

/// A password field with a button which reveals it.
fn password_row(input: &Entity<TextInput>, cx: &App) -> AnyElement {
    let revealed = input.read(cx).is_revealed();
    let eye = if revealed {
        "image-red-eye-symbolic"
    } else {
        "document-properties-symbolic"
    };
    let toggled = input.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .child(div().flex_1().min_w_0().child(input.clone()))
        .child(
            div()
                .id("reveal-password")
                .flex_none()
                .cursor_pointer()
                .children(symbol(eye, 16.0, cx))
                .on_click(move |_, _, cx| {
                    toggled.update(cx, |input, cx| input.set_revealed(!revealed, cx));
                }),
        )
        .into_any_element()
}

/// Takes the password out of `input`, leaving nothing behind.
fn take_password(input: &Entity<TextInput>, cx: &mut App) -> SecureString {
    input.update(cx, |input, cx| {
        let password = SecureString::from(input.text().to_string());
        input.clear(cx);
        password
    })
}

impl Menu {
    pub fn new(applet: Entity<Network>, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        Self {
            applet,
            wifi_form: None,
            vpn_form: None,
        }
    }

    fn submit_wifi(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.wifi_form else {
            return;
        };
        let identity = form
            .identity
            .as_ref()
            .map(|input| input.read(cx).text().to_string())
            .unwrap_or_default();
        let password = take_password(&form.password, cx);
        self.applet.update(cx, |applet, cx| {
            applet.connect_with_password(identity, password, cx);
        });
    }

    fn submit_vpn(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.vpn_form else {
            return;
        };
        let password = take_password(&form.password, cx);
        self.applet
            .update(cx, |applet, cx| applet.send_vpn_password(password, cx));
    }

    fn form(
        key: SharedString,
        identity: bool,
        submit: fn(&mut Self, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Form {
        let identity = identity.then(|| cx.new(|cx| TextInput::new("", cx)));
        let password = cx.new(|cx| TextInput::password("", cx));
        let _submit = cx.subscribe(&password, move |this, _, event, cx| {
            if *event == TextInputEvent::Submitted {
                submit(this, cx);
            }
        });
        let first = identity.as_ref().unwrap_or(&password);
        window.focus(&first.focus_handle(cx), cx);
        Form {
            key,
            identity,
            password,
            _submit,
        }
    }

    /// Makes the fields of the forms which are asked for, and drops the others.
    fn sync_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let applet = self.applet.read(cx);
        let wifi = match &applet.new_connection {
            Some(NewConnectionState::EnterPassword { access_point, .. })
                if applet.show_visible_networks =>
            {
                Some((
                    SharedString::from(access_point.ssid.to_string()),
                    access_point.network_type == NetworkType::Eap,
                ))
            }
            _ => None,
        };
        let vpn = applet
            .state
            .nm
            .requested_vpn
            .as_ref()
            .map(|request| SharedString::from(request.uuid.to_string()));

        match wifi {
            Some((key, identity)) => {
                if self.wifi_form.as_ref().is_none_or(|form| form.key != key) {
                    let form = Self::form(key, identity, Self::submit_wifi, window, cx);
                    self.wifi_form = Some(form);
                }
            }
            None => self.wifi_form = None,
        }
        match vpn {
            Some(key) => {
                if self.vpn_form.as_ref().is_none_or(|form| form.key != key) {
                    let form = Self::form(key, false, Self::submit_vpn, window, cx);
                    self.vpn_form = Some(form);
                }
            }
            None => self.vpn_form = None,
        }
    }

    /// The connections which are up: VPNs and cables in `rows`, Wi-Fi returned.
    fn active(&self, rows: &mut Vec<AnyElement>, cx: &App) -> Vec<AnyElement> {
        let applet = self.applet.read(cx);
        let device = applet.active_device.as_ref().and_then(|interface| {
            applet
                .state
                .nm
                .devices
                .iter()
                .find(|device| &device.interface == interface)
        });
        let mut wifi = Vec::new();
        for (index, connection) in applet.state.nm.nm_state.active_conns.iter().enumerate() {
            if device.is_some_and(|device| {
                device
                    .active_connection
                    .as_ref()
                    .is_none_or(|active| active.0.id != connection.name())
            }) {
                continue;
            }
            match connection {
                ActiveConnectionInfo::Vpn {
                    name, ip4_address, ..
                } => {
                    rows.push(
                        menu_row(cx)
                            .children(symbol("network-vpn-symbolic", 40.0, cx))
                            .child(name_and_address(name, ip4_address))
                            .child(fl!("connected"))
                            .into_any_element(),
                    );
                    rows.push(divider(cx));
                }
                ActiveConnectionInfo::Wired {
                    name,
                    speed,
                    ip4_address,
                    ..
                } => {
                    rows.push(
                        menu_row(cx)
                            .children(symbol("network-wired-symbolic", 40.0, cx))
                            .child(name_and_address(name, ip4_address))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .child(fl!("connected"))
                                    .children((*speed > 0).then(|| small(speed_text(*speed)))),
                            )
                            .into_any_element(),
                    );
                    rows.push(divider(cx));
                }
                ActiveConnectionInfo::WiFi {
                    name,
                    ip4_address,
                    state,
                    strength,
                    hw_address,
                    ..
                } => {
                    let mut row = menu_button(("active-wifi", index), cx)
                        .children(symbol(wifi_icon(*strength), 24.0, cx))
                        .child(name_and_address(name, ip4_address));
                    match state {
                        ActiveConnectionState::Activating | ActiveConnectionState::Deactivating => {
                            row = row.child(busy(("active-busy", index), cx));
                        }
                        ActiveConnectionState::Activated => row = row.child(fl!("connected")),
                        _ => {}
                    }
                    if applet.state.failed_known_ssids.contains(name.as_str()) {
                        row = row.child(self.retry(("retry-active", index), name, hw_address, cx));
                    }
                    let entity = self.applet.clone();
                    let (name, hw_address) = (name.clone(), hw_address.clone());
                    wifi.push(
                        row.on_click(move |_, _, cx| {
                            entity.update(cx, |applet, cx| {
                                applet.disconnect(&name, &hw_address, cx);
                            });
                        })
                        .into_any_element(),
                    );
                }
            }
        }
        wifi
    }

    fn retry(
        &self,
        id: impl Into<gpui::ElementId>,
        name: &str,
        hw_address: &str,
        cx: &App,
    ) -> AnyElement {
        let entity = self.applet.clone();
        let (name, hw_address) = (name.to_string(), hw_address.to_string());
        div()
            .id(id)
            .flex_none()
            .p(px(4.0))
            .rounded_full()
            .children(symbol("view-refresh-symbolic", 16.0, cx))
            .on_click(move |_, _, cx| {
                // Not also the row behind.
                cx.stop_propagation();
                entity.update(cx, |applet, cx| applet.retry(&name, &hw_address, cx));
            })
            .into_any_element()
    }

    fn toggle(
        &self,
        id: &'static str,
        label: String,
        on: bool,
        set: fn(&mut Network, bool, &mut Context<Network>),
        cx: &App,
    ) -> AnyElement {
        let entity = self.applet.clone();
        menu_row(cx)
            .child(div().flex_1().child(label))
            .child(switch(id, on, cx).on_click(move |_, _, cx| {
                entity.update(cx, |applet, cx| set(applet, !on, cx));
            }))
            .into_any_element()
    }

    fn vpns(&self, rows: &mut Vec<AnyElement>, cx: &App) {
        let applet = self.applet.read(cx);
        let nm = &applet.state.nm;
        if nm.known_vpns.is_empty() {
            return;
        }
        rows.push(divider(cx));

        if let (Some(request), Some(form)) = (&nm.requested_vpn, &self.vpn_form) {
            let name = request
                .description
                .clone()
                .unwrap_or_else(|| request.uuid.to_string());
            let entity = self.applet.clone();
            let input = form.password.clone();
            rows.push(
                panel()
                    .child(name)
                    .child(password_row(&form.password, cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(24.0))
                            .child(Button::new("cancel-vpn", fl!("cancel")).on_click(
                                move |_, _, cx| {
                                    input.update(cx, |input, cx| input.clear(cx));
                                    entity.update(cx, |applet, cx| applet.cancel_vpn(cx));
                                },
                            ))
                            .child(self.connect_vpn_button(cx)),
                    )
                    .into_any_element(),
            );
        }

        let entity = self.applet.clone();
        rows.push(
            unfolder(
                "vpn-list",
                fl!("vpn-connections"),
                applet.show_available_vpns,
                cx,
            )
            .on_click(move |_, _, cx| {
                entity.update(cx, |applet, cx| {
                    applet.show_available_vpns = !applet.show_available_vpns;
                    cx.notify();
                });
            })
            .into_any_element(),
        );
        if !applet.show_available_vpns {
            return;
        }
        let list = nm
            .known_vpns
            .iter()
            .enumerate()
            .map(|(index, (uuid, connection))| {
                let (ConnectionSettings::Vpn { id } | ConnectionSettings::Wireguard { id }) =
                    connection;
                let active = nm.nm_state.active_conns.iter().any(
                    |conn| matches!(conn, ActiveConnectionInfo::Vpn { name, .. } if name == id),
                );
                let pending = nm
                    .pending_vpn
                    .as_ref()
                    .is_some_and(|pending| pending.uuid.as_ref() == uuid.as_ref());
                let mut row = menu_button(("vpn", index), cx)
                    .children(symbol("network-vpn-symbolic", 24.0, cx))
                    .child(div().flex_1().min_w_0().truncate().child(id.clone()))
                    .children(active.then(|| fl!("connected")))
                    .children(pending.then(|| busy(("vpn-busy", index), cx)));
                if !pending {
                    let entity = self.applet.clone();
                    let uuid = uuid.clone();
                    row = row.on_click(move |_, _, cx| {
                        entity.update(cx, |applet, cx| applet.activate_vpn(&uuid, !active, cx));
                    });
                }
                row.into_any_element()
            })
            .collect();
        rows.push(scrolling("vpns", list));
    }

    fn connect_vpn_button(&self, _: &App) -> impl IntoElement {
        let applet = self.applet.clone();
        let input = self.vpn_form.as_ref().map(|form| form.password.clone());
        Button::new("connect-vpn", fl!("connect"))
            .kind(ButtonKind::Suggested)
            .on_click(move |_, _, cx| {
                if let Some(input) = &input {
                    let password = take_password(input, cx);
                    applet.update(cx, |applet, cx| applet.send_vpn_password(password, cx));
                }
            })
    }

    fn known(&self, cx: &App) -> Vec<AnyElement> {
        let applet = self.applet.read(cx);
        let device = applet.active_device.as_ref().and_then(|interface| {
            applet
                .state
                .nm
                .devices
                .iter()
                .find(|device| &device.interface == interface)
        });
        let mut rows = Vec::new();
        for (index, known) in applet
            .state
            .nm
            .nm_state
            .known_access_points
            .iter()
            .enumerate()
        {
            // Those which are up are listed with the active connections.
            if known.state == DeviceState::Activated
                || device.is_some_and(|device| {
                    device
                        .known_connections
                        .iter()
                        .all(|connection| connection.id != *known.ssid)
                })
            {
                continue;
            }
            let signal = if known.working {
                "network-wireless-acquiring-symbolic"
            } else if known.state == DeviceState::Unavailable {
                "network-wireless-disconnected-symbolic"
            } else {
                wifi_icon(known.strength)
            };
            let mut row = menu_button(("known", index), cx)
                .children(symbol(signal, 24.0, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(known.ssid.to_string()),
                )
                .children(known.working.then(|| busy(("known-busy", index), cx)));
            if applet
                .state
                .failed_known_ssids
                .contains(known.ssid.as_ref())
            {
                row = row.child(self.retry(
                    ("retry-known", index),
                    &known.ssid,
                    &known.hw_address.to_string(),
                    cx,
                ));
            }
            if matches!(
                known.state,
                DeviceState::Failed
                    | DeviceState::Unknown
                    | DeviceState::Unmanaged
                    | DeviceState::Disconnected
                    | DeviceState::NeedAuth
            ) {
                let entity = self.applet.clone();
                let known = known.clone();
                row = row.on_click(move |_, _, cx| {
                    entity.update(cx, |applet, cx| applet.connect_known(&known, cx));
                });
            }
            rows.push(row.into_any_element());
        }
        rows
    }

    /// The networks in range which are not saved.
    fn visible(&self, cx: &App) -> AnyElement {
        let applet = self.applet.read(cx);
        let nm = &applet.state.nm.nm_state;
        let rows = nm
            .wireless_access_points
            .iter()
            .filter(|ap| {
                let active = nm.active_conns.iter().any(|connection| {
                    ap.ssid.as_ref() == connection.name()
                        && ap.hw_address == crate::state::active_conn_hw_address(connection)
                });
                let known = nm.known_access_points.iter().any(|known| {
                    ap.network_type == known.network_type
                        && ap.hw_address == known.hw_address
                        && ap.ssid == known.ssid
                });
                !active && !known
            })
            .enumerate()
            .map(|(index, ap)| {
                let entity = self.applet.clone();
                let ap: AccessPoint = ap.clone();
                menu_button(("visible", index), cx)
                    .children(symbol(wifi_icon(ap.strength), 16.0, cx))
                    .child(div().min_w_0().truncate().child(ap.ssid.to_string()))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |applet, cx| applet.select_access_point(ap.clone(), cx));
                    })
                    .into_any_element()
            })
            .collect();
        scrolling("visible-networks", rows)
    }

    fn cancel_button(&self) -> impl IntoElement {
        let entity = self.applet.clone();
        let password = self.wifi_form.as_ref().map(|form| form.password.clone());
        Button::new("cancel", fl!("cancel")).on_click(move |_, _, cx| {
            if let Some(password) = &password {
                password.update(cx, |input, cx| input.clear(cx));
            }
            entity.update(cx, |applet, cx| {
                applet.new_connection = None;
                cx.notify();
            });
        })
    }

    /// Where the attempt to join a network has got to.
    fn attempt(
        &self,
        attempt: &NewConnectionState,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let ssid = attempt.access_point().ssid.to_string();
        let icon_name = if matches!(attempt, NewConnectionState::Failure(_)) {
            "network-wireless-error-symbolic"
        } else {
            "network-wireless-acquiring-symbolic"
        };
        let title = menu_row(cx)
            .children(symbol(icon_name, 24.0, cx))
            .child(div().flex_1().min_w_0().truncate().child(ssid));
        match attempt {
            NewConnectionState::Waiting(_) => {
                rows.push(title.child(busy("joining", cx)).into_any_element());
            }
            NewConnectionState::EnterPassword {
                access_point,
                description,
            } => {
                rows.push(title.into_any_element());
                let Some(form) = &self.wifi_form else {
                    return;
                };
                let identity = form.identity.clone().map(|input| {
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(fl!("identity"))
                        .child(input)
                });
                let connect = Button::new("connect", fl!("connect"))
                    .kind(ButtonKind::Suggested)
                    .on_click(cx.listener(|this, _, _, cx| this.submit_wifi(cx)));
                rows.push(
                    panel()
                        .children(identity)
                        .child(fl!("enter-password"))
                        .children(description.clone())
                        .child(password_row(&form.password, cx))
                        .children(access_point.wps_push.then(|| fl!("router-wps-button")))
                        .child(
                            div()
                                .flex()
                                .gap(px(24.0))
                                .child(self.cancel_button())
                                .child(connect),
                        )
                        .into_any_element(),
                );
            }
            NewConnectionState::Failure(access_point) => {
                rows.push(title.into_any_element());
                let entity = self.applet.clone();
                let access_point = access_point.clone();
                let again = Button::new("again", fl!("connect"))
                    .kind(ButtonKind::Suggested)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |applet, cx| {
                            applet.select_access_point(access_point.clone(), cx);
                        });
                    });
                rows.push(
                    panel()
                        .child(fl!("unable-to-connect"))
                        .child(fl!("check-wifi-connection"))
                        .child(
                            div()
                                .flex()
                                .gap(px(24.0))
                                .child(self.cancel_button())
                                .child(again),
                        )
                        .into_any_element(),
                );
            }
        }
    }

    fn rows(&self, rows: &mut Vec<AnyElement>, cx: &mut Context<Self>) {
        let mut wifi = self.active(rows, cx);
        let applet = self.applet.read(cx);
        let nm = &applet.state.nm.nm_state;
        let (airplane, wifi_on) = (nm.airplane_mode, nm.wifi_enabled);
        let has_vpns = !applet.state.nm.known_vpns.is_empty();
        let active_device = applet.active_device.clone();
        let wifi_devices: Vec<_> = applet
            .state
            .nm
            .devices
            .iter()
            .map(|device| (device.interface.clone(), device.active_connection.is_some()))
            .collect();
        let show_visible = applet.show_visible_networks;
        let attempt = applet.new_connection.clone();

        if let Some(interface) = &active_device {
            let entity = self.applet.clone();
            rows.push(
                menu_button("back", cx)
                    .children(symbol("go-previous-symbolic", 16.0, cx))
                    .child(div().flex_1().child(interface.clone()))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |applet, cx| {
                            applet.active_device = None;
                            cx.notify();
                        });
                    })
                    .into_any_element(),
            );
        } else {
            rows.push(self.toggle(
                "airplane-mode",
                fl!("airplane-mode"),
                airplane,
                Network::set_airplane_mode,
                cx,
            ));
            rows.push(divider(cx));
            rows.push(self.toggle("wifi", fl!("wifi"), wifi_on, Network::set_wifi, cx));
        }

        if airplane {
            rows.push(divider(cx));
            rows.push(
                panel()
                    .children(symbol("airplane-mode-symbolic", 48.0, cx))
                    .child(fl!("airplane-mode-on"))
                    .child(small(fl!("turn-off-airplane-mode")))
                    .into_any_element(),
            );
            // VPNs stay usable over a cable.
            self.vpns(rows, cx);
            return;
        }
        if !wifi_on && has_vpns {
            self.vpns(rows, cx);
            return;
        }

        rows.push(divider(cx));
        if wifi_devices.len() > 1 && active_device.is_none() {
            for (index, (interface, connected)) in wifi_devices.into_iter().enumerate() {
                let entity = self.applet.clone();
                rows.push(
                    menu_button(("device", index), cx)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .child(interface.clone())
                                .child(small("Adapter")),
                        )
                        .children(connected.then(|| fl!("connected")))
                        .children(symbol("go-next-symbolic", 16.0, cx))
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |applet, cx| {
                                applet.active_device = Some(interface.clone());
                                cx.notify();
                            });
                        })
                        .into_any_element(),
                );
            }
            return;
        }

        wifi.extend(self.known(cx));
        if !wifi.is_empty() {
            rows.append(&mut wifi);
            rows.push(divider(cx));
        }

        let entity = self.applet.clone();
        rows.push(
            unfolder(
                "visible",
                fl!("visible-wireless-networks"),
                show_visible,
                cx,
            )
            .on_click(move |_, _, cx| {
                entity.update(cx, |applet, cx| {
                    applet.new_connection = None;
                    applet.show_visible_networks = !applet.show_visible_networks;
                    cx.notify();
                });
            })
            .into_any_element(),
        );
        if show_visible {
            match &attempt {
                Some(attempt) => self.attempt(attempt, rows, cx),
                None => rows.push(self.visible(cx)),
            }
        }
        // With Wi-Fi off and no VPN there is nothing to add.
        if !show_visible || wifi_on {
            self.vpns(rows, cx);
        }
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_forms(window, cx);
        let mut rows = Vec::new();
        self.rows(&mut rows, cx);
        rows.push(divider(cx));
        let applet = self.applet.clone();
        rows.push(
            menu_button("settings", cx)
                .child(fl!("settings"))
                .on_click(move |_, window, cx| {
                    applet.update(cx, |applet, cx| applet.open_settings(window, cx));
                })
                .into_any_element(),
        );
        popup_container(div().flex().flex_col().children(rows), cx)
    }
}
