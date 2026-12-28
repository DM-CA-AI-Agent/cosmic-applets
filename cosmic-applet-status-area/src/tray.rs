// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Follows the tray items on the session bus and carries out what the applet
//! asks of them. Runs on the applet's tokio runtime.

use std::{collections::HashMap, path::PathBuf};

use cosmic_gpui::applet::spawn_tokio;
use futures::{StreamExt, channel::mpsc};
use zbus::{Connection, fdo::IntrospectableProxy, proxy::CacheProperties};

use crate::item::{DBusMenuProxy, Layout, Pixmap, StatusNotifierItemProxy};
use crate::status_notifier_watcher::cosmic_register;

/// What an item says about its icon.
pub struct IconData {
    pub name: String,
    pub pixmaps: Vec<Pixmap>,
    pub theme_path: Option<PathBuf>,
}

pub enum Event {
    Added {
        name: String,
        /// A click opens the menu, as the item does nothing else with it.
        is_menu: bool,
    },
    Removed(String),
    Icon(String, IconData),
    Menu(String, Layout),
}

pub enum Command {
    Activate {
        item: String,
        token: Option<String>,
    },
    Scroll {
        item: String,
        delta: i32,
        horizontal: bool,
    },
    /// The item's menu is about to be shown.
    OpenMenu(String),
    CloseMenu(String),
    Click {
        item: String,
        id: i32,
        token: Option<String>,
    },
}

#[zbus::proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher"
)]
trait StatusNotifierWatcher {
    fn register_status_notifier_host(&self, name: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> zbus::Result<Vec<String>>;

    #[zbus(signal)]
    fn status_notifier_item_registered(&self, name: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn status_notifier_item_unregistered(&self, name: &str) -> zbus::Result<()>;
}

/// Starts following the tray.
pub fn connect() -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (commands, command_receiver) = mpsc::unbounded();
    let (events, event_receiver) = mpsc::unbounded();
    spawn_tokio(async move {
        if let Err(error) = run(command_receiver, events).await {
            tracing::error!(%error, "lost the status notifier watcher");
        }
    });
    (commands, event_receiver)
}

struct Item {
    proxy: StatusNotifierItemProxy<'static>,
    menu: Option<DBusMenuProxy<'static>>,
    /// Stops the tasks which follow the item when dropped.
    _watch: Watch,
    menu_watch: Option<Watch>,
}

struct Watch(tokio::task::JoinHandle<()>);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
) -> zbus::Result<()> {
    let connection = Connection::session().await?;
    // Starts the watcher, if there is none running already.
    if let Err(error) = cosmic_register(&connection).await {
        tracing::warn!(%error, "failed to start the status notifier watcher");
    }
    let watcher = StatusNotifierWatcherProxy::new(&connection).await?;
    if let Some(name) = connection.unique_name()
        && let Err(error) = watcher.register_status_notifier_host(name.as_str()).await
    {
        tracing::warn!(%error, "failed to register as a status notifier host");
    }
    let mut registered = watcher
        .receive_status_notifier_item_registered()
        .await?
        .fuse();
    let mut unregistered = watcher
        .receive_status_notifier_item_unregistered()
        .await?
        .fuse();

    let mut items = HashMap::new();
    for name in watcher.registered_status_notifier_items().await? {
        add(&connection, name, &mut items, &events).await;
    }

    loop {
        futures::select! {
            signal = registered.next() => {
                let Some(signal) = signal else { return Ok(()) };
                if let Ok(args) = signal.args() {
                    add(&connection, args.name.to_owned(), &mut items, &events).await;
                }
            }
            signal = unregistered.next() => {
                let Some(signal) = signal else { return Ok(()) };
                if let Ok(args) = signal.args() && items.remove(args.name).is_some() {
                    events.unbounded_send(Event::Removed(args.name.to_owned())).ok();
                }
            }
            command = commands.next() => match command {
                Some(command) => handle(command, &mut items, &events),
                None => return Ok(()),
            }
        }
    }
}

/// An item is registered as `service` or `service/path`.
fn destination(name: &str) -> (&str, &str) {
    match name.find('/') {
        Some(slash) => name.split_at(slash),
        None => (name, "/StatusNotifierItem"),
    }
}

async fn new_item(
    connection: &Connection,
    name: &str,
    events: &mpsc::UnboundedSender<Event>,
) -> zbus::Result<(Item, bool)> {
    let (service, path) = destination(name);
    let proxy = StatusNotifierItemProxy::builder(connection)
        // Status icons don't seem to report property changes the normal way.
        .cache_properties(CacheProperties::No)
        .destination(service.to_owned())
        .path(path.to_owned())
        .build()
        .await?;
    let can_activate = match IntrospectableProxy::builder(connection)
        .destination(service.to_owned())
        .path(path.to_owned())
        .build()
        .await?
        .introspect()
        .await
    {
        Ok(xml) => xml.contains(r#"<method name="Activate""#),
        Err(_) => true,
    };
    let is_menu = proxy.item_is_menu().await.unwrap_or(false) || !can_activate;
    let menu = match proxy.menu().await {
        Ok(path) => Some(
            DBusMenuProxy::builder(connection)
                .destination(service.to_owned())
                .path(path)
                .build()
                .await?,
        ),
        Err(_) => None,
    };
    let watch = Watch(tokio::spawn(follow_icon(
        proxy.clone(),
        name.to_owned(),
        events.clone(),
    )));
    let item = Item {
        proxy,
        menu,
        _watch: watch,
        menu_watch: None,
    };
    Ok((item, is_menu))
}

async fn add(
    connection: &Connection,
    name: String,
    items: &mut HashMap<String, Item>,
    events: &mpsc::UnboundedSender<Event>,
) {
    // Announced first, so that the icon which follows has a place to go.
    events
        .unbounded_send(Event::Added {
            name: name.clone(),
            is_menu: false,
        })
        .ok();
    match new_item(connection, &name, events).await {
        Ok((item, is_menu)) => {
            events
                .unbounded_send(Event::Added {
                    name: name.clone(),
                    is_menu,
                })
                .ok();
            items.insert(name, item);
        }
        Err(error) => {
            tracing::warn!(%error, item = name, "failed to read the tray item");
            events.unbounded_send(Event::Removed(name)).ok();
        }
    }
}

async fn follow_icon(
    proxy: StatusNotifierItemProxy<'static>,
    item: String,
    events: mpsc::UnboundedSender<Event>,
) {
    let changes = match proxy.receive_new_icon().await {
        Ok(changes) => changes.map(|_| ()).boxed(),
        Err(error) => {
            tracing::warn!(%error, item, "cannot follow the icon");
            futures::stream::pending().boxed()
        }
    };
    let mut changes = futures::stream::once(async {}).chain(changes).boxed();
    while changes.next().await.is_some() {
        let theme_path = proxy.icon_theme_path().await.ok().map(PathBuf::from);
        let data = IconData {
            name: proxy.icon_name().await.unwrap_or_default(),
            pixmaps: proxy.icon_pixmap().await.unwrap_or_default(),
            theme_path: theme_path.filter(|path| !path.as_os_str().is_empty()),
        };
        if events
            .unbounded_send(Event::Icon(item.clone(), data))
            .is_err()
        {
            break;
        }
    }
}

/// Sends the menu, and sends it again whenever the item changes it.
async fn follow_menu(
    menu: DBusMenuProxy<'static>,
    item: String,
    events: mpsc::UnboundedSender<Event>,
) {
    let (Ok(layouts), Ok(properties)) = (
        menu.receive_layout_updated().await,
        menu.receive_items_properties_updated().await,
    ) else {
        tracing::warn!(item, "cannot follow the menu");
        return;
    };
    menu.event(0, "opened", &0i32.into(), 0).await.ok();
    menu.about_to_show(0).await.ok();
    let mut changes = futures::stream_select!(layouts.map(|_| ()), properties.map(|_| ()));
    loop {
        match menu.get_layout(0, -1, &[]).await {
            Ok((_, layout)) => {
                if events
                    .unbounded_send(Event::Menu(item.clone(), layout))
                    .is_err()
                {
                    break;
                }
            }
            Err(error) => tracing::warn!(%error, item, "cannot read the menu"),
        }
        if changes.next().await.is_none() {
            break;
        }
    }
}

/// Requests to an item run on their own, so that one which does not answer
/// holds nothing else up.
fn handle(
    command: Command,
    items: &mut HashMap<String, Item>,
    events: &mpsc::UnboundedSender<Event>,
) {
    let name = match &command {
        Command::Activate { item, .. }
        | Command::Scroll { item, .. }
        | Command::Click { item, .. }
        | Command::OpenMenu(item)
        | Command::CloseMenu(item) => item,
    };
    let Some(item) = items.get_mut(name) else {
        return;
    };
    match command {
        Command::Activate { token, .. } => {
            let proxy = item.proxy.clone();
            tokio::spawn(async move {
                if let Some(token) = token {
                    proxy.provide_xdg_activation_token(token).await.ok();
                }
                if let Err(error) = proxy.activate(0, 0).await {
                    tracing::warn!(%error, "activating the tray item failed");
                }
            });
        }
        Command::Scroll {
            delta, horizontal, ..
        } => {
            let proxy = item.proxy.clone();
            tokio::spawn(async move {
                let orientation = if horizontal { "horizontal" } else { "vertical" };
                if let Err(error) = proxy.scroll(delta, orientation).await {
                    tracing::warn!(%error, "scrolling the tray item failed");
                }
            });
        }
        Command::OpenMenu(name) => {
            item.menu_watch = item
                .menu
                .clone()
                .map(|menu| Watch(tokio::spawn(follow_menu(menu, name, events.clone()))));
        }
        Command::CloseMenu(_) => {
            item.menu_watch = None;
            if let Some(menu) = item.menu.clone() {
                tokio::spawn(async move {
                    menu.event(0, "closed", &0i32.into(), 0).await.ok();
                });
            }
        }
        Command::Click { id, token, .. } => {
            let proxy = item.proxy.clone();
            let Some(menu) = item.menu.clone() else {
                return;
            };
            tokio::spawn(async move {
                if let Some(token) = token {
                    proxy.provide_xdg_activation_token(token).await.ok();
                }
                if let Err(error) = menu.event(id, "clicked", &0i32.into(), 0).await {
                    tracing::warn!(%error, "the menu item could not be clicked");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_may_name_its_path() {
        assert_eq!(destination(":1.5"), (":1.5", "/StatusNotifierItem"));
        assert_eq!(destination(":1.5/org/a"), (":1.5", "/org/a"));
    }
}
