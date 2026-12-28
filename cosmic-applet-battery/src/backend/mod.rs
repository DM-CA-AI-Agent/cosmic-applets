// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use cosmic_gpui::applet::spawn_tokio;
use futures::{StreamExt, channel::mpsc};
use std::fmt::Debug;
use zbus::{Connection, Result};

use self::{power_daemon::PowerDaemonProxy, power_profiles::PowerProfilesProxy};

mod power_daemon;
mod power_profiles;

#[derive(PartialEq, Eq, Copy, Clone, Debug, Default)]
pub enum Power {
    Battery,
    #[default]
    Balanced,
    Performance,
}

#[derive(Debug)]
pub enum Backend<'a> {
    S76PowerDaemon(PowerDaemonProxy<'a>),
    PowerProfilesDaemon(PowerProfilesProxy<'a>),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum BackendType {
    #[default]
    S76PowerDaemon,
    PowerProfilesDaemon,
}

impl BackendType {
    fn next(self) -> Option<Self> {
        match self {
            Self::S76PowerDaemon => Some(Self::PowerProfilesDaemon),
            Self::PowerProfilesDaemon => None,
        }
    }
}

pub async fn get_power_backend<'a>(
    conn: &'a Connection,
    backend_type: &BackendType,
) -> Result<Backend<'a>> {
    match backend_type {
        BackendType::S76PowerDaemon => PowerDaemonProxy::new(conn)
            .await
            .map(Backend::S76PowerDaemon),
        BackendType::PowerProfilesDaemon => PowerProfilesProxy::new(conn)
            .await
            .map(Backend::PowerProfilesDaemon),
    }
}

pub async fn get_power_profile(daemon: Backend<'_>) -> Result<Power> {
    match daemon {
        Backend::S76PowerDaemon(p) => {
            let power = p.get_profile().await?;
            match power.as_str() {
                "Battery" => Ok(Power::Battery),
                "Balanced" => Ok(Power::Balanced),
                "Performance" => Ok(Power::Performance),
                _ => {
                    tracing::warn!(%power, "unknown power profile");
                    Ok(Power::Balanced)
                }
            }
        }
        Backend::PowerProfilesDaemon(ppd) => {
            let power = ppd.active_profile().await?;
            match power.as_str() {
                "power-saver" => Ok(Power::Battery),
                "performance" => Ok(Power::Performance),
                _ => Ok(Power::Balanced),
            }
        }
    }
}

pub async fn set_power_profile(daemon: Backend<'_>, power: Power) -> Result<()> {
    match daemon {
        Backend::S76PowerDaemon(p) => match power {
            Power::Battery => p.battery().await,
            Power::Balanced => p.balanced().await,
            Power::Performance => p.performance().await,
        },
        Backend::PowerProfilesDaemon(ppd) => match power {
            Power::Battery => ppd.set_active_profile("power-saver").await,
            Power::Balanced => ppd.set_active_profile("balanced").await,
            Power::Performance => ppd.set_active_profile("performance").await,
        },
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PowerProfileRequest {
    Get,
    Set(Power),
}

/// Follows the power profile, and sets it when asked. The receiver yields the
/// profile now and after every request.
pub fn connect() -> (
    mpsc::UnboundedSender<PowerProfileRequest>,
    mpsc::UnboundedReceiver<Power>,
) {
    let (requests, request_receiver) = mpsc::unbounded();
    let (profiles, profile_receiver) = mpsc::unbounded();
    spawn_tokio(async move {
        if let Err(error) = follow(request_receiver, profiles).await {
            tracing::error!(%error, "no power profile service");
        }
    });
    (requests, profile_receiver)
}

/// The first of the two services which answers, and the profile it reports.
async fn first_backend(conn: &Connection) -> Result<(BackendType, Power)> {
    let mut backend_type = BackendType::default();
    loop {
        let profile = match get_power_backend(conn, &backend_type).await {
            Ok(backend) => get_power_profile(backend).await,
            Err(error) => Err(error),
        };
        match profile {
            Ok(profile) => return Ok((backend_type, profile)),
            Err(error) => backend_type = backend_type.next().ok_or(error)?,
        }
    }
}

async fn follow(
    mut requests: mpsc::UnboundedReceiver<PowerProfileRequest>,
    profiles: mpsc::UnboundedSender<Power>,
) -> Result<()> {
    let conn = Connection::system().await?;
    let (backend_type, profile) = first_backend(&conn).await?;
    profiles.unbounded_send(profile).ok();
    while let Some(request) = requests.next().await {
        if let PowerProfileRequest::Set(profile) = request {
            let backend = get_power_backend(&conn, &backend_type).await?;
            if let Err(error) = set_power_profile(backend, profile).await {
                tracing::error!(%error, "could not set the power profile");
            }
        }
        // Read back, so that what is shown is what is in force.
        let backend = get_power_backend(&conn, &backend_type).await?;
        match get_power_profile(backend).await {
            Ok(profile) => {
                profiles.unbounded_send(profile).ok();
            }
            Err(error) => tracing::error!(%error, "could not read the power profile"),
        }
    }
    Ok(())
}

// check if battery charging thresholds is set
pub async fn get_charging_limit() -> anyhow::Result<bool> {
    if let Ok(conn) = Connection::system().await
        && let Ok(backend) = get_power_backend(&conn, &BackendType::S76PowerDaemon).await
    {
        match backend {
            Backend::S76PowerDaemon(proxy) => {
                if let Ok((start, end)) = proxy.get_charge_thresholds().await {
                    return Ok(end > start && end < 100);
                }
            }
            Backend::PowerProfilesDaemon(_) => {
                tracing::info!("Power Profiles Daemon is not supported.");
            }
        }
    }
    anyhow::bail!("Unsupported")
}

// set battery charging thresholds via s76 power_daemon
pub async fn set_charging_limit() -> Result<()> {
    if let Ok(conn) = Connection::system().await
        && let Ok(backend) = get_power_backend(&conn, &BackendType::S76PowerDaemon).await
    {
        match backend {
            Backend::S76PowerDaemon(proxy) => {
                let _ = proxy.set_charge_thresholds(&(70, 80)).await;
            }
            Backend::PowerProfilesDaemon(_) => {
                tracing::info!(
                    "Setting charging limit via Power Profiles Daemon is not supported."
                );
            }
        }
    }
    Ok(())
}

// unset battery charging thresholds via s76 power_daemon
pub async fn unset_charging_limit() -> Result<()> {
    if let Ok(conn) = Connection::system().await
        && let Ok(backend) = get_power_backend(&conn, &BackendType::S76PowerDaemon).await
    {
        match backend {
            Backend::S76PowerDaemon(proxy) => {
                let _ = proxy.set_charge_thresholds(&(90, 100)).await;
            }
            Backend::PowerProfilesDaemon(_) => {
                tracing::info!(
                    "Unsetting charging limit via Power Profiles Daemon is not supported."
                );
            }
        }
    }
    Ok(())
}
