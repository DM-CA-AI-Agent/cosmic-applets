// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The connections to the notification daemon.

use std::{
    collections::HashMap,
    os::{
        fd::{BorrowedFd, FromRawFd, RawFd},
        unix::net::UnixStream,
    },
};

use cosmic_gpui::applet::spawn_tokio;
use cosmic_notifications_util::Notification;
use futures::{StreamExt, channel::mpsc};
use zbus::{connection::Builder, proxy};

pub enum Event {
    Notification(Box<Notification>),
    /// The daemon or the sender closed it.
    Closed(u32),
}

pub enum Command {
    Dismiss(u32),
    Invoke(u32, String),
}

#[proxy(
    default_service = "com.system76.NotificationsApplet",
    interface = "com.system76.NotificationsApplet",
    default_path = "/com/system76/NotificationsApplet"
)]
trait NotificationsApplet {
    #[zbus(signal)]
    fn notify(
        &self,
        app_name: &str,
        id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<&str>,
        hints: HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<()>;

    fn invoke_action(&self, id: u32, action: String) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

/// The private connection to the daemon which the session handed down. Call
/// it once, and before anything is started which could inherit it.
pub fn private_socket() -> Option<UnixStream> {
    let fd: RawFd = std::env::var("COSMIC_NOTIFICATIONS").ok()?.parse().ok()?;
    if fd <= 2 {
        return None;
    }
    // SAFETY: only the flags are changed, and a closed descriptor makes the
    // call fail, which returns before anything takes ownership of it.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    let flags = rustix::io::fcntl_getfd(borrowed).ok()?;
    rustix::io::fcntl_setfd(borrowed, flags | rustix::io::FdFlags::CLOEXEC).ok()?;
    // SAFETY: the session opened this descriptor for this process to own, and
    // nothing else in the process takes it.
    Some(unsafe { UnixStream::from_raw_fd(fd) })
}

/// Follows the daemon, reporting on the returned receiver.
pub fn connect(
    socket: Option<UnixStream>,
) -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (commands, command_receiver) = mpsc::unbounded();
    let (events, event_receiver) = mpsc::unbounded();
    spawn_tokio(async move {
        if let Err(error) = run(socket, command_receiver, events).await {
            tracing::error!(%error, "lost the notification daemon");
        }
    });
    (commands, event_receiver)
}

async fn run(
    socket: Option<UnixStream>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
) -> zbus::Result<()> {
    let session = zbus::Connection::session().await?;
    let public = NotificationsProxy::new(&session).await?;
    let mut closed = public.receive_notification_closed().await?.fuse();

    let private = match socket {
        Some(socket) => {
            socket.set_nonblocking(true)?;
            let connection = Builder::unix_stream(socket).p2p().build().await?;
            Some(NotificationsAppletProxy::new(&connection).await?)
        }
        None => {
            tracing::error!("no connection to the notification daemon was handed down");
            None
        }
    };
    let mut notifications = match &private {
        Some(private) => private.receive_notify().await?.boxed().fuse(),
        None => futures::stream::pending().boxed().fuse(),
    };

    loop {
        futures::select! {
            signal = notifications.next() => {
                let Some(signal) = signal else { return Ok(()) };
                let Ok(args) = signal.args() else { continue };
                let notification = Notification::new(
                    args.app_name,
                    args.id,
                    args.app_icon,
                    args.summary,
                    args.body,
                    args.actions,
                    args.hints,
                    args.expire_timeout,
                );
                events
                    .unbounded_send(Event::Notification(Box::new(notification)))
                    .ok();
            }
            signal = closed.next() => {
                let Some(signal) = signal else { return Ok(()) };
                if let Ok(args) = signal.args() {
                    events.unbounded_send(Event::Closed(args.id)).ok();
                }
            }
            command = commands.next() => {
                let result = match command {
                    Some(Command::Dismiss(id)) => public.close_notification(id).await,
                    Some(Command::Invoke(id, action)) => match &private {
                        Some(private) => private.invoke_action(id, action).await,
                        None => Ok(()),
                    },
                    None => return Ok(()),
                };
                if let Err(error) = result {
                    tracing::error!(%error, "the notification daemon refused a request");
                }
            }
        }
    }
}
