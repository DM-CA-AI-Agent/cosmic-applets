// SPDX-License-Identifier: GPL-3.0-or-later

//! The network icon in the panel, and what its popup does.

use std::process::Command as Process;

use cosmic_gpui::applet::{Applet, Popup, autosize, launch, launch_activated};
use cosmic_gpui::lookup_icon;
use futures::{StreamExt, channel::mpsc::UnboundedSender};
use gpui::{Context, MouseButton, Window, prelude::*};
use nmrs::ActiveConnectionState;
use secure_string::SecureString;

use crate::localize::localize;
use crate::service::{Command, Event};
use crate::state::{
    AccessPoint, AgentSetting, NetworkType, NewConnectionState, NmAgentEvent, PendingVpn,
    PendingVpnAction, RequestedVpn, State, active_conn_hw_address, same_access_point,
};
use crate::view::Menu;

mod localize;
mod service;
mod state;
mod view;

const APP_ID: &str = "com.system76.CosmicAppletNetwork";

pub fn run() {
    localize();
    Applet::from_env().run(APP_ID, |applet, _, cx| {
        cx.new(|cx| Network::new(applet, cx))
    });
}

pub struct Network {
    applet: Applet,
    popup: Popup,
    pub state: State,
    pub show_visible_networks: bool,
    pub show_available_vpns: bool,
    pub new_connection: Option<NewConnectionState>,
    /// The interface whose networks are shown, when there are several.
    pub active_device: Option<String>,
    commands: UnboundedSender<Command>,
}

impl Network {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let (commands, mut events) = service::connect();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.apply(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            applet,
            popup: Popup::default(),
            state: State::default(),
            show_visible_networks: false,
            show_available_vpns: false,
            new_connection: None,
            active_device: None,
            commands,
        }
    }

    fn send(&self, command: Command) {
        self.commands.unbounded_send(command).ok();
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Snapshot(snapshot) => {
                if let Some(url) = self.state.apply_snapshot(*snapshot) {
                    let mut browser = Process::new("xdg-open");
                    browser.arg(url);
                    launch(browser);
                }
            }
            Event::ConnectionAttemptFinished {
                access_point,
                success,
            } => {
                if success {
                    self.state
                        .failed_known_ssids
                        .remove(access_point.ssid.as_ref());
                    self.new_connection = None;
                    self.show_visible_networks = false;
                } else {
                    self.state
                        .failed_known_ssids
                        .insert(access_point.ssid.clone());
                    self.new_connection = Some(NewConnectionState::Failure(access_point));
                }
            }
            Event::VpnOperationFinished { uuid, action } => {
                if self.state.nm.pending_vpn.as_ref().is_some_and(|pending| {
                    pending.uuid.as_ref() == uuid.as_ref() && pending.action == action
                }) {
                    self.state.nm.pending_vpn = None;
                    self.state.update_icon_name();
                }
            }
            Event::Agent(event) => self.agent_event(event),
        }
        cx.notify();
    }

    fn agent_event(&mut self, event: NmAgentEvent) {
        let (connection_uuid, connection_id, setting, responder) = match event {
            NmAgentEvent::RequestSecret {
                connection_uuid,
                connection_id,
                setting,
                responder,
            } => (connection_uuid, connection_id, setting, responder),
            NmAgentEvent::CancelGetSecrets => {
                self.new_connection = None;
                self.state.nm.requested_vpn = None;
                return;
            }
        };
        let description = (!connection_id.is_empty()).then_some(connection_id);

        if let Some(attempt) = &mut self.new_connection {
            let access_point = attempt.access_point().clone();
            let matches_ssid = matches!(
                &setting,
                AgentSetting::WifiPsk { ssid } if ssid == access_point.ssid.as_ref()
            );
            let matches_uuid = self
                .state
                .nm
                .ssid_to_uuid
                .get(access_point.ssid.as_ref())
                .is_some_and(|uuid| uuid.as_ref() == connection_uuid.as_str());
            if matches_ssid || matches_uuid {
                *attempt = NewConnectionState::EnterPassword {
                    access_point,
                    description,
                };
            }
        } else if self
            .state
            .nm
            .known_vpns
            .contains_key(connection_uuid.as_str())
        {
            let secret_keys = match setting {
                AgentSetting::Vpn { secret_keys } => secret_keys,
                _ => Vec::new(),
            };
            self.state.nm.requested_vpn = Some(RequestedVpn {
                uuid: connection_uuid.into(),
                description,
                responder,
                secret_keys,
            });
            return;
        }
        // A Wi-Fi password is sent with the next connection attempt instead,
        // so free NetworkManager from waiting for it.
        self.send(Command::ReleaseSecrets(responder));
    }

    pub fn set_airplane_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.state.nm.nm_state.airplane_mode = on;
        self.send(Command::SetAirplaneMode(on));
        cx.notify();
    }

    pub fn set_wifi(&mut self, on: bool, cx: &mut Context<Self>) {
        self.state.nm.nm_state.wifi_enabled = on;
        self.send(Command::SetWifi(on));
        cx.notify();
    }

    fn join(
        &mut self,
        access_point: AccessPoint,
        identity: Option<String>,
        password: Option<SecureString>,
    ) {
        self.send(Command::Connect {
            access_point,
            identity,
            password,
        });
    }

    /// Joins a network from the list of visible ones, asking for a password
    /// when one is needed.
    pub fn select_access_point(&mut self, access_point: AccessPoint, cx: &mut Context<Self>) {
        let known = self
            .state
            .nm
            .nm_state
            .known_access_points
            .iter()
            .any(|known| same_access_point(known, &access_point));
        if access_point.network_type == NetworkType::Open || known {
            self.new_connection = Some(NewConnectionState::Waiting(access_point.clone()));
            self.join(access_point, None, None);
        } else {
            self.new_connection = Some(NewConnectionState::EnterPassword {
                access_point,
                description: None,
            });
        }
        cx.notify();
    }

    pub fn connect_with_password(
        &mut self,
        identity: String,
        password: SecureString,
        cx: &mut Context<Self>,
    ) {
        if let Some(NewConnectionState::EnterPassword { access_point, .. }) =
            self.new_connection.take()
        {
            self.new_connection = Some(NewConnectionState::Waiting(access_point.clone()));
            self.join(access_point, Some(identity), Some(password));
        }
        cx.notify();
    }

    /// Joins a saved network.
    pub fn connect_known(&mut self, access_point: &AccessPoint, cx: &mut Context<Self>) {
        if let Some(found) = self
            .state
            .nm
            .nm_state
            .known_access_points
            .iter_mut()
            .find(|known| {
                known.ssid == access_point.ssid && known.hw_address == access_point.hw_address
            })
        {
            found.working = true;
            let access_point = found.clone();
            self.join(access_point, None, None);
        }
        cx.notify();
    }

    pub fn disconnect(&mut self, name: &str, hw_address: &str, cx: &mut Context<Self>) {
        self.new_connection = None;
        let hw_address = hw_address.parse().unwrap_or_default();
        let nm = &mut self.state.nm.nm_state;
        let interface = nm
            .known_access_points
            .iter()
            .find(|ap| ap.ssid.as_ref() == name && ap.hw_address == hw_address)
            .and_then(|ap| ap.interface.clone());
        for connection in &mut nm.active_conns {
            let matches =
                connection.name() == name && active_conn_hw_address(connection) == hw_address;
            if matches && let state::ActiveConnectionInfo::WiFi { state, .. } = connection {
                *state = ActiveConnectionState::Deactivating;
            }
        }
        self.send(Command::Disconnect { interface });
        cx.notify();
    }

    /// Forgets a saved network which would not come up, and joins it afresh.
    pub fn retry(&mut self, name: &str, hw_address: &str, cx: &mut Context<Self>) {
        let hw_address = hw_address.parse().unwrap_or_default();
        let matches = |ap: &&AccessPoint| ap.ssid.as_ref() == name && ap.hw_address == hw_address;
        let nm = &self.state.nm.nm_state;
        let found = nm
            .known_access_points
            .iter()
            .find(matches)
            .or_else(|| nm.wireless_access_points.iter().find(matches))
            .cloned();
        let Some(access_point) = found else {
            tracing::warn!("no access point for {name}");
            return;
        };
        self.show_visible_networks = true;
        self.send(Command::Reconnect(access_point));
        cx.notify();
    }

    pub fn activate_vpn(&mut self, uuid: &str, activate: bool, cx: &mut Context<Self>) {
        let uuid: std::sync::Arc<str> = uuid.into();
        let action = if activate {
            PendingVpnAction::Activate
        } else {
            PendingVpnAction::Deactivate
        };
        self.state.nm.pending_vpn = Some(PendingVpn {
            uuid: uuid.clone(),
            action,
        });
        self.state.update_icon_name();
        self.send(if activate {
            Command::ActivateVpn(uuid)
        } else {
            Command::DeactivateVpn(uuid)
        });
        cx.notify();
    }

    pub fn send_vpn_password(&mut self, password: SecureString, cx: &mut Context<Self>) {
        if let Some(request) = self.state.nm.requested_vpn.take() {
            self.send(Command::SendVpnSecrets {
                responder: request.responder,
                keys: request.secret_keys,
                password,
            });
        }
        cx.notify();
    }

    pub fn cancel_vpn(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.state.nm.requested_vpn.take() {
            self.send(Command::CancelSecrets(request.responder));
        }
        cx.notify();
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Process::new("cosmic-settings");
        command.arg("network");
        let launched = launch_activated(command, window, cx);
        cx.spawn(async move |this, cx| {
            launched.await;
            this.update(cx, |this, cx| this.popup.close(cx)).ok();
        })
        .detach();
    }

    fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.popup.is_open(cx) {
            self.show_visible_networks = false;
            self.send(Command::Refresh);
        }
        let applet = cx.entity();
        self.popup.toggle(&self.applet, window, cx, |_, cx| {
            cx.new(|cx| Menu::new(applet, cx))
        });
    }
}

impl Render for Network {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon(&self.state.icon_name) {
            Some(path) => self.applet.icon_button("network", path, cx),
            None => self.applet.text_button("network", "⇅", cx),
        };
        autosize(button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| this.toggle_popup(window, cx)),
        ))
    }
}
