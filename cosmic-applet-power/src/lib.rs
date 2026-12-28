// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{future::Future, process::Command, sync::LazyLock};

use cosmic_gpui::applet::{
    Applet, Popup, autosize, launch, launch_activated, menu_button, menu_divider, popup_container,
};
use cosmic_gpui::{CosmicTheme, icon, lookup_icon, radius, rgba};
use cosmic_login1_zbus::{
    manager::ManagerProxy,
    session::{SessionClass, SessionProxy, SessionType},
    user::UserProxy,
};
use gpui::{
    AnyElement, App, Context, ElementId, MouseButton, SharedString, Window, div, prelude::*, px,
};
use rustix::process::getuid;
use zbus::Connection;

pub mod cosmic_session;
mod localize;
pub mod session_manager;

use crate::{cosmic_session::CosmicSessionProxy, session_manager::SessionManagerProxy};

const APP_ID: &str = "com.system76.CosmicAppletPower";

pub fn run() {
    localize::localize();
    Applet::from_env().run(APP_ID, |applet, _, cx| {
        cx.new(|_| Power {
            applet,
            popup: Popup::default(),
        })
    });
}

/// Runs a D-Bus call. zbus is built for tokio, which GPUI does not run.
fn system_call(call: impl Future<Output = zbus::Result<()>> + Send + 'static) {
    static RUNTIME: LazyLock<std::io::Result<tokio::runtime::Runtime>> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
    });
    match RUNTIME.as_ref() {
        Ok(runtime) => {
            runtime.spawn(async move {
                if let Err(error) = call.await {
                    tracing::error!(%error, "the system refused the request");
                }
            });
        }
        Err(error) => tracing::error!(%error, "could not start the D-Bus runtime"),
    }
}

#[derive(Debug, Clone, Copy)]
enum PowerAction {
    Lock,
    LogOut,
    Suspend,
    Restart,
    Shutdown,
}

impl PowerAction {
    /// The argument with which cosmic-osd asks for confirmation first.
    fn confirmation(self) -> Option<&'static str> {
        match self {
            PowerAction::LogOut => Some("log-out"),
            PowerAction::Restart => Some("restart"),
            PowerAction::Shutdown => Some("shutdown"),
            PowerAction::Lock | PowerAction::Suspend => None,
        }
    }

    fn perform(self) {
        match self {
            PowerAction::Lock => system_call(lock()),
            PowerAction::LogOut => system_call(log_out()),
            PowerAction::Suspend => system_call(suspend()),
            PowerAction::Restart => system_call(restart()),
            PowerAction::Shutdown => system_call(shutdown()),
        }
    }

    /// Asks cosmic-osd to confirm, or acts directly where there is nothing to
    /// confirm or cosmic-osd is missing.
    fn choose(self) {
        if let Some(argument) = self.confirmation() {
            let mut command = Command::new("cosmic-osd");
            command.arg(argument);
            if launch(command) {
                return;
            }
        }
        self.perform();
    }
}

struct Power {
    applet: Applet,
    popup: Popup,
}

impl Render for Power {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = match lookup_icon("system-shutdown-symbolic") {
            Some(path) => self.applet.icon_button("button", path, cx),
            None => self.applet.button("button", cx),
        };
        div().size_full().child(autosize(button.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                let applet = this.applet.clone();
                this.popup
                    .toggle(&applet, window, cx, |_, cx| cx.new(|_| Menu));
            }),
        )))
    }
}

/// The contents of the popup.
struct Menu;

impl Menu {
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opened = launch_activated(Command::new("cosmic-settings"), window, cx);
        cx.spawn_in(window, async move |_, cx| {
            opened.await;
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
    }

    fn row(
        &self,
        action: PowerAction,
        icon_name: &str,
        label: String,
        shortcut: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        menu_button(SharedString::from(label.clone()), cx)
            .children(text_icon(icon_name, 24.0, cx))
            .child(label)
            .child(div().flex_1())
            .child(shortcut)
            .on_click(move |_, window, _| {
                action.choose();
                window.remove_window();
            })
    }

    fn large_button(
        &self,
        action: PowerAction,
        icon_name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let colors = &theme.text_button;
        let (hover, pressed) = (rgba(colors.hover), rgba(colors.pressed));
        let radius = radius(theme.radius_s());
        div()
            .id(ElementId::from(SharedString::from(icon_name.to_string())))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .h(px(76.0))
            .rounded(radius)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .children(text_icon(icon_name, 40.0, cx))
            .on_click(move |_, window, _| {
                action.choose();
                window.remove_window();
            })
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let space = px(CosmicTheme::get(cx).space_m().into());
        let settings = menu_button("settings", cx)
            .child(fl!("settings"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        let buttons = div()
            .flex()
            .gap(space)
            .px(space)
            .child(self.large_button(PowerAction::Suspend, "system-suspend-symbolic", cx))
            .child(self.large_button(PowerAction::Restart, "system-reboot-symbolic", cx))
            .child(self.large_button(PowerAction::Shutdown, "system-shutdown-symbolic", cx));
        popup_container(
            div()
                .flex()
                .flex_col()
                .child(settings)
                .child(menu_divider(cx))
                .child(self.row(
                    PowerAction::Lock,
                    "system-lock-screen-symbolic",
                    fl!("lock-screen"),
                    fl!("lock-screen-shortcut"),
                    cx,
                ))
                .child(self.row(
                    PowerAction::LogOut,
                    "system-log-out-symbolic",
                    fl!("log-out"),
                    fl!("log-out-shortcut"),
                    cx,
                ))
                .child(menu_divider(cx))
                .child(buttons),
            cx,
        )
    }
}

/// A symbolic icon in the popup's text color.
fn text_icon(name: &str, size: f32, cx: &App) -> Option<AnyElement> {
    let theme = CosmicTheme::get(cx);
    let color = rgba(theme.background(theme.frosted_applets).on);
    lookup_icon(name).map(|path| icon(path, px(size), color).into_any_element())
}

// ### System helpers

async fn restart() -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager_proxy = ManagerProxy::new(&connection).await?;
    manager_proxy.reboot(true).await
}

async fn shutdown() -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager_proxy = ManagerProxy::new(&connection).await?;
    manager_proxy.power_off(true).await
}

async fn suspend() -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager_proxy = ManagerProxy::new(&connection).await?;
    manager_proxy.suspend(true).await
}

async fn lock() -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager_proxy = ManagerProxy::new(&connection).await?;
    // Get the session this current process is running in
    let our_uid = getuid().as_raw() as u32;
    let user_path = manager_proxy.get_user(our_uid).await?;
    let user = UserProxy::builder(&connection)
        .path(user_path)
        .build()
        .await?;
    // Lock all non-TTY sessions of this user
    let sessions = user.sessions().await?;
    let mut locked_successfully = false;
    for (_, session_path) in sessions {
        let Ok(session) = SessionProxy::builder(&connection)
            .path(session_path)
            .build()
            .await
        else {
            continue;
        };

        if session.class().await == Ok(SessionClass::User)
            && session.type_().await? != SessionType::TTY
            && session.lock().await.is_ok()
        {
            locked_successfully = true;
        }
    }

    if locked_successfully {
        Ok(())
    } else {
        Err(zbus::Error::Failure("locking session failed".to_string()))
    }
}

async fn log_out() -> zbus::Result<()> {
    let session_type = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let connection = Connection::session().await?;
    if let Some("pop:GNOME") = session_type.as_ref().map(|s| s.trim()) {
        let manager_proxy = SessionManagerProxy::new(&connection).await?;
        manager_proxy.logout(0).await?;
    } else {
        // By default assume COSMIC
        let cosmic_session = CosmicSessionProxy::new(&connection).await?;
        cosmic_session.exit().await?;
    }
    Ok(())
}
