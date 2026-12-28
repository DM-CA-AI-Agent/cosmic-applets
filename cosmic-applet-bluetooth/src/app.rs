// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The applet's state and its icon in the panel.

use std::{process::Command, time::Duration};

use cosmic_gpui::applet::{Applet, Popup, autosize, launch_activated};
use cosmic_gpui::lookup_icon;
use futures::StreamExt;
use gpui::{Context, MouseButton, Window, div, prelude::*};
use tokio::sync::mpsc::Sender;

use crate::bluetooth::{
    self, BluerAgentEvent, BluerDevice, BluerDeviceStatus, BluerEvent, BluerRequest, BluerState,
    set_discovery, set_tick,
};
use crate::config;
use crate::view::Menu;

/// How often to look at the adapter, with the popup closed and open.
const IDLE_TICK: Duration = Duration::from_secs(10);
const OPEN_TICK: Duration = Duration::from_secs(3);

pub fn run() {
    Applet::from_env().run(config::APP_ID, |applet, _, cx| {
        cx.new(|cx| Bluetooth::new(applet, cx))
    });
}

pub struct Confirmation {
    pub device: BluerDevice,
    pub pin: String,
    answer: Sender<bool>,
}

pub struct Bluetooth {
    applet: Applet,
    popup: Popup,
    pub state: BluerState,
    requests: Option<Sender<BluerRequest>>,
    pub show_visible_devices: bool,
    pub confirmation: Option<Confirmation>,
}

impl Bluetooth {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let mut events = bluetooth::connect();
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
            state: BluerState::default(),
            requests: None,
            show_visible_devices: false,
            confirmation: None,
        }
    }

    fn apply(&mut self, event: BluerEvent, cx: &mut Context<Self>) {
        match event {
            BluerEvent::RequestResponse { state, err_msg, .. } => {
                if let Some(error) = err_msg {
                    tracing::error!(error, "bluetooth request failed");
                }
                self.state = state;
            }
            BluerEvent::Init { sender, state } => {
                self.requests = Some(sender);
                self.state = state;
            }
            BluerEvent::DevicesChanged { state } => self.state = state,
            BluerEvent::Finished => {
                // The panel starts the applet again.
                tracing::error!("lost the connection to BlueZ, exiting");
                cx.quit();
            }
            BluerEvent::AgentEvent(BluerAgentEvent::RequestConfirmation(device, pin, answer)) => {
                self.confirmation = Some(Confirmation {
                    device,
                    pin,
                    answer,
                });
            }
            BluerEvent::AgentEvent(_) => {}
        }
        cx.notify();
    }

    fn send(&self, request: BluerRequest) {
        if let Some(requests) = &self.requests
            && let Err(error) = requests.try_send(request)
        {
            tracing::error!(%error, "could not send the bluetooth request");
        }
    }

    /// Sends a request and shows what it will do before BlueZ has answered.
    pub fn request(&mut self, request: BluerRequest, cx: &mut Context<Self>) {
        match &request {
            BluerRequest::SetBluetoothEnabled(enabled) => self.state.bluetooth_enabled = *enabled,
            BluerRequest::ConnectDevice(address) => {
                self.set_status(*address, BluerDeviceStatus::Connecting);
            }
            BluerRequest::DisconnectDevice(address) => {
                self.set_status(*address, BluerDeviceStatus::Disconnecting);
            }
            BluerRequest::PairDevice(address) => {
                self.set_status(*address, BluerDeviceStatus::Pairing);
            }
            BluerRequest::CancelConnect(_) => {}
        }
        self.send(request);
        cx.notify();
    }

    fn set_status(&mut self, address: bluer::Address, status: BluerDeviceStatus) {
        if let Some(device) = self.state.devices.iter_mut().find(|d| d.address == address) {
            device.status = status;
        }
    }

    /// Accepts or refuses the pairing which waits for an answer.
    pub fn answer(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some(confirmation) = self.confirmation.take() {
            confirmation.answer.try_send(accept).ok();
            cx.notify();
        }
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Command::new("cosmic-settings");
        command.arg("bluetooth");
        let launched = launch_activated(command, window, cx);
        cx.spawn(async move |this, cx| {
            launched.await;
            this.update(cx, |this, cx| this.popup.close(cx)).ok();
        })
        .detach();
    }

    /// The popup has gone, however it was closed.
    pub fn menu_closed(&mut self) {
        set_discovery(false);
        set_tick(IDLE_TICK);
    }

    fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.popup.is_open(cx) {
            set_discovery(true);
            set_tick(OPEN_TICK);
        }
        let applet = cx.entity();
        self.popup.toggle(&self.applet, window, cx, |_, cx| {
            cx.new(|cx| Menu::new(applet, cx))
        });
    }
}

impl Render for Bluetooth {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = if self.state.bluetooth_enabled {
            "cosmic-applet-bluetooth-active-symbolic"
        } else {
            "cosmic-applet-bluetooth-disabled-symbolic"
        };
        let button = match lookup_icon(name) {
            Some(path) => self.applet.icon_button("bluetooth", path, cx),
            None => self.applet.text_button("bluetooth", "B", cx),
        };
        autosize(div().child(button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| this.toggle_popup(window, cx)),
        )))
    }
}
