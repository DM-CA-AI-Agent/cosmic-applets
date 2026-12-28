// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The volume icon in the panel, and its popup.

use std::process::Command as Process;

use config::{AudioAppletConfig, amplification_sink, amplification_source};
use cosmic_config::{Config, CosmicConfigEntry};
use cosmic_gpui::applet::{Applet, Popup, autosize, follow_config, launch_activated};
use cosmic_gpui::lookup_icon;
use futures::{StreamExt, channel::mpsc};
use gpui::{Bounds, Context, MouseButton, Pixels, ScrollEvent, Window, div, point, prelude::*, px};
use mpris2_zbus::player::PlaybackStatus;

use crate::audio::{Command, Event};
use crate::localize::localize;
use crate::mpris::{MprisRequest, MprisUpdate, PlayerStatus};
use crate::view::Menu;

mod audio;
mod config;
mod localize;
mod model;
mod mpris;
mod view;

const APP_ID: &str = "com.system76.CosmicAppletAudio";
/// How much one turn of the wheel over the icon changes the volume.
const WHEEL_STEP: i64 = 5;
/// The volume with amplification allowed, and without.
const AMPLIFIED: u32 = 150;
const NORMAL: u32 = 100;

pub fn run() {
    localize();
    Applet::from_env().run(APP_ID, |applet, _, cx| cx.new(|cx| Audio::new(applet, cx)));
}

pub struct Audio {
    applet: Applet,
    popup: Popup,
    pub model: model::Model,
    commands: mpsc::UnboundedSender<Command>,
    /// The highest volume the sliders offer.
    pub max_sink_volume: u32,
    pub max_source_volume: u32,
    pub config: AudioAppletConfig,
    pub player: Option<PlayerStatus>,
}

fn max_volume(amplified: bool) -> u32 {
    if amplified { AMPLIFIED } else { NORMAL }
}

/// The volume one turn of the wheel away from `volume`. `lines` is positive
/// when turning up.
fn scrolled_volume(volume: u32, lines: f32, max: u32) -> u32 {
    let step = if lines > 0.0 {
        WHEEL_STEP
    } else if lines < 0.0 {
        -WHEEL_STEP
    } else {
        0
    };
    (i64::from(volume) + step).clamp(0, i64::from(max)) as u32
}

pub fn output_icon_name(volume: u32, mute: bool) -> &'static str {
    match volume {
        _ if mute => "audio-volume-muted-symbolic",
        0 => "audio-volume-muted-symbolic",
        1..33 => "audio-volume-low-symbolic",
        33..66 => "audio-volume-medium-symbolic",
        66..=100 => "audio-volume-high-symbolic",
        _ => "audio-volume-overamplified-symbolic",
    }
}

pub fn input_icon_name(volume: u32, mute: bool) -> &'static str {
    match volume {
        _ if mute => "microphone-sensitivity-muted-symbolic",
        0 => "microphone-sensitivity-muted-symbolic",
        1..33 => "microphone-sensitivity-low-symbolic",
        33..66 => "microphone-sensitivity-medium-symbolic",
        _ => "microphone-sensitivity-high-symbolic",
    }
}

impl Audio {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let (commands, mut events) = audio::connect();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let applied = this.update(cx, |this, cx| {
                    match event {
                        Event::Connected => this.model = model::Model::default(),
                        Event::Audio(event) => this.model.update(event),
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut updates = mpris::connect();
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                let applied = this.update(cx, |this, cx| {
                    this.player = match update {
                        MprisUpdate::Player(player) => Some(player),
                        MprisUpdate::Setup | MprisUpdate::Finished => None,
                    };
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
        Self {
            applet,
            popup: Popup::default(),
            model: model::Model::default(),
            commands,
            max_sink_volume: max_volume(amplification_sink()),
            max_source_volume: max_volume(amplification_source()),
            config,
            player: None,
        }
    }

    pub fn send(&self, command: Command) {
        self.commands.unbounded_send(command).ok();
    }

    pub fn set_sink_volume(&mut self, volume: u32, cx: &mut Context<Self>) {
        if self.model.active_sink.volume == volume {
            return;
        }
        // Shown at once, before the service has reported it back.
        self.model.active_sink.mute = false;
        self.model.active_sink.volume = volume;
        self.model.active_sink.volume_text = volume.to_string();
        self.send(Command::SetSinkVolume(volume));
        cx.notify();
    }

    pub fn set_source_volume(&mut self, volume: u32, cx: &mut Context<Self>) {
        if self.model.active_source.volume == volume {
            return;
        }
        self.model.active_source.volume = volume;
        self.model.active_source.volume_text = volume.to_string();
        self.send(Command::SetSourceVolume(volume));
        cx.notify();
    }

    pub fn set_show_media_controls(&mut self, show: bool, cx: &mut Context<Self>) {
        self.config.show_media_controls_in_top_panel = show;
        match Config::new(APP_ID, AudioAppletConfig::VERSION) {
            Ok(store) => {
                if let Err(error) = self.config.write_entry(&store) {
                    tracing::error!(?error, "error writing the configuration");
                }
            }
            Err(error) => tracing::error!(?error, "no configuration"),
        }
        cx.notify();
    }

    /// Whether the player can be asked to play, to pause, or neither.
    pub fn play_or_pause(&self) -> Option<MprisRequest> {
        let player = self.player.as_ref()?;
        match player.status {
            PlaybackStatus::Playing => player.can_pause.then_some(MprisRequest::Pause),
            PlaybackStatus::Paused | PlaybackStatus::Stopped => {
                player.can_play.then_some(MprisRequest::Play)
            }
        }
    }

    pub fn ask_player(&self, request: MprisRequest) {
        if let Some(player) = &self.player {
            mpris::request(player.player.clone(), player.media_player.clone(), request);
        }
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Process::new("cosmic-settings");
        command.arg("sound");
        let launched = launch_activated(command, window, cx);
        cx.spawn(async move |this, cx| {
            launched.await;
            this.update(cx, |this, cx| this.popup.close(cx)).ok();
        })
        .detach();
    }

    /// The media buttons the panel shows, in order.
    fn panel_controls(&self) -> Vec<(&'static str, MprisRequest)> {
        let Some(player) = &self.player else {
            return Vec::new();
        };
        if !self.config.show_media_controls_in_top_panel {
            return Vec::new();
        }
        let mut controls = Vec::new();
        if player.can_go_previous {
            controls.push(("media-skip-backward-symbolic", MprisRequest::Previous));
        }
        match self.play_or_pause() {
            Some(MprisRequest::Play) => {
                controls.push(("media-playback-start-symbolic", MprisRequest::Play));
            }
            Some(request) => controls.push(("media-playback-pause-symbolic", request)),
            None => {}
        }
        if player.can_go_next {
            controls.push(("media-skip-forward-symbolic", MprisRequest::Next));
        }
        controls
    }

    /// Where the volume icon is, after `before` media buttons.
    fn volume_cell(&self, before: usize) -> Bounds<Pixels> {
        let size = self.applet.window_size();
        let origin = if self.applet.is_horizontal() {
            point(size.width * before as f32, px(0.0))
        } else {
            point(px(0.0), size.height * before as f32)
        };
        Bounds::new(origin, size)
    }

    fn toggle_popup(&mut self, before: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_open(cx) {
            self.popup.close(cx);
            return;
        }
        // The settings may have changed since the last time.
        self.max_sink_volume = max_volume(amplification_sink());
        self.max_source_volume = max_volume(amplification_source());
        let applet = cx.entity();
        self.popup.open_at(
            &self.applet,
            self.volume_cell(before),
            window,
            cx,
            |_, cx| cx.new(|cx| Menu::new(applet, cx)),
        );
    }

    fn scrolled(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let lines = event.delta.pixel_delta(px(20.0), window.viewport_size()).y;
        let volume = scrolled_volume(
            self.model.active_sink.volume,
            f32::from(lines),
            self.max_sink_volume,
        );
        self.set_sink_volume(volume, cx);
    }
}

impl Render for Audio {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = self.panel_controls();
        let before = controls.len();
        let mut buttons: Vec<_> = controls
            .into_iter()
            .filter_map(|(name, request)| {
                let button = self.applet.icon_button(name, lookup_icon(name)?, cx);
                Some(
                    button
                        .on_click(cx.listener(move |this, _, _, _| this.ask_player(request)))
                        .into_any_element(),
                )
            })
            .collect();
        let sink = &self.model.active_sink;
        let name = output_icon_name(sink.volume, sink.mute);
        let volume = match lookup_icon(name) {
            Some(path) => self.applet.icon_button("volume", path, cx),
            None => self.applet.text_button("volume", "♪", cx),
        };
        buttons.push(
            volume
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| this.toggle_popup(before, window, cx)),
                )
                .on_scroll(cx.listener(|this, event, window, cx| this.scrolled(event, window, cx)))
                .into_any_element(),
        );
        let list = div().flex().children(buttons);
        autosize(if self.applet.is_horizontal() {
            list
        } else {
            list.flex_col()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_steps_and_stays_in_range() {
        assert_eq!(scrolled_volume(50, 1.0, 100), 55);
        assert_eq!(scrolled_volume(50, -1.0, 100), 45);
        assert_eq!(scrolled_volume(98, 1.0, 100), 100);
        assert_eq!(scrolled_volume(98, 1.0, 150), 103);
        assert_eq!(scrolled_volume(2, -1.0, 100), 0);
        assert_eq!(scrolled_volume(50, 0.0, 100), 50);
    }

    #[test]
    fn icon_shows_how_loud_it_is() {
        assert_eq!(output_icon_name(50, true), "audio-volume-muted-symbolic");
        assert_eq!(output_icon_name(32, false), "audio-volume-low-symbolic");
        assert_eq!(output_icon_name(100, false), "audio-volume-high-symbolic");
        assert_eq!(
            output_icon_name(101, false),
            "audio-volume-overamplified-symbolic"
        );
    }
}
