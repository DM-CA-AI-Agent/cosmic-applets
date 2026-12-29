// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

#[rustfmt::skip]
mod config;
mod scroll;
mod wayland;

use std::{os::unix::net::UnixStream, process::Command, time::Instant};

use cctk::{
    sctk::reexports::{
        calloop::channel::SyncSender,
        protocols::ext::workspace::v1::client::ext_workspace_handle_v1::{
            self, ExtWorkspaceHandleV1,
        },
    },
    workspace::Workspace,
};
use cosmic_gpui::applet::{Applet, autosize, launch, privileged_socket};
use cosmic_gpui::{CosmicTheme, radius, rgba};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, FontWeight, ScrollDelta, ScrollEvent, Window, div, prelude::*, px};
use wayland::WorkspaceEvent;

/// How many pixels of touchpad scrolling make a line.
const PIXELS_PER_LINE: f32 = 20.0;

pub fn run() {
    let socket = privileged_socket();
    Applet::from_env().run(config::APP_ID, move |applet, _, cx| {
        cx.new(|cx| Workspaces::new(applet, socket, cx))
    });
}

struct Workspaces {
    applet: Applet,
    workspaces: Vec<Workspace>,
    requests: Option<SyncSender<WorkspaceEvent>>,
    scroll: scroll::Stepper,
}

impl Workspaces {
    fn new(applet: Applet, socket: Option<UnixStream>, cx: &mut Context<Self>) -> Self {
        let (sender, mut lists) = mpsc::unbounded::<Vec<Workspace>>();
        let requests = wayland::spawn_workspaces(socket, sender)
            .map_err(|error| tracing::error!(%error, "cannot list workspaces"))
            .ok();
        cx.spawn(async move |this, cx| {
            while let Some(mut list) = lists.next().await {
                list.retain(|w| !w.state.contains(ext_workspace_handle_v1::State::Hidden));
                list.sort_by(|a, b| a.coordinates.cmp(&b.coordinates));
                let updated = this.update(cx, |this, cx| {
                    this.workspaces = list;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            applet,
            workspaces: Vec::new(),
            requests,
            scroll: scroll::Stepper::default(),
        }
    }

    fn activate(&self, handle: ExtWorkspaceHandleV1) {
        if let Some(requests) = &self.requests
            && let Err(error) = requests.try_send(WorkspaceEvent::Activate(handle))
        {
            tracing::error!(?error, "failed to activate the workspace");
        }
    }

    fn scrolled(&mut self, event: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        let lines = match event.delta {
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => delta.y,
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / PIXELS_PER_LINE,
        };
        let Some(step) = self.scroll.scroll(lines, Instant::now()) else {
            return;
        };
        if let Some(active) = self
            .workspaces
            .iter()
            .position(|w| w.state.contains(ext_workspace_handle_v1::State::Active))
        {
            let next = scroll::wrap(active, step, self.workspaces.len());
            self.activate(self.workspaces[next].handle.clone());
        }
    }
}

impl Render for Workspaces {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let layer = theme.background(theme.frosted_applets);
        let corners = radius(theme.radius_xl());
        let hover = rgba(layer.component.hover);
        let text = rgba(layer.component.on);
        let (accent, on_accent) = (rgba(theme.accent_button.base), rgba(theme.accent_button.on));
        let urgent = (
            rgba(theme.palette.neutral_3),
            rgba(theme.destructive_button.base),
        );
        // Each workspace takes a square as thick as the panel.
        let padding = self.applet.padding();
        let across = if self.applet.is_horizontal() {
            padding.1
        } else {
            padding.0
        };
        let side = self.applet.icon_size(true) + across * 2.0;

        let buttons = self
            .workspaces
            .iter()
            .enumerate()
            .map(|(index, workspace)| {
                let active = workspace
                    .state
                    .contains(ext_workspace_handle_v1::State::Active);
                let handle = workspace.handle.clone();
                let button = div()
                    .id(index)
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(side)
                    .h(side)
                    .rounded(corners)
                    .cursor_pointer()
                    .font_weight(FontWeight::BOLD)
                    .child(self.applet.text(workspace.name.clone()))
                    .on_click(cx.listener(move |this, _, _, _| {
                        if active {
                            launch(Command::new("cosmic-workspaces"));
                        } else {
                            this.activate(handle.clone());
                        }
                    }));
                if active {
                    button.bg(accent).text_color(on_accent)
                } else if workspace
                    .state
                    .contains(ext_workspace_handle_v1::State::Urgent)
                {
                    button
                        .bg(urgent.0)
                        .text_color(urgent.1)
                        .hover(move |s| s.bg(hover))
                } else {
                    button.text_color(text).hover(move |s| s.bg(hover))
                }
            });

        let list = div()
            .id("workspaces")
            .flex()
            .gap(px(4.0))
            .font_family(CosmicTheme::font_family(cx))
            .on_scroll(cx.listener(Self::scrolled))
            .children(buttons);
        let list = if self.applet.is_horizontal() {
            list
        } else {
            list.flex_col()
        };
        div().size_full().child(autosize(list))
    }
}
