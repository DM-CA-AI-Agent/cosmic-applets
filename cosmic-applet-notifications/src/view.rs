// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The contents of the popup.

use std::ops::Range;

use cosmic_gpui::applet::{menu_divider, menu_row, popup_container};
use cosmic_gpui::{Button, ButtonKind, CosmicTheme, icon, lookup_icon, radius, rgba, switch};
use cosmic_notifications_util::{Notification, markup::html_to_spans};
use gpui::{
    AnyElement, App, Context, Entity, FontStyle, FontWeight, HighlightStyle, ImageSource, Rgba,
    SharedString, StyledText, UnderlineStyle, Window, div, img, prelude::*, px,
};

use crate::{Notifications, Picture, fl, number};

/// The tallest the list grows before it scrolls.
const LIST_HEIGHT: f32 = 500.0;

pub struct Menu {
    source: Entity<Notifications>,
}

impl Menu {
    pub fn new(source: Entity<Notifications>, cx: &mut Context<Self>) -> Self {
        cx.observe(&source, |_, _, cx| cx.notify()).detach();
        Self { source }
    }

    /// One notification.
    fn card(&self, id: u32, cx: &App) -> Option<AnyElement> {
        let item = self.source.read(cx).groups.find(id)?;
        let theme = CosmicTheme::get(cx);
        let layer = theme.background(theme.frosted_applets);
        let (background, hover, text) = (
            rgba(layer.component.base),
            rgba(layer.component.hover),
            rgba(layer.component.on),
        );
        let link = rgba(theme.accent_text_color());
        let corners = radius(theme.radius_s());
        let (space_xxs, space_xs) = (px(theme.space_xxs().into()), px(theme.space_xs().into()));
        let notification = &item.notification;

        let picture = item.picture.as_ref().map(|picture| {
            match picture {
                Picture::File(path) => img(path.clone()),
                Picture::Pixels(image) => img(ImageSource::Render(image.clone())),
            }
            .size(px(16.0))
        });
        let close = {
            let source = self.source.clone();
            div()
                .id(("close", id as usize))
                .p(px(2.0))
                .rounded(corners)
                .hover(move |s| s.bg(hover))
                .children(
                    lookup_icon("window-close-symbolic").map(|path| icon(path, px(16.0), text)),
                )
                .on_click(move |_, _, cx| {
                    // The card below must not be clicked too.
                    cx.stop_propagation();
                    source.update(cx, |this, cx| this.dismiss_one(id, cx));
                })
        };
        let heading = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.0))
            .children(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(notification.app_name.clone())),
            )
            .child(duration_ago(notification))
            .child(close);

        let (body, styles) = body(&notification.body, link);
        let source = self.source.clone();
        let card = div()
            .id(("card", id as usize))
            .flex()
            .flex_col()
            .px(space_xs)
            .py(space_xxs)
            .rounded(corners)
            .bg(background)
            .text_color(text)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(move |_, _, cx| source.update(cx, |this, cx| this.activate(id, cx)))
            .child(heading)
            .child(
                div().child(SharedString::from(
                    notification
                        .summary
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                )),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .child(StyledText::new(body).with_highlights(styles)),
            );
        Some(card.into_any_element())
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source.clone();
        let notifications = source.read(cx);
        let theme = CosmicTheme::get(cx);
        let gap = px(theme.space_xxs().into());
        let margin = px(theme.space_m().into());
        let muted = rgba(theme.background(theme.frosted_applets).on);
        let do_not_disturb = notifications.config.do_not_disturb;

        let do_not_disturb_row = {
            let source = source.clone();
            menu_row(cx)
                .child(div().flex_1().child(fl!("do-not-disturb")))
                .child(switch("dnd", do_not_disturb, cx).on_click(move |_, _, cx| {
                    source.update(cx, |this, cx| this.set_do_not_disturb(!do_not_disturb, cx));
                }))
        };

        let groups: Vec<_> = notifications
            .groups
            .iter()
            .rev()
            .map(|group| {
                let shown = if group.expanded {
                    group.entries.len()
                } else {
                    1
                };
                let ids: Vec<_> = group
                    .entries
                    .iter()
                    .rev()
                    .take(shown)
                    .map(|item| item.notification.id)
                    .collect();
                (
                    group.app_name.clone(),
                    group.entries.len(),
                    group.expanded,
                    ids,
                )
            })
            .collect();

        let list = if groups.is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .py(px(8.0))
                .children(
                    lookup_icon("cosmic-applet-notification-symbolic")
                        .map(|path| icon(path, px(40.0), muted)),
                )
                .child(fl!("no-notifications"))
                .into_any_element()
        } else {
            let clear_all = {
                let source = source.clone();
                div().flex().justify_end().child(
                    Button::new("clear-all", fl!("clear-all"))
                        .kind(ButtonKind::Text)
                        .on_click(move |_, _, cx| {
                            source.update(cx, |this, cx| {
                                let items = this.groups.clear();
                                this.dismiss(items, cx);
                            });
                        }),
                )
            };
            let mut list = div()
                .id("list")
                .flex()
                .flex_col()
                .gap(gap)
                .px(margin)
                .max_h(px(LIST_HEIGHT))
                .overflow_y_scroll()
                .child(clear_all);
            for (index, (app_name, total, expanded, ids)) in groups.into_iter().enumerate() {
                let cards: Vec<_> = ids.into_iter().filter_map(|id| self.card(id, cx)).collect();
                let footer = (total > 1).then(|| {
                    let toggle = {
                        let (source, app_name) = (source.clone(), app_name.clone());
                        let label = if expanded {
                            fl!("show-less")
                        } else {
                            fl!("show-more", number("more", total - 1))
                        };
                        Button::new(("expand", index), label)
                            .kind(ButtonKind::Text)
                            .on_click(move |_, _, cx| {
                                source.update(cx, |this, cx| {
                                    this.groups.set_expanded(&app_name, !expanded);
                                    cx.notify();
                                });
                            })
                    };
                    let clear = expanded.then(|| {
                        let (source, app_name) = (source.clone(), app_name.clone());
                        Button::new(("clear-group", index), fl!("clear-group"))
                            .kind(ButtonKind::Text)
                            .on_click(move |_, _, cx| {
                                source.update(cx, |this, cx| {
                                    let items = this.groups.remove_group(&app_name);
                                    this.dismiss(items, cx);
                                });
                            })
                    });
                    div()
                        .flex()
                        .justify_end()
                        .gap(gap)
                        .child(toggle)
                        .children(clear)
                });
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(gap)
                        .children(cards)
                        .children(footer),
                );
            }
            list.into_any_element()
        };

        popup_container(
            div()
                .flex()
                .flex_col()
                .child(do_not_disturb_row)
                .child(menu_divider(cx))
                .child(list),
            cx,
        )
    }
}

fn duration_ago(notification: &Notification) -> String {
    let Some(elapsed) = notification.duration_since() else {
        return String::new();
    };
    let minutes = (elapsed.as_secs() / 60) as usize;
    match minutes / 60 {
        0 => fl!("minutes-ago", number("duration", minutes)),
        hours => fl!("hours-ago", number("duration", hours)),
    }
}

/// The body's text, and how to style runs of it.
fn body(markup: &str, link: Rgba) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut text = String::new();
    let mut styles = Vec::new();
    for span in html_to_spans(markup) {
        let start = text.len();
        text.push_str(&span.text);
        let format = span.format;
        if format == Default::default() || start == text.len() {
            continue;
        }
        styles.push((
            start..text.len(),
            HighlightStyle {
                color: format.link.then(|| link.into()),
                font_weight: format.bold.then_some(FontWeight::BOLD),
                font_style: format.italic.then_some(FontStyle::Italic),
                underline: (format.underline || format.link).then(|| UnderlineStyle {
                    thickness: px(1.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));
    }
    (text, styles)
}
