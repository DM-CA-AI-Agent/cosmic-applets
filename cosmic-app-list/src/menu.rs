// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The menu a right click on an icon opens.

use cosmic_applet_toplevels::Request;
use cosmic_gpui::applet::{menu_button, menu_divider, popup_container};
use cosmic_gpui::{CosmicTheme, lookup_icon, rgba};
use cosmic_launch::gpu;
use gpui::{Context, Entity, SharedString, Window, div, prelude::*, px};

use crate::AppList;
use crate::fl;

pub struct Menu {
    applet: Entity<AppList>,
    id: u32,
}

impl Menu {
    pub fn new(applet: Entity<AppList>, id: u32, cx: &mut Context<Self>) -> Self {
        cx.observe(&applet, |_, _, cx| cx.notify()).detach();
        Self { applet, id }
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let accent = rgba(theme.accent_color());
        let list = self.applet.read(cx);
        let Some(item) = list.dock.item(self.id) else {
            window.remove_window();
            return div().into_any_element();
        };
        let id = self.id;
        let app = item.app.clone();
        let pinned = list.dock.is_pinned(id);
        let windows: Vec<_> = list
            .windows_of(item)
            .iter()
            .map(|w| (w.foreign_toplevel.clone(), w.title.clone()))
            .collect();
        let gpus: Vec<_> = list.gpus.iter().map(|gpu| gpu.name.clone()).collect();
        let default_gpu = if app.prefers_dgpu {
            gpu::Preference::NonDefault
        } else {
            gpu::Preference::Default
        }
        .select(&list.gpus);
        let applet = self.applet.clone();

        // The label of a row, the action of the app it starts, and the GPU.
        let mut starts: Vec<(SharedString, Option<String>, Option<gpu::Preference>)> = Vec::new();
        if app.exec.is_some() {
            if !windows.is_empty() {
                if !app.single_main_window {
                    starts.push((fl!("new-window").into(), None, None));
                }
            } else if gpus.len() > 1 {
                for (index, name) in gpus.iter().enumerate() {
                    let is_default = default_gpu == Some(index);
                    let mut label = fl!("run-on", gpu = name.clone());
                    if is_default {
                        label = format!("{label} {}", fl!("run-on-default"));
                    }
                    let preference = (!is_default).then_some(gpu::Preference::Id(index));
                    starts.push((label.into(), None, preference));
                }
            } else {
                starts.push((fl!("run").into(), None, None));
            }
            for action in &app.actions {
                if action.name != "new-window" {
                    starts.push((action.name.clone().into(), Some(action.name.clone()), None));
                }
            }
        }
        let has_starts = !starts.is_empty();
        let starts = starts
            .into_iter()
            .enumerate()
            .map(|(index, (label, action, preference))| {
                let (applet, app) = (applet.clone(), app.clone());
                menu_button(("start", index), cx)
                    .child(label)
                    .on_click(move |_, window, cx| {
                        applet.update(cx, |list, cx| {
                            list.launch(app.clone(), action.clone(), preference, window, cx)
                        });
                    })
            })
            .collect::<Vec<_>>();

        let has_windows = !windows.is_empty();
        let quit = if windows.len() > 1 {
            fl!("quit-all")
        } else {
            fl!("quit")
        };
        let titles = windows
            .into_iter()
            .enumerate()
            .map(|(index, (handle, title))| {
                let applet = applet.clone();
                menu_button(("window", index), cx)
                    .child(div().min_w_0().truncate().child(title))
                    .on_click(move |_, window, cx| {
                        applet.read(cx).request(Request::Activate(handle.clone()));
                        window.remove_window();
                    })
            })
            .collect::<Vec<_>>();

        let pin = {
            let applet = applet.clone();
            menu_button("pin", cx)
                .children(
                    pinned
                        .then(|| lookup_icon("checkbox-checked-symbolic"))
                        .flatten()
                        .map(|icon| cosmic_gpui::icon(icon, px(16.0), accent)),
                )
                .child(fl!("pin"))
                .on_click(move |_, window, cx| {
                    applet.update(cx, |list, cx| {
                        list.change_pinned(
                            |dock| {
                                if pinned {
                                    dock.unpin(id)
                                } else {
                                    dock.move_pinned(id, usize::MAX)
                                }
                            },
                            cx,
                        )
                    });
                    window.remove_window();
                })
        };
        let quit = has_windows.then(|| {
            let applet = applet.clone();
            menu_button("quit", cx)
                .child(quit)
                .on_click(move |_, window, cx| {
                    applet.read(cx).quit(id);
                    window.remove_window();
                })
        });

        popup_container(
            div()
                .flex()
                .flex_col()
                .children(starts)
                .when(has_starts, |s| s.child(menu_divider(cx)))
                .children(titles)
                .when(has_windows, |s| s.child(menu_divider(cx)))
                .child(pin)
                .when_some(quit, |s, quit| s.child(menu_divider(cx)).child(quit)),
            cx,
        )
    }
}
