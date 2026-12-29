// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The system tray: the icons of programs which offer a status notifier item.

use std::{env, process, time::Duration};

use cosmic_gpui::applet::{Applet, Popup, activation_token, autosize};
use cosmic_gpui::{CosmicTheme, icon, rgba};
use futures::{FutureExt, StreamExt, channel::mpsc};
use gpui::{
    Bounds, Context, ImageSource, MouseButton, Pixels, ScrollEvent, Window, div, img, point,
    prelude::*, px,
};

use crate::icon::Icon;
use crate::item::Layout;
use crate::menu::Menu;
use crate::tray::{Command, Event};

mod icon;
mod item;
mod menu;
mod server;
pub mod status_notifier_watcher;
mod tray;
mod unique_names;

const APP_ID: &str = "com.system76.CosmicAppletStatusArea";
/// How far a touchpad scrolls to make one line.
const LINE: Pixels = px(20.0);
/// The longest a click waits for the menu's popup to hand out a token.
const TOKEN_TIMEOUT: Duration = Duration::from_millis(500);

pub fn run() {
    match env::args().nth(1) {
        Some(arg) if arg == "--status-notifier-watcher" => status_notifier_watcher::run(),
        Some(arg) => {
            tracing::error!("invalid argument `{arg}` for the status-area applet");
            process::exit(1);
        }
        None => Applet::from_env().run(APP_ID, |applet, _, cx| cx.new(|cx| Tray::new(applet, cx))),
    }
}

struct Item {
    name: String,
    is_menu: bool,
    icon: Icon,
    layout: Option<Layout>,
    /// Scrolling which has not yet added up to a whole line.
    scrolled: (f32, f32),
}

pub struct Tray {
    applet: Applet,
    /// In the order they appeared.
    items: Vec<Item>,
    commands: mpsc::UnboundedSender<Command>,
    popup: Popup,
    /// The item whose menu was opened last.
    open: Option<String>,
}

/// Takes the whole lines out of `pending` after adding `lines` to it.
fn steps(pending: &mut f32, lines: f32) -> i32 {
    *pending += lines;
    let whole = pending.trunc();
    *pending -= whole;
    whole as i32
}

impl Tray {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let (commands, mut events) = tray::connect();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.apply(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            applet,
            items: Vec::new(),
            commands,
            popup: Popup::default(),
            open: None,
        }
    }

    fn item_mut(&mut self, name: &str) -> Option<&mut Item> {
        self.items.iter_mut().find(|item| item.name == name)
    }

    pub fn menu(&self, name: &str) -> Option<&Layout> {
        let item = self.items.iter().find(|item| item.name == name)?;
        item.layout.as_ref()
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Added { name, is_menu } => match self.item_mut(&name) {
                Some(item) => item.is_menu = is_menu,
                None => self.items.push(Item {
                    name,
                    is_menu,
                    icon: Icon::Missing,
                    layout: None,
                    scrolled: (0.0, 0.0),
                }),
            },
            Event::Removed(name) => {
                if let Some(index) = self.items.iter().position(|item| item.name == name) {
                    if let Icon::Pixels(image) = self.items.remove(index).icon {
                        cx.drop_image(image, None);
                    }
                    if self.open.as_ref() == Some(&name) {
                        self.popup.close(cx);
                        self.open = None;
                    }
                }
            }
            Event::Icon(name, data) => {
                let icon = icon::resolve(&data.name, data.pixmaps, data.theme_path.as_deref());
                if let Some(item) = self.item_mut(&name)
                    && let Icon::Pixels(image) = std::mem::replace(&mut item.icon, icon)
                {
                    cx.drop_image(image, None);
                }
            }
            Event::Menu(name, layout) => {
                if let Some(item) = self.item_mut(&name) {
                    item.layout = Some(layout);
                }
            }
        }
        cx.notify();
    }

    fn send(&self, command: Command) {
        self.commands.unbounded_send(command).ok();
    }

    /// Where the icon at `index` is in the applet's window.
    fn cell(&self, index: usize) -> Bounds<Pixels> {
        let size = self.applet.window_size();
        let origin = if self.applet.is_horizontal() {
            point(size.width * index as f32, px(0.0))
        } else {
            point(px(0.0), size.height * index as f32)
        };
        Bounds::new(origin, size)
    }

    /// Opens the menu of an item, or closes it if it is open.
    fn toggle_menu(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.open.as_ref() == Some(&name) && self.popup.is_open(cx);
        if was_open {
            self.popup.close(cx);
            self.open = None;
            return;
        }
        let Some(index) = self.items.iter().position(|item| item.name == name) else {
            return;
        };
        self.open = Some(name.clone());
        self.send(Command::OpenMenu(name.clone()));
        let tray = cx.entity();
        self.popup
            .open_at(&self.applet, self.cell(index), window, cx, |_, cx| {
                cx.new(|cx| Menu::new(tray, name, cx))
            });
    }

    pub fn menu_closed(&mut self, name: String) {
        self.send(Command::CloseMenu(name));
    }

    /// An entry of a menu was chosen. `window` is the menu's popup.
    pub fn click(&mut self, item: String, id: i32, window: &mut Window, cx: &mut Context<Self>) {
        // The program needs a token to raise a window, and the popup has to
        // stay until the compositor has given one.
        let token = activation_token(APP_ID, window, cx);
        let timeout = cx.background_executor().timer(TOKEN_TIMEOUT);
        cx.spawn(async move |this, cx| {
            let token = futures::select_biased! {
                token = token.fuse() => token,
                _ = timeout.fuse() => None,
            };
            this.update(cx, |this, cx| {
                this.send(Command::Click { item, id, token });
                this.popup.close(cx);
                this.open = None;
            })
            .ok();
        })
        .detach();
    }

    fn activate(&mut self, item: String, window: &mut Window, cx: &mut Context<Self>) {
        let token = activation_token(APP_ID, window, cx);
        cx.spawn(async move |this, cx| {
            let token = token.await;
            this.update(cx, |this, _| {
                this.send(Command::Activate { item, token });
            })
            .ok();
        })
        .detach();
    }

    fn scroll(&mut self, name: &str, event: &ScrollEvent, window: &Window) {
        let delta = event.delta.pixel_delta(LINE, window.viewport_size());
        let Some(item) = self.item_mut(name) else {
            return;
        };
        let x = steps(&mut item.scrolled.0, delta.x / LINE);
        let y = steps(&mut item.scrolled.1, delta.y / LINE);
        let (delta, horizontal) = if y != 0 { (y, false) } else { (x, true) };
        if delta != 0 {
            self.send(Command::Scroll {
                item: name.to_owned(),
                delta,
                horizontal,
            });
        }
    }

    fn button(&self, index: usize, item: &Item, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let color = rgba(theme.background(theme.frosted_applets).on);
        let size = self.applet.icon_size(true);
        let picture = match &item.icon {
            Icon::Symbolic(path) => Some(icon(path.clone(), size, color).into_any_element()),
            Icon::Colored(path) => Some(img(path.clone()).size(size).into_any_element()),
            Icon::Pixels(image) => Some(
                img(ImageSource::Render(image.clone()))
                    .size(size)
                    .into_any_element(),
            ),
            Icon::Missing => None,
        };
        let is_menu = item.is_menu;
        let (left, right, middle) = (item.name.clone(), item.name.clone(), item.name.clone());
        let mut button = self
            .applet
            .button(("item", index), cx)
            .w(self.applet.window_size().width)
            .children(picture)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.toggle_menu(right.clone(), window, cx)),
            )
            .on_scroll(
                cx.listener(move |this, event, window, _| this.scroll(&middle, event, window)),
            );
        button = if is_menu {
            button.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.toggle_menu(left.clone(), window, cx)),
            )
        } else {
            button.on_click(
                cx.listener(move |this, _, window, cx| this.activate(left.clone(), window, cx)),
            )
        };
        button
    }
}

impl Render for Tray {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| self.button(index, item, cx).into_any_element())
            .collect::<Vec<_>>();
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
    fn small_scrolls_add_up_to_lines() {
        let mut pending = 0.0;
        assert_eq!(steps(&mut pending, 0.6), 0);
        assert_eq!(steps(&mut pending, 0.6), 1);
        assert_eq!(steps(&mut pending, -2.4), -2);
    }
}
