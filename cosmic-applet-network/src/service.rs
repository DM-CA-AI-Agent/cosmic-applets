// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-or-later

//! The conversation with NetworkManager, on the tokio runtime.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_gpui::applet::spawn_tokio;
use futures::{
    StreamExt,
    channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded},
    lock::Mutex as AsyncMutex,
};
use nmrs::{
    ConnectByUuidConfig, EapOptions, NetworkEvent, NetworkManager, WifiSecurity,
    agent::{SecretAgent, SecretAgentCapabilities, SecretRequest, SecretSetting},
};
use secure_string::SecureString;

use crate::state::{
    AccessPoint, AgentSetting, AppletSnapshot, NetworkType, NmAgentEvent, PendingVpnAction,
    SecretResponderHandle, snapshot_to_applet,
};

/// What the user asks of NetworkManager. Each is followed by a new snapshot.
pub enum Command {
    Refresh,
    SetAirplaneMode(bool),
    SetWifi(bool),
    Connect {
        access_point: AccessPoint,
        identity: Option<String>,
        password: Option<SecureString>,
    },
    /// Forgets the saved network, then joins it as a new one.
    Reconnect(AccessPoint),
    Disconnect {
        interface: Option<String>,
    },
    ActivateVpn(Arc<str>),
    DeactivateVpn(Arc<str>),
    SendVpnSecrets {
        responder: SecretResponderHandle,
        /// The settings NetworkManager asked for.
        keys: Vec<String>,
        password: SecureString,
    },
    CancelSecrets(SecretResponderHandle),
    /// Tells NetworkManager that no secret is coming.
    ReleaseSecrets(SecretResponderHandle),
}

pub enum Event {
    Snapshot(Box<AppletSnapshot>),
    ConnectionAttemptFinished {
        access_point: AccessPoint,
        success: bool,
    },
    VpnOperationFinished {
        uuid: Arc<str>,
        action: PendingVpnAction,
    },
    Agent(NmAgentEvent),
}

type Events = UnboundedSender<Event>;

pub fn connect() -> (UnboundedSender<Command>, UnboundedReceiver<Event>) {
    let (commands, command_receiver) = unbounded();
    let (events, event_receiver) = unbounded();
    spawn_tokio(run(command_receiver, events));
    (commands, event_receiver)
}

async fn run(mut commands: UnboundedReceiver<Command>, events: Events) {
    let (reregister, reregister_requests) = unbounded();
    tokio::spawn(secret_agent(reregister_requests, events.clone()));
    tokio::spawn(watch(reregister, events.clone()));
    tokio::spawn(snapshot(events.clone()));
    while let Some(command) = commands.next().await {
        // Joining a network can take long; the others do not wait for it.
        tokio::spawn(apply(command, events.clone()));
    }
}

async fn manager() -> Option<NetworkManager> {
    NetworkManager::new()
        .await
        .inspect_err(|error| tracing::error!(%error, "no NetworkManager"))
        .ok()
}

async fn snapshot(events: Events) {
    let Some(nm) = manager().await else {
        return;
    };
    match nm.snapshot().await {
        Ok(snapshot) => {
            let snapshot = Box::new(snapshot_to_applet(snapshot));
            events.unbounded_send(Event::Snapshot(snapshot)).ok();
        }
        Err(error) => tracing::error!(%error, "snapshot"),
    }
}

/// Takes a new snapshot whenever NetworkManager reports a change.
async fn watch(reregister: UnboundedSender<()>, events: Events) {
    let Some(nm) = manager().await else {
        return;
    };
    let mut changes = match nm.network_events().await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::error!(%error, "network events");
            return;
        }
    };
    while let Some(change) = changes.next().await {
        match change {
            Ok(change) => {
                if matches!(change, NetworkEvent::NetworkManagerRestarted) {
                    reregister.unbounded_send(()).ok();
                }
                if events.is_closed() {
                    return;
                }
                snapshot(events.clone()).await;
            }
            Err(error) => tracing::error!(%error, "network event"),
        }
    }
}

fn wifi_security(
    access_point: &AccessPoint,
    identity: Option<String>,
    password: Option<SecureString>,
) -> WifiSecurity {
    let password = password
        .as_ref()
        .map(|password| password.unsecure().to_owned())
        .unwrap_or_default();
    match access_point.network_type {
        NetworkType::Open => WifiSecurity::Open,
        NetworkType::Eap => WifiSecurity::WpaEap {
            opts: EapOptions::new(identity.unwrap_or_default(), password),
        },
        NetworkType::Password => WifiSecurity::WpaPsk { psk: password },
    }
}

async fn join(
    nm: &NetworkManager,
    access_point: AccessPoint,
    identity: Option<String>,
    password: Option<SecureString>,
    events: &Events,
) {
    let ssid = access_point.ssid.to_string();
    let interface = access_point.interface.clone();
    let bssid = access_point.hw_address.as_string();
    let security = wifi_security(&access_point, identity, password);
    let result = nm
        .connect_to_bssid(&ssid, Some(&bssid), interface.as_deref(), security)
        .await;
    if let Err(error) = &result {
        tracing::warn!(%error, %ssid, "could not connect");
    }
    events
        .unbounded_send(Event::ConnectionAttemptFinished {
            access_point,
            success: result.is_ok(),
        })
        .ok();
}

async fn apply(command: Command, events: Events) {
    let command = match command {
        Command::SendVpnSecrets {
            responder,
            keys,
            password,
        } => {
            if let Some(responder) = responder.lock().await.take() {
                let value = password.unsecure().to_owned();
                let mut secrets = HashMap::new();
                if keys.is_empty() {
                    secrets.insert("password".to_owned(), value);
                } else {
                    for key in keys {
                        secrets.insert(key, value.clone());
                    }
                }
                if let Err(error) = responder.vpn_secrets(secrets).await {
                    tracing::error!(%error, "vpn secret reply failed");
                }
            }
            Command::Refresh
        }
        Command::CancelSecrets(responder) => {
            if let Some(responder) = responder.lock().await.take() {
                let _ = responder.cancel().await;
            }
            return;
        }
        Command::ReleaseSecrets(responder) => {
            if let Some(responder) = responder.lock().await.take() {
                let _ = responder.no_secrets().await;
            }
            return;
        }
        command => command,
    };

    let Some(nm) = manager().await else {
        return;
    };
    match command {
        Command::SetAirplaneMode(on) => {
            if let Err(error) = nm.set_airplane_mode(on).await {
                tracing::warn!(%error, "set_airplane_mode partial failure");
            }
        }
        Command::SetWifi(on) => {
            if let Err(error) = nm.set_wireless_enabled(on).await {
                tracing::error!(%error, "set_wireless_enabled");
            }
        }
        Command::Connect {
            access_point,
            identity,
            password,
        } => join(&nm, access_point, identity, password, &events).await,
        Command::Reconnect(access_point) => {
            if let Err(error) = nm.forget(&access_point.ssid).await {
                tracing::warn!(%error, ssid = %access_point.ssid, "forget failed");
            }
            join(&nm, access_point, None, None, &events).await;
        }
        Command::Disconnect { interface } => {
            if let Err(error) = nm.disconnect(interface.as_deref()).await {
                tracing::error!(%error, "disconnect");
            }
        }
        Command::ActivateVpn(uuid) => {
            // Shows the connection coming up while it does.
            tokio::spawn(snapshot(events.clone()));
            if let Err(error) = nm
                .connect_by_uuid(&uuid, ConnectByUuidConfig::default())
                .await
            {
                tracing::error!(%error, %uuid, "activate VPN");
            }
            events
                .unbounded_send(Event::VpnOperationFinished {
                    uuid,
                    action: PendingVpnAction::Activate,
                })
                .ok();
        }
        Command::DeactivateVpn(uuid) => {
            if let Err(error) = nm.disconnect_by_uuid(&uuid).await {
                tracing::error!(%error, %uuid, "disconnect VPN");
            }
            events
                .unbounded_send(Event::VpnOperationFinished {
                    uuid,
                    action: PendingVpnAction::Deactivate,
                })
                .ok();
        }
        Command::Refresh
        | Command::SendVpnSecrets { .. }
        | Command::CancelSecrets(_)
        | Command::ReleaseSecrets(_) => {}
    }
    snapshot(events).await;
}

/// Answers NetworkManager when it needs a secret, by asking the applet.
async fn secret_agent(mut reregister_requests: UnboundedReceiver<()>, events: Events) {
    let uuid = uuid::Uuid::new_v4().to_string().replace('-', "_");
    let registration = SecretAgent::builder()
        .with_identifier(format!(
            "com.system76.CosmicSettings.Applet._{uuid}.NetworkManager.SecretAgent"
        ))
        .with_object_path("/org/freedesktop/NetworkManager/SecretAgent")
        .with_capabilities(SecretAgentCapabilities::VPN_HINTS)
        .register()
        .await;
    let (mut handle, mut requests) = match registration {
        Ok(pair) => pair,
        Err(error) => {
            tracing::error!(%error, "no secret agent");
            return;
        }
    };

    loop {
        tokio::select! {
            request = requests.next() => match request {
                Some(request) => {
                    events.unbounded_send(Event::Agent(to_event(request))).ok();
                }
                None => break,
            },
            cancel = handle.cancellations().next() => match cancel {
                Some(_) => {
                    events.unbounded_send(Event::Agent(NmAgentEvent::CancelGetSecrets)).ok();
                }
                None => break,
            },
            Some(()) = reregister_requests.next() => {
                if let Err(error) = handle.reregister().await {
                    tracing::warn!(%error, "failed to re-register secret agent");
                }
            },
        }
    }

    if let Err(error) = handle.unregister().await {
        tracing::warn!(%error, "failed to unregister secret agent");
    }
}

fn to_event(request: SecretRequest) -> NmAgentEvent {
    let setting = match request.setting {
        SecretSetting::WifiPsk { ssid } => AgentSetting::WifiPsk { ssid },
        SecretSetting::WifiEap { .. } => AgentSetting::WifiEap,
        SecretSetting::Vpn { .. } => AgentSetting::Vpn {
            secret_keys: request.hints.clone(),
        },
        _ => AgentSetting::Other,
    };
    NmAgentEvent::RequestSecret {
        connection_uuid: request.connection_uuid,
        connection_id: request.connection_id,
        setting,
        responder: Arc::new(AsyncMutex::new(Some(request.responder))),
    }
}
