// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{os::unix::net::UnixStream, path::PathBuf, sync::Arc};

use cosmic_applet_toplevels::{
    Event, ExtForeignToplevelHandleV1, Request, Requests, State, ToplevelInfo, connect,
    desktop_entry,
};
use cosmic_gpui::applet::{Applet, Tooltip, autosize, privileged_socket};
use cosmic_gpui::{CosmicTheme, lookup_icon, radius, rgba};
use freedesktop_desktop_entry::get_languages_from_env;
use futures::StreamExt;
use gpui::{Context, ImageSource, RenderImage, SharedString, Window, div, img, prelude::*, px};

const APP_ID: &str = "com.system76.CosmicAppletMinimize";

pub fn run() {
    let socket = privileged_socket();
    Applet::from_env().run(APP_ID, move |applet, _, cx| {
        cx.new(|cx| Minimize::new(applet, socket, cx))
    });
}

/// A minimized window.
struct Minimized {
    handle: ExtForeignToplevelHandleV1,
    app_id: String,
    name: SharedString,
    icon: Option<PathBuf>,
    thumbnail: Option<Arc<RenderImage>>,
    tooltip: Tooltip,
}

struct Minimize {
    applet: Applet,
    locales: Vec<String>,
    windows: Vec<Minimized>,
    requests: Option<Requests>,
}

impl Minimize {
    fn new(applet: Applet, socket: Option<UnixStream>, cx: &mut Context<Self>) -> Self {
        let requests = match connect(socket) {
            Ok((requests, mut events)) => {
                cx.spawn(async move |this, cx| {
                    while let Some(event) = events.next().await {
                        if this
                            .update(cx, |this, cx| this.on_event(event, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                Some(requests)
            }
            Err(error) => {
                tracing::error!(%error, "cannot list windows");
                None
            }
        };
        Self {
            applet,
            locales: get_languages_from_env(),
            windows: Vec::new(),
            requests,
        }
    }

    fn request(&self, request: Request) {
        if let Some(requests) = &self.requests {
            requests.send(request);
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Toplevel(info) if info.state.contains(&State::Minimized) => self.keep(*info),
            Event::Toplevel(info) => self.remove(&info.foreign_toplevel, cx),
            Event::Closed(handle) => self.remove(&handle, cx),
            Event::Thumbnail(handle, image) => {
                match self.windows.iter_mut().find(|w| w.handle == handle) {
                    Some(window) => {
                        if let Some(old) = window.thumbnail.replace(image) {
                            cx.drop_image(old, None);
                        }
                    }
                    None => return,
                }
            }
            Event::Output { .. } | Event::OutputRemoved(_) | Event::ActiveWorkspaces(_) => return,
        }
        cx.notify();
    }

    /// Adds or updates a minimized window.
    fn keep(&mut self, info: ToplevelInfo) {
        let handle = info.foreign_toplevel;
        let known = self.windows.iter().position(|w| w.handle == handle);
        if let Some(index) = known
            && self.windows[index].app_id == info.app_id
        {
            return;
        }
        let entry = desktop_entry(&info.app_id, &self.locales);
        let name = entry
            .full_name(&self.locales)
            .map_or_else(|| info.app_id.clone(), |name| name.into_owned());
        let window = Minimized {
            icon: lookup_icon(entry.icon().unwrap_or(&entry.appid)),
            name: name.into(),
            app_id: info.app_id,
            handle: handle.clone(),
            thumbnail: None,
            tooltip: Tooltip::default(),
        };
        match known {
            Some(index) => {
                let thumbnail = self.windows[index].thumbnail.take();
                self.windows[index] = Minimized {
                    thumbnail,
                    ..window
                };
            }
            None => {
                self.windows.push(window);
                // A picture is taken once, as the window is minimized.
                self.request(Request::Capture(handle));
            }
        }
    }

    fn remove(&mut self, handle: &ExtForeignToplevelHandleV1, cx: &mut Context<Self>) {
        if let Some(index) = self.windows.iter().position(|w| w.handle == *handle) {
            let mut window = self.windows.remove(index);
            window.tooltip.hide(cx);
            if let Some(image) = window.thumbnail {
                cx.drop_image(image, None);
            }
        }
    }
}

/// `width` by `height` scaled so that the longer side is `side`.
fn fit(width: f32, height: f32, side: f32) -> (f32, f32) {
    let ratio = side / width.max(height).max(1.0);
    (width * ratio, height * ratio)
}

impl Render for Minimize {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let layer = theme.background(theme.frosted_applets);
        let divider = rgba(layer.divider);
        let hover = rgba(theme.text_button.hover);
        let corners = radius(theme.radius_s());

        let size = self.applet.size.get_applet_icon_size(false) as f32;
        let along = f32::from(self.applet.size.get_applet_shrinkable_padding(false));
        let across = f32::from(self.applet.size.get_applet_padding(false));
        let (padding_x, padding_y) = if self.applet.is_horizontal() {
            (along, across)
        } else {
            (across, along)
        };

        let buttons = self.windows.iter().enumerate().map(|(index, window)| {
            let handle = window.handle.clone();
            let picture = match &window.thumbnail {
                Some(image) => {
                    let pixels = image.size(0);
                    // The border takes a pixel on each side.
                    let (width, height) =
                        fit(pixels.width.0 as f32, pixels.height.0 as f32, size - 2.0);
                    div()
                        .relative()
                        .border_1()
                        .border_color(divider)
                        .child(
                            img(ImageSource::Render(image.clone()))
                                .w(px(width))
                                .h(px(height)),
                        )
                        .children(window.icon.clone().map(|icon| {
                            let badge = px((width.max(height) / 3.0).round());
                            img(icon)
                                .absolute()
                                .right(px(-2.0))
                                .bottom(px(-2.0))
                                .size(badge)
                        }))
                }
                None => div().children(
                    window
                        .icon
                        .clone()
                        .map(|icon| img(icon).size(px(size - 2.0))),
                ),
            };
            div()
                .id(index)
                .flex()
                .items_center()
                .justify_center()
                .w(px(size + padding_x * 2.0))
                .h(px(size + padding_y * 2.0))
                .rounded(corners)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(picture)
                .on_hover(cx.listener(move |this, hovered: &bool, gpui_window, cx| {
                    let applet = this.applet.clone();
                    if let Some(window) = this.windows.get_mut(index) {
                        let name = window.name.clone();
                        window
                            .tooltip
                            .hover(*hovered, &applet, name, gpui_window, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, _| {
                    this.request(Request::Activate(handle.clone()));
                }))
        });

        let list = div()
            .flex()
            .gap(px(self.applet.spacing as f32))
            .children(buttons);
        let list = if self.applet.is_horizontal() {
            list
        } else {
            list.flex_col()
        };
        div().size_full().child(autosize(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_fit_the_cell() {
        assert_eq!(fit(128.0, 64.0, 32.0), (32.0, 16.0));
        assert_eq!(fit(64.0, 128.0, 32.0), (16.0, 32.0));
    }
}
