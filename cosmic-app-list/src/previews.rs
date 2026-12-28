// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Pictures of an application's windows, to choose between them.

use cosmic_applet_toplevels::Request;
use cosmic_gpui::applet::{autosize, popup_frame};
use cosmic_gpui::{CosmicTheme, lookup_icon, radius, rgba};
use gpui::{
    Context, Entity, ImageSource, MouseButton, ObjectFit, Window, div, img, prelude::*, px,
};

use crate::AppList;

const CARD_WIDTH: f32 = 192.0;
const CARD_HEIGHT: f32 = 156.0;

pub struct Previews {
    applet: Entity<AppList>,
    id: u32,
}

impl Previews {
    pub fn new(applet: Entity<AppList>, id: u32, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        Self { applet, id }
    }
}

impl Render for Previews {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let colors = &theme.background(theme.frosted_applets).component;
        let (hover, selected) = (rgba(colors.hover), rgba(colors.selected));
        let divider = rgba(colors.divider);
        let close_colors = &theme.destructive_button;
        let (close_bg, close_fg) = (rgba(close_colors.base), rgba(close_colors.on));
        let corners = radius(theme.radius_s());

        let list = self.applet.read(cx);
        let windows: Vec<_> = list
            .dock
            .item(self.id)
            .map(|item| list.windows_of(item))
            .unwrap_or_default()
            .into_iter()
            .map(|info| {
                let thumbnail = list.thumbnails.get(&info.foreign_toplevel).cloned();
                (info.clone(), thumbnail, list.is_focused(info))
            })
            .collect();
        if windows.is_empty() {
            window.remove_window();
            return div().into_any_element();
        }
        let column = !list.applet.is_horizontal();

        let cards = windows
            .into_iter()
            .enumerate()
            .map(|(index, (info, thumbnail, focused))| {
                let group = gpui::SharedString::from(format!("window-{index}"));
                let applet = self.applet.clone();
                let handle = info.foreign_toplevel.clone();
                let close = {
                    let (applet, handle) = (applet.clone(), handle.clone());
                    div()
                        .id(("close", index))
                        .absolute()
                        .top(px(8.0))
                        .right(px(8.0))
                        .p(px(4.0))
                        .rounded(corners)
                        .bg(close_bg)
                        .invisible()
                        .group_hover(group.clone(), |s| s.visible())
                        .children(
                            lookup_icon("window-close-symbolic")
                                .map(|icon| cosmic_gpui::icon(icon, px(16.0), close_fg)),
                        )
                        // Keep the press from reaching the card underneath.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            applet.read(cx).request(Request::Close(handle.clone()));
                        })
                };
                let picture = div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(thumbnail.map(|image| {
                        img(ImageSource::Render(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                    }));
                let middle = (applet.clone(), handle.clone());
                div()
                    .id(("window", index))
                    .group(group)
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(4.0))
                    .w(px(CARD_WIDTH))
                    .h(px(CARD_HEIGHT))
                    .rounded(corners)
                    .border_1()
                    .border_color(divider)
                    .cursor_pointer()
                    .when(focused, |s| s.bg(selected))
                    .hover(move |s| s.bg(hover))
                    .child(picture)
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .truncate()
                            .child(info.title.clone()),
                    )
                    .child(close)
                    .on_click(move |_, window, cx| {
                        applet.read(cx).toggle_window(&info);
                        window.remove_window();
                    })
                    .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                        middle.0.read(cx).request(Request::Close(middle.1.clone()));
                    })
            })
            .collect::<Vec<_>>();

        let frame = popup_frame(cx).p(px(8.0)).gap(px(8.0)).children(cards);
        autosize(if column { frame } else { frame.flex_row() })
    }
}
