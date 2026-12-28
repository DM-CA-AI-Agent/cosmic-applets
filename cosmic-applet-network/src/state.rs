// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-or-later

//! What NetworkManager says, in the shape the applet shows it.

use std::{collections::BTreeMap, fmt, str::FromStr, sync::Arc};

use futures::lock::Mutex as AsyncMutex;
use indexmap::IndexMap;
use nmrs::{
    ActiveConnection, ActiveConnectionState, ConnectType, ConnectivityState, NetworkSnapshot,
    agent::SecretResponder,
};
use rustc_hash::FxHashSet;

/// Where an attempt to join a network has got to.
#[derive(Debug, Clone)]
pub enum NewConnectionState {
    EnterPassword {
        access_point: AccessPoint,
        description: Option<String>,
    },
    Waiting(AccessPoint),
    Failure(AccessPoint),
}

impl NewConnectionState {
    pub fn access_point(&self) -> &AccessPoint {
        match self {
            Self::EnterPassword { access_point, .. }
            | Self::Waiting(access_point)
            | Self::Failure(access_point) => access_point,
        }
    }
}

type Uuid = Arc<str>;
type Ssid = Arc<str>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkType {
    Open,
    Password,
    Eap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    Unknown,
    Unmanaged,
    Unavailable,
    Disconnected,
    NeedAuth,
    Activated,
    Failed,
    Other,
}

impl From<&nmrs::DeviceState> for DeviceState {
    fn from(state: &nmrs::DeviceState) -> Self {
        match state {
            nmrs::DeviceState::Unmanaged => Self::Unmanaged,
            nmrs::DeviceState::Unavailable => Self::Unavailable,
            nmrs::DeviceState::Disconnected => Self::Disconnected,
            nmrs::DeviceState::NeedAuth => Self::NeedAuth,
            nmrs::DeviceState::Activated => Self::Activated,
            nmrs::DeviceState::Failed => Self::Failed,
            nmrs::DeviceState::Other(_) => Self::Unknown,
            _ => Self::Other,
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HwAddress([u8; 6]);

impl HwAddress {
    pub fn as_string(self) -> String {
        self.0
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

impl FromStr for HwAddress {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut bytes = [0; 6];
        let mut parts = value.split(':');
        for byte in &mut bytes {
            let Some(part) = parts.next() else {
                return Err(());
            };
            *byte = u8::from_str_radix(part, 16).map_err(|_| ())?;
        }
        if parts.next().is_some() {
            return Err(());
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for HwAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

pub fn same_access_point(left: &AccessPoint, right: &AccessPoint) -> bool {
    left.ssid == right.ssid
        && left.hw_address == right.hw_address
        && left.interface == right.interface
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPoint {
    pub ssid: Ssid,
    pub network_type: NetworkType,
    pub hw_address: HwAddress,
    pub strength: u8,
    pub state: DeviceState,
    pub working: bool,
    pub wps_push: bool,
    pub interface: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ActiveConnectionInfo {
    Wired {
        name: String,
        hw_address: String,
        speed: u32,
        ip4_address: Option<String>,
        ip6_address: Option<String>,
    },
    WiFi {
        name: String,
        ip4_address: Option<String>,
        ip6_address: Option<String>,
        state: ActiveConnectionState,
        strength: u8,
        hw_address: String,
    },
    Vpn {
        name: String,
        ip4_address: Option<String>,
        ip6_address: Option<String>,
    },
}

impl ActiveConnectionInfo {
    pub fn name(&self) -> &str {
        match self {
            Self::Wired { name, .. } | Self::WiFi { name, .. } | Self::Vpn { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NetworkManagerState {
    pub wifi_enabled: bool,
    pub airplane_mode: bool,
    pub connectivity: ConnectivityState,
    pub active_conns: Vec<ActiveConnectionInfo>,
    pub known_access_points: Vec<AccessPoint>,
    pub wireless_access_points: Vec<AccessPoint>,
}

impl Default for NetworkManagerState {
    fn default() -> Self {
        Self {
            wifi_enabled: true,
            airplane_mode: false,
            connectivity: ConnectivityState::Unknown,
            active_conns: Vec::new(),
            known_access_points: Vec::new(),
            wireless_access_points: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceType {
    Wifi,
}

#[derive(Clone, Debug)]
pub struct DeviceConnection {
    pub id: String,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub interface: String,
    pub device_type: DeviceType,
    pub active_connection: Option<(DeviceConnection,)>,
    pub known_connections: Vec<DeviceConnection>,
}

#[derive(Debug, Clone)]
pub struct AppletSnapshot {
    pub state: NetworkManagerState,
    pub devices: Vec<DeviceInfo>,
    pub known_vpns: IndexMap<Uuid, ConnectionSettings>,
    pub ssid_to_uuid: BTreeMap<Box<str>, Box<str>>,
    pub captive_portal_url: Option<String>,
}

#[derive(Default, Debug, Clone)]
pub struct MyNetworkState {
    pub known_vpns: IndexMap<Uuid, ConnectionSettings>,
    pub ssid_to_uuid: BTreeMap<Box<str>, Box<str>>,
    pub devices: Vec<Arc<DeviceInfo>>,
    pub nm_state: NetworkManagerState,
    pub requested_vpn: Option<RequestedVpn>,
    pub pending_vpn: Option<PendingVpn>,
}

/// Shared, take-once handle to an `nmrs` [`SecretResponder`]. Cloned freely
/// across `Message` boundaries; the first consumer to `lock().take()` it owns
/// the reply to NetworkManager.
pub type SecretResponderHandle = Arc<AsyncMutex<Option<SecretResponder>>>;

#[derive(Debug, Clone)]
pub struct RequestedVpn {
    pub uuid: Arc<str>,
    pub description: Option<String>,
    pub responder: SecretResponderHandle,
    /// VPN secret keys NM hinted as needed (e.g. `["password"]`). When empty,
    /// `"password"` is used as a fallback.
    pub secret_keys: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PendingVpn {
    pub uuid: Arc<str>,
    pub action: PendingVpnAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingVpnAction {
    Activate,
    Deactivate,
}

#[derive(Clone, Debug)]
pub enum ConnectionSettings {
    Vpn { id: String },
    Wireguard { id: String },
}

/// The secret agent's events which the applet cares about.
#[derive(Debug, Clone)]
pub enum NmAgentEvent {
    RequestSecret {
        connection_uuid: String,
        connection_id: String,
        setting: AgentSetting,
        responder: SecretResponderHandle,
    },
    CancelGetSecrets,
}

#[derive(Debug, Clone)]
pub enum AgentSetting {
    WifiPsk { ssid: String },
    WifiEap,
    Vpn { secret_keys: Vec<String> },
    Other,
}

/// Everything the applet knows about the network.
#[derive(Debug)]
pub struct State {
    pub nm: MyNetworkState,
    pub icon_name: String,
    /// Saved networks which did not come up.
    pub failed_known_ssids: FxHashSet<Arc<str>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            nm: MyNetworkState::default(),
            icon_name: "network-wired-disconnected-symbolic".into(),
            failed_known_ssids: FxHashSet::default(),
        }
    }
}

pub fn wifi_icon(strength: u8) -> &'static str {
    if strength < 25 {
        "network-wireless-signal-weak-symbolic"
    } else if strength < 50 {
        "network-wireless-signal-ok-symbolic"
    } else if strength < 75 {
        "network-wireless-signal-good-symbolic"
    } else {
        "network-wireless-signal-excellent-symbolic"
    }
}

pub fn active_conn_hw_address(conn: &ActiveConnectionInfo) -> HwAddress {
    match conn {
        ActiveConnectionInfo::Wired { hw_address, .. }
        | ActiveConnectionInfo::WiFi { hw_address, .. } => {
            HwAddress::from_str(hw_address).unwrap_or_default()
        }
        ActiveConnectionInfo::Vpn { .. } => HwAddress::default(),
    }
}

fn network_type(security: nmrs::SecurityFeatures) -> NetworkType {
    match security.preferred_connect_type() {
        ConnectType::Open | ConnectType::Owe => NetworkType::Open,
        ConnectType::Eap => NetworkType::Eap,
        ConnectType::Psk | ConnectType::Sae => NetworkType::Password,
        _ => NetworkType::Password,
    }
}

pub fn snapshot_to_applet(snapshot: NetworkSnapshot) -> AppletSnapshot {
    let summary = snapshot.applet_summary();
    let mut known_vpns = IndexMap::new();
    for vpn in summary.saved_vpns.values() {
        let uuid: Uuid = Arc::from(vpn.uuid.as_str());
        let entry = match vpn.kind {
            Some(nmrs::VpnKind::WireGuard) => ConnectionSettings::Wireguard { id: vpn.id.clone() },
            _ => ConnectionSettings::Vpn { id: vpn.id.clone() },
        };
        known_vpns.insert(uuid, entry);
    }

    let mut ssid_to_uuid = BTreeMap::new();
    for (ssid, profiles) in &summary.known_wifi {
        if let Some(profile) = profiles.first() {
            ssid_to_uuid.insert(
                ssid.clone().into_boxed_str(),
                profile.uuid.clone().into_boxed_str(),
            );
        }
    }

    let active_conns = snapshot
        .active_connections
        .iter()
        .filter_map(|conn| match conn {
            ActiveConnection::Wired(wired) => Some(ActiveConnectionInfo::Wired {
                name: wired.id.clone(),
                hw_address: wired.hw_address.clone().unwrap_or_default(),
                speed: wired.speed_mbps.unwrap_or_default(),
                ip4_address: wired.ip4_address.clone(),
                ip6_address: wired.ip6_address.clone(),
            }),
            ActiveConnection::Wifi(wifi)
                if known_vpns.values().any(|connection| {
                    matches!(
                        connection,
                        ConnectionSettings::Vpn { id } | ConnectionSettings::Wireguard { id }
                            if id == &wifi.ssid
                    )
                }) =>
            {
                Some(ActiveConnectionInfo::Vpn {
                    name: wifi.ssid.clone(),
                    ip4_address: wifi.ip4_address.clone(),
                    ip6_address: wifi.ip6_address.clone(),
                })
            }
            ActiveConnection::Wifi(wifi) => Some(ActiveConnectionInfo::WiFi {
                name: wifi.ssid.clone(),
                ip4_address: wifi.ip4_address.clone(),
                ip6_address: wifi.ip6_address.clone(),
                state: wifi.state,
                strength: wifi.strength.unwrap_or_default(),
                hw_address: wifi.bssid.clone().unwrap_or_default(),
            }),
            ActiveConnection::Vpn(vpn) => Some(ActiveConnectionInfo::Vpn {
                name: vpn.id.clone(),
                ip4_address: vpn.ip4_address.clone(),
                ip6_address: vpn.ip6_address.clone(),
            }),
            ActiveConnection::Other(_) | _ => None,
        })
        .collect();

    let mut wireless_access_points = summary
        .wifi_groups
        .iter()
        .filter(|group| !group.ssid.is_empty() && !group.strongest.ssid_bytes.is_empty())
        .map(|group| {
            let strongest = &group.strongest;
            AccessPoint {
                ssid: Arc::from(group.ssid.as_str()),
                network_type: network_type(strongest.security),
                hw_address: HwAddress::from_str(&strongest.bssid).unwrap_or_default(),
                strength: strongest.strength,
                state: DeviceState::from(&strongest.device_state),
                working: false,
                wps_push: strongest.security.wps,
                interface: Some(group.interface.clone()),
            }
        })
        .collect::<Vec<_>>();
    wireless_access_points.sort_by_key(|a| std::cmp::Reverse(a.strength));

    let known_access_points = summary
        .wifi_groups
        .iter()
        .filter(|group| group.known || group.active)
        .map(|group| {
            let strongest = &group.strongest;
            let device_state = DeviceState::from(&strongest.device_state);
            AccessPoint {
                ssid: Arc::from(group.ssid.as_str()),
                network_type: network_type(strongest.security),
                hw_address: HwAddress::from_str(&strongest.bssid).unwrap_or_default(),
                strength: strongest.strength,
                state: if group.active {
                    DeviceState::Activated
                } else if matches!(device_state, DeviceState::Activated) {
                    DeviceState::Disconnected
                } else {
                    device_state
                },
                working: false,
                wps_push: strongest.security.wps,
                interface: Some(group.interface.clone()),
            }
        })
        .collect::<Vec<_>>();

    let devices = snapshot
        .wifi_devices
        .iter()
        .map(|device| {
            let known_connections = summary
                .known_wifi
                .iter()
                .filter(|(ssid, _)| {
                    summary
                        .wifi_groups
                        .iter()
                        .any(|group| group.interface == device.interface && group.ssid == **ssid)
                })
                .map(|(ssid, _)| DeviceConnection { id: ssid.clone() })
                .collect();
            DeviceInfo {
                interface: device.interface.clone(),
                device_type: DeviceType::Wifi,
                active_connection: device
                    .active_ssid
                    .as_ref()
                    .map(|ssid| (DeviceConnection { id: ssid.clone() },)),
                known_connections,
            }
        })
        .collect();

    AppletSnapshot {
        state: NetworkManagerState {
            wifi_enabled: snapshot.wifi.enabled,
            airplane_mode: summary.airplane_mode.is_airplane_mode(),
            connectivity: summary.connectivity.state,
            active_conns,
            known_access_points,
            wireless_access_points,
        },
        devices,
        known_vpns,
        ssid_to_uuid,
        captive_portal_url: summary.connectivity.captive_portal_url.clone(),
    }
}

impl State {
    /// Takes over `snapshot`. Returns the address to open in a browser when
    /// this is the first sight of a captive portal.
    pub fn apply_snapshot(&mut self, snapshot: AppletSnapshot) -> Option<String> {
        let previous_connectivity = self.nm.nm_state.connectivity;
        self.nm.devices = snapshot.devices.into_iter().map(Arc::new).collect();
        self.nm.known_vpns = snapshot.known_vpns;
        self.nm.ssid_to_uuid = snapshot.ssid_to_uuid;
        self.update_nm_state(snapshot.state);
        self.clear_completed_pending_vpn();

        (!previous_connectivity.is_captive() && self.nm.nm_state.connectivity.is_captive()).then(
            || {
                snapshot
                    .captive_portal_url
                    .unwrap_or_else(|| "http://204.pop-os.org/".into())
            },
        )
    }

    fn clear_completed_pending_vpn(&mut self) {
        let Some(pending) = self.nm.pending_vpn.as_ref() else {
            return;
        };
        let Some(connection) = self.nm.known_vpns.get(&pending.uuid) else {
            self.nm.pending_vpn = None;
            self.update_icon_name();
            return;
        };
        let id = match connection {
            ConnectionSettings::Vpn { id } | ConnectionSettings::Wireguard { id } => id,
        };
        let is_active = self
            .nm
            .nm_state
            .active_conns
            .iter()
            .any(|conn| matches!(conn, ActiveConnectionInfo::Vpn { name, .. } if name == id));
        let completed = match pending.action {
            PendingVpnAction::Activate => is_active,
            PendingVpnAction::Deactivate => !is_active,
        };
        if completed {
            self.nm.pending_vpn = None;
            self.update_icon_name();
        }
    }

    fn update_nm_state(&mut self, mut new_state: NetworkManagerState) {
        // check for failed conns that can be reset
        for new_s in &mut new_state.active_conns {
            let ActiveConnectionInfo::WiFi { state, .. } = new_s else {
                continue;
            };

            if matches!(state, ActiveConnectionState::Activated) {
                self.failed_known_ssids.remove(new_s.name());
                continue;
            }
            if matches!(
                state,
                ActiveConnectionState::Activating | ActiveConnectionState::Deactivating
            ) {
                continue;
            }

            if self.nm.nm_state.active_conns.iter().any(|old_s| {
                matches!(
                    old_s,
                    ActiveConnectionInfo::WiFi {
                        state: ActiveConnectionState::Activating,
                        ..
                    } if new_s.name() == old_s.name()
                )
            }) {
                self.failed_known_ssids.insert(new_s.name().into());
            }
        }
        self.nm.nm_state = new_state;
        self.update_icon_name();
    }

    pub fn update_icon_name(&mut self) {
        if self
            .nm
            .pending_vpn
            .as_ref()
            .is_some_and(|pending| pending.action == PendingVpnAction::Activate)
            || self
                .nm
                .nm_state
                .active_conns
                .iter()
                .any(|conn| matches!(conn, ActiveConnectionInfo::Vpn { .. }))
        {
            self.icon_name = "network-vpn-symbolic".to_string();
            return;
        }

        self.icon_name = self
            .nm
            .nm_state
            .active_conns
            .iter()
            .fold(
                "network-wired-disconnected-symbolic",
                |icon_name, conn| match (icon_name, conn) {
                    (
                        "network-wired-disconnected-symbolic",
                        ActiveConnectionInfo::WiFi { strength, .. },
                    ) => match self.nm.nm_state.connectivity {
                        ConnectivityState::Full => wifi_icon(*strength),
                        ConnectivityState::Limited => "network-wireless-acquiring-symbolic",
                        ConnectivityState::Portal => "network-wireless-acquiring-symbolic",
                        _ => wifi_icon(*strength),
                    },
                    (_, ActiveConnectionInfo::Wired { .. }) => {
                        match self.nm.nm_state.connectivity {
                            ConnectivityState::Full => "network-wired-symbolic",
                            ConnectivityState::Limited => "network-wired-acquiring-symbolic",
                            ConnectivityState::Portal => "network-wired-acquiring-symbolic",
                            _ => "network-wired-disconnected-symbolic",
                        }
                    }
                    _ => icon_name,
                },
            )
            .to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        connectivity: ConnectivityState,
        active: Vec<ActiveConnectionInfo>,
    ) -> AppletSnapshot {
        AppletSnapshot {
            state: NetworkManagerState {
                connectivity,
                active_conns: active,
                ..NetworkManagerState::default()
            },
            devices: Vec::new(),
            known_vpns: IndexMap::new(),
            ssid_to_uuid: BTreeMap::new(),
            captive_portal_url: None,
        }
    }

    fn wired() -> ActiveConnectionInfo {
        ActiveConnectionInfo::Wired {
            name: "Cable".into(),
            hw_address: "AA:BB:CC:DD:EE:FF".into(),
            speed: 1000,
            ip4_address: None,
            ip6_address: None,
        }
    }

    #[test]
    fn the_icon_shows_how_the_computer_is_connected() {
        let mut state = State::default();
        state.apply_snapshot(snapshot(ConnectivityState::Full, vec![wired()]));
        assert_eq!(state.icon_name, "network-wired-symbolic");
        state.apply_snapshot(snapshot(ConnectivityState::Full, Vec::new()));
        assert_eq!(state.icon_name, "network-wired-disconnected-symbolic");
    }

    #[test]
    fn a_captive_portal_is_opened_once() {
        let mut state = State::default();
        let url = state.apply_snapshot(snapshot(ConnectivityState::Portal, vec![wired()]));
        assert_eq!(url.as_deref(), Some("http://204.pop-os.org/"));
        let again = state.apply_snapshot(snapshot(ConnectivityState::Portal, vec![wired()]));
        assert_eq!(again, None);
    }
}
