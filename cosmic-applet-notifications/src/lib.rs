// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod daemon;
mod groups;
mod localize;
mod view;

use std::{collections::HashMap, os::unix::net::UnixStream, path::PathBuf, sync::Arc};

use cosmic_config::{Config, CosmicConfigEntry};
use cosmic_gpui::applet::{Applet, Popup, autosize, follow_config};
use cosmic_gpui::lookup_icon;
use cosmic_notifications_config::NotificationsConfig;
use cosmic_notifications_util::{ActionId, IconSource, Notification};
use daemon::{Command, Event};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, MouseButton, RenderImage, Window, div, prelude::*};
use groups::Groups;

const APP_ID: &str = "com.system76.CosmicAppletNotifications";

pub fn run() {
    let socket = daemon::private_socket();
    localize::localize();
    Applet::from_env().run(APP_ID, move |applet, _, cx| {
        cx.new(|cx| Notifications::new(applet, socket, cx))
    });
}

/// The picture next to a notification's application name.
enum Picture {
    File(PathBuf),
    Pixels(Arc<RenderImage>),
}

struct Item {
    notification: Notification,
    picture: Option<Picture>,
}

impl groups::Entry for Item {
    fn id(&self) -> u32 {
        self.notification.id
    }

    fn app_name(&self) -> &str {
        &self.notification.app_name
    }
}

fn picture(notification: &Notification) -> Option<Picture> {
    match notification.icon_source()? {
        IconSource::Name(name) => lookup_icon(name).map(Picture::File),
        IconSource::Path(path) => Some(Picture::File(path)),
        IconSource::Rgba {
            width,
            height,
            data,
        } => {
            let mut pixels = image::RgbaImage::from_raw(width, height, data.to_vec())?;
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            let image = RenderImage::new(vec![image::Frame::new(pixels)]);
            Some(Picture::Pixels(Arc::new(image)))
        }
    }
}

/// The action a click on a notification runs, if it offers any.
fn default_action(actions: &[(ActionId, String)]) -> Option<String> {
    actions
        .iter()
        .find(|(id, _)| *id == ActionId::Default)
        .or_else(|| actions.first())
        .map(|(id, _)| id.to_string())
}

struct Notifications {
    applet: Applet,
    popup: Popup,
    config: NotificationsConfig,
    store: Option<Config>,
    groups: Groups<Item>,
    daemon: mpsc::UnboundedSender<Command>,
}

impl Notifications {
    fn new(applet: Applet, socket: Option<UnixStream>, cx: &mut Context<Self>) -> Self {
        let config = follow_config(
            cosmic_notifications_config::ID,
            cx,
            |this: &mut Self, config, cx| {
                this.config = config;
                cx.notify();
            },
        );
        let store = Config::new(
            cosmic_notifications_config::ID,
            NotificationsConfig::VERSION,
        )
        .map_err(|error| tracing::error!(%error, "cannot change the configuration"))
        .ok();

        let (daemon, mut events) = daemon::connect(socket);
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

        Self {
            applet,
            popup: Popup::default(),
            config,
            store,
            groups: Groups::default(),
            daemon,
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Notification(notification) => {
                let item = Item {
                    picture: picture(&notification),
                    notification: *notification,
                };
                let replaced = self.groups.insert(item);
                release(replaced, cx);
            }
            Event::Closed(id) => {
                let removed = self.groups.remove(id);
                release(removed, cx);
            }
        }
        cx.notify();
    }

    fn send(&self, command: Command) {
        if self.daemon.unbounded_send(command).is_err() {
            tracing::error!("the notification daemon connection has stopped");
        }
    }

    /// Takes these off the list and tells the daemon they were dismissed.
    fn dismiss(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        for item in &items {
            self.send(Command::Dismiss(item.notification.id));
        }
        release(items, cx);
        cx.notify();
    }

    fn dismiss_one(&mut self, id: u32, cx: &mut Context<Self>) {
        let items = self.groups.remove(id);
        self.dismiss(items, cx);
    }

    fn activate(&mut self, id: u32, cx: &mut Context<Self>) {
        let action = self
            .groups
            .find(id)
            .and_then(|item| default_action(&item.notification.actions));
        match action {
            Some(action) => self.send(Command::Invoke(id, action)),
            None => self.dismiss_one(id, cx),
        }
    }

    fn set_do_not_disturb(&mut self, on: bool, cx: &mut Context<Self>) {
        self.config.do_not_disturb = on;
        if let Some(store) = &self.store
            && let Err(error) = self.config.write_entry(store)
        {
            tracing::error!(%error, "failed to save do not disturb");
        }
        cx.notify();
    }

    fn icon_name(&self) -> &'static str {
        if self.config.do_not_disturb {
            "cosmic-applet-notification-disabled-symbolic"
        } else if self.groups.is_empty() {
            "cosmic-applet-notification-symbolic"
        } else {
            "cosmic-applet-notification-new-symbolic"
        }
    }
}

/// Frees the textures of notifications which are gone.
fn release(items: impl IntoIterator<Item = Item>, cx: &mut Context<Notifications>) {
    for item in items {
        if let Some(Picture::Pixels(image)) = item.picture {
            cx.drop_image(image, None);
        }
    }
}

impl Render for Notifications {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon(self.icon_name()) {
            Some(path) => self.applet.icon_button("button", path, cx),
            None => self.applet.button("button", cx),
        };
        div().size_full().child(autosize(button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                let applet = this.applet.clone();
                let source = cx.entity();
                this.popup.toggle(&applet, window, cx, |_, cx| {
                    cx.new(|cx| view::Menu::new(source, cx))
                });
            }),
        )))
    }
}

/// The arguments of a message with one number in it.
fn number(name: &'static str, value: usize) -> HashMap<&'static str, usize> {
    HashMap::from([(name, value)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_prefers_the_default_action() {
        let action = |id| (id, String::new());
        let custom = action(ActionId::Custom("reply".into()));
        assert_eq!(default_action(&[]), None);
        assert_eq!(
            default_action(std::slice::from_ref(&custom)).as_deref(),
            Some("reply")
        );
        assert_eq!(
            default_action(&[custom, action(ActionId::Default)]).as_deref(),
            Some("default")
        );
    }
}
