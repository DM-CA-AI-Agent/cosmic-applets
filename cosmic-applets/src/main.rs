// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> cosmic::iced::Result {
    tracing_subscriber::fmt().with_env_filter("warn").init();
    let _ = tracing_log::LogTracer::init();

    let Some(applet) = std::env::args().next() else {
        return Ok(());
    };

    let start = applet.rfind('/').map_or(0, |v| v + 1);
    let cmd = &applet.as_str()[start..];

    tracing::info!("Starting `{cmd}` with version {VERSION}");

    match cmd {
        "cosmic-app-list" => cosmic_app_list::run(),
        "cosmic-applet-a11y" => {
            cosmic_applet_a11y::run();
            Ok(())
        }
        "cosmic-applet-audio" => {
            cosmic_applet_audio::run();
            Ok(())
        }
        "cosmic-applet-battery" => {
            cosmic_applet_battery::run();
            Ok(())
        }
        "cosmic-applet-bluetooth" => {
            cosmic_applet_bluetooth::run();
            Ok(())
        }
        "cosmic-applet-minimize" => {
            cosmic_applet_minimize::run();
            Ok(())
        }
        "cosmic-applet-network" => {
            cosmic_applet_network::run();
            Ok(())
        }
        "cosmic-applet-notifications" => {
            cosmic_applet_notifications::run();
            Ok(())
        }
        "cosmic-applet-osk" => {
            cosmic_applet_osk::run();
            Ok(())
        }
        "cosmic-applet-power" => {
            cosmic_applet_power::run();
            Ok(())
        }
        "cosmic-applet-status-area" => {
            cosmic_applet_status_area::run();
            Ok(())
        }
        "cosmic-applet-tiling" => {
            cosmic_applet_tiling::run();
            Ok(())
        }
        "cosmic-applet-time" => {
            cosmic_applet_time::run();
            Ok(())
        }
        "cosmic-applet-workspaces" => {
            cosmic_applet_workspaces::run();
            Ok(())
        }
        "cosmic-applet-input-sources" => {
            cosmic_applet_input_sources::run();
            Ok(())
        }
        "cosmic-panel-button" => {
            cosmic_panel_button::run();
            Ok(())
        }
        _ => Ok(()),
    }
}
