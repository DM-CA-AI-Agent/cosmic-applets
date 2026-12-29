// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The popup showing a tray item's menu.

use std::{collections::HashSet, sync::Arc};

use cosmic_gpui::applet::{menu_button, menu_divider, menu_row, popup_container};
use cosmic_gpui::{CosmicTheme, icon, lookup_icon, rgba};
use gpui::{
    AnyElement, App, Context, Entity, Image, ImageFormat, ImageSource, Window, div, img,
    prelude::*, px,
};

use crate::{Tray, item::Layout};

/// Menus nested deeper than this are not shown.
const MAX_DEPTH: usize = 8;
const ICON: f32 = 14.0;

pub struct Menu {
    tray: Entity<Tray>,
    item: String,
    /// The submenus which are unfolded.
    expanded: HashSet<i32>,
}

impl Menu {
    pub fn new(tray: Entity<Tray>, item: String, cx: &mut Context<Self>) -> Self {
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| {
            let item = this.item.clone();
            this.tray.update(cx, |tray, _| tray.menu_closed(item));
        })
        .detach();
        Self {
            tray,
            item,
            expanded: HashSet::new(),
        }
    }

    fn rows(
        &self,
        layout: &Layout,
        depth: usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for entry in layout.children().iter().filter(|entry| entry.visible()) {
            if entry.type_() == Some("separator") {
                rows.push(menu_divider(cx).into_any_element());
                continue;
            }
            let Some(label) = entry.label() else {
                continue;
            };
            let id = entry.id();
            let submenu = entry.children_display() == Some("submenu");
            let expanded = self.expanded.contains(&id);
            rows.push(self.row(entry, without_mnemonic(label), submenu, expanded, depth, cx));
            if submenu && expanded && depth < MAX_DEPTH {
                self.rows(entry, depth + 1, rows, cx);
            }
        }
    }

    fn row(
        &self,
        entry: &Layout,
        label: String,
        submenu: bool,
        expanded: bool,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = CosmicTheme::get(cx);
        let color = rgba(theme.background(theme.frosted_applets).on);
        let indent = px(f32::from(theme.space_m()) + 12.0 * depth as f32);
        let symbol = |name: &str, cx: &App| {
            let theme = CosmicTheme::get(cx);
            let color = rgba(theme.background(theme.frosted_applets).on);
            lookup_icon(name).map(|path| icon(path, px(ICON), color))
        };
        let picture = if let Some(data) = entry.icon_data() {
            let data = Arc::new(Image::from_bytes(ImageFormat::PNG, data.to_vec()));
            Some(
                img(ImageSource::Image(data))
                    .size(px(ICON))
                    .into_any_element(),
            )
        } else {
            entry
                .icon_name()
                .and_then(|name| symbol(name, cx))
                .map(IntoElement::into_any_element)
        };
        let checked = (entry.toggle_state() == Some(1))
            .then(|| symbol("emblem-ok-symbolic", cx))
            .flatten();
        let arrow = submenu
            .then(|| {
                symbol(
                    if expanded {
                        "go-down-symbolic"
                    } else {
                        "go-next-symbolic"
                    },
                    cx,
                )
            })
            .flatten();

        let content = div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(8.0))
            .children(picture)
            .child(div().flex_1().child(label))
            .children(checked)
            .children(arrow);

        let id = entry.id();
        if !entry.enabled() {
            return menu_row(cx)
                .pl(indent)
                .opacity(0.5)
                .child(content)
                .into_any_element();
        }
        menu_button(("entry", id as usize), cx)
            .pl(indent)
            .text_color(color)
            .on_click(cx.listener(move |this, _, window, cx| {
                if submenu {
                    if !this.expanded.remove(&id) {
                        this.expanded.insert(id);
                    }
                    cx.notify();
                } else {
                    let item = this.item.clone();
                    this.tray
                        .update(cx, |tray, cx| tray.click(item, id, window, cx));
                }
            }))
            .child(content)
            .into_any_element()
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = Vec::new();
        if let Some(layout) = self.tray.read(cx).menu(&self.item).cloned() {
            self.rows(&layout, 0, &mut rows, cx);
        }
        popup_container(div().flex().flex_col().children(rows), cx)
    }
}

/// A single underscore marks the key which picks the entry, and is not shown.
fn without_mnemonic(label: &str) -> String {
    let mut marked = false;
    label
        .chars()
        .filter(|&c| {
            let doubled = marked;
            marked = !marked && c == '_';
            c != '_' || doubled
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_single_underscores() {
        assert_eq!(without_mnemonic("_Quit"), "Quit");
        assert_eq!(without_mnemonic("snake__case"), "snake_case");
    }
}
