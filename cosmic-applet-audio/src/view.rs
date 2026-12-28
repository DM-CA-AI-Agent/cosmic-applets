// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The applet's popup.

use std::sync::Arc;

use cosmic_gpui::applet::{menu_button, menu_divider, menu_row, popup_container};
use cosmic_gpui::{CosmicTheme, Slider, icon, lookup_icon, rgba, switch};
use gpui::{AnyElement, App, Context, Entity, Window, div, img, prelude::*, px};

use crate::audio::Command;
use crate::mpris::{MprisRequest, PlayerStatus};
use crate::{Audio, fl, input_icon_name, output_icon_name};

/// Where amplification starts on a slider which allows it.
const UNAMPLIFIED: u32 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Output,
    Input,
}

pub struct Menu {
    applet: Entity<Audio>,
    /// Whose list of devices is unfolded.
    open: Option<Direction>,
}

fn symbol(name: &str, size: f32, cx: &App) -> Option<AnyElement> {
    let theme = CosmicTheme::get(cx);
    let color = rgba(theme.background(theme.frosted_applets).on);
    lookup_icon(name).map(|path| icon(path, px(size), color))
}

impl Menu {
    pub fn new(applet: Entity<Audio>, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        Self { applet, open: None }
    }

    /// The mute button, the slider and the number.
    fn volume(&self, direction: Direction, cx: &mut Context<Self>) -> AnyElement {
        let audio = self.applet.read(cx);
        let (node, max, name) = match direction {
            Direction::Output => {
                let node = &audio.model.active_sink;
                let name = output_icon_name(node.volume, node.mute);
                (node, audio.max_sink_volume, name)
            }
            Direction::Input => {
                let node = &audio.model.active_source;
                let name = input_icon_name(node.volume, node.mute);
                (node, audio.max_source_volume, name)
            }
        };
        let (volume, text) = (node.volume, node.volume_text.clone());
        let (id, slider) = match direction {
            Direction::Output => ("mute-output", "output-volume"),
            Direction::Input => ("mute-input", "input-volume"),
        };

        let applet = self.applet.clone();
        let toggle = div()
            .id(id)
            .flex_none()
            .cursor_pointer()
            .children(symbol(name, 24.0, cx))
            .on_click(move |_, _, cx| {
                applet.read(cx).send(match direction {
                    Direction::Output => Command::ToggleSinkMute,
                    Direction::Input => Command::ToggleSourceMute,
                });
            });

        let applet = self.applet.clone();
        let mut slider =
            Slider::new(slider, volume as f32 / max as f32).on_change(move |value, _, cx| {
                let volume = (value * max as f32).round() as u32;
                applet.update(cx, |audio, cx| match direction {
                    Direction::Output => audio.set_sink_volume(volume, cx),
                    Direction::Input => audio.set_source_volume(volume, cx),
                });
            });
        if max > UNAMPLIFIED {
            slider = slider.mark(UNAMPLIFIED as f32 / max as f32);
        }
        menu_row(cx)
            .child(toggle)
            .child(slider)
            .child(div().w(px(32.0)).flex_none().text_right().child(text))
            .into_any_element()
    }

    /// The chosen device, which unfolds into all of them.
    fn devices(&self, direction: Direction, rows: &mut Vec<AnyElement>, cx: &mut Context<Self>) {
        let audio = self.applet.read(cx);
        let (nodes, title, id) = match direction {
            Direction::Output => (&audio.model.sinks, fl!("output"), "output"),
            Direction::Input => (&audio.model.sources, fl!("input"), "input"),
        };
        let devices: Vec<Arc<str>> = nodes.sorted_display.to_vec();
        let selected = nodes.active().map_or_else(
            || fl!("no-device"),
            |position| devices[position].to_string(),
        );
        // The id each entry of the sorted list stands for.
        let ids: Vec<_> = nodes
            .sorted_index
            .iter()
            .map(|&index| nodes.id.get(usize::from(index)).copied())
            .collect();
        let theme = CosmicTheme::get(cx);
        let small = px(12.0);
        let secondary = rgba(theme.background(theme.frosted_applets).on);

        rows.push(
            menu_button(id, cx)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(title)
                        .child(
                            div()
                                .text_size(small)
                                .text_color(secondary)
                                .truncate()
                                .child(selected),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = (this.open != Some(direction)).then_some(direction);
                    cx.notify();
                }))
                .into_any_element(),
        );
        if self.open != Some(direction) {
            return;
        }
        for (position, (name, node)) in devices.into_iter().zip(ids).enumerate() {
            let applet = self.applet.clone();
            rows.push(
                menu_button((id, position), cx)
                    .pl(px(48.0))
                    .child(div().min_w_0().truncate().child(name.to_string()))
                    .on_click(move |_, _, cx| {
                        if let Some(node) = node {
                            applet.read(cx).send(Command::SetDefault(node));
                        }
                    })
                    .into_any_element(),
            );
        }
    }

    fn player(&self, player: &PlayerStatus, cx: &mut Context<Self>) -> AnyElement {
        let audio = self.applet.read(cx);
        let play = audio.play_or_pause();
        let title = player.title.clone().unwrap_or_default();
        let artists = player
            .artists
            .as_ref()
            .map_or_else(|| fl!("unknown-artist"), |artists| artists.join(", "));
        let mut controls = Vec::new();
        if player.can_go_previous {
            controls.push(("media-skip-backward-symbolic", MprisRequest::Previous));
        }
        if let Some(request) = play {
            let name = if matches!(request, MprisRequest::Play) {
                "media-playback-start-symbolic"
            } else {
                "media-playback-pause-symbolic"
            };
            controls.push((name, request));
        }
        if player.can_go_next {
            controls.push(("media-skip-forward-symbolic", MprisRequest::Next));
        }
        let controls: Vec<_> = controls
            .into_iter()
            .map(|(name, request)| {
                let applet = self.applet.clone();
                div()
                    .id(name)
                    .p(px(4.0))
                    .rounded_full()
                    .cursor_pointer()
                    .children(symbol(name, 24.0, cx))
                    .on_click(move |_, _, cx| {
                        // Not also the row behind, which raises the player.
                        cx.stop_propagation();
                        applet.read(cx).ask_player(request);
                    })
            })
            .collect();

        let applet = self.applet.clone();
        menu_button("player", cx)
            .children(
                player
                    .icon
                    .clone()
                    .map(|path| img(path).size(px(56.0)).flex_none()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .child(div().text_size(px(12.0)).truncate().child(artists)),
            )
            .child(div().flex().flex_none().gap(px(8.0)).children(controls))
            .on_click(move |_, _, cx| applet.read(cx).ask_player(MprisRequest::Raise))
            .into_any_element()
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = vec![
            self.volume(Direction::Output, cx),
            self.volume(Direction::Input, cx),
            menu_divider(cx).into_any_element(),
        ];
        self.devices(Direction::Output, &mut rows, cx);
        self.devices(Direction::Input, &mut rows, cx);

        if let Some(player) = self.applet.read(cx).player.clone() {
            rows.push(menu_divider(cx).into_any_element());
            rows.push(self.player(&player, cx));
        }

        let show = self.applet.read(cx).config.show_media_controls_in_top_panel;
        let applet = self.applet.clone();
        rows.push(menu_divider(cx).into_any_element());
        rows.push(
            menu_row(cx)
                .child(div().flex_1().child(fl!("show-media-controls")))
                .child(
                    switch("show-media-controls", show, cx).on_click(move |_, _, cx| {
                        applet.update(cx, |audio, cx| audio.set_show_media_controls(!show, cx));
                    }),
                )
                .into_any_element(),
        );
        rows.push(menu_divider(cx).into_any_element());
        let applet = self.applet.clone();
        rows.push(
            menu_button("settings", cx)
                .child(fl!("sound-settings"))
                .on_click(move |_, window, cx| {
                    applet.update(cx, |audio, cx| audio.open_settings(window, cx));
                })
                .into_any_element(),
        );
        popup_container(div().flex().flex_col().children(rows), cx)
    }
}
