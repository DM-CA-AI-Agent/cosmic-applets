// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The screen and keyboard backlights.

use std::time::Duration;

use cosmic_gpui::applet::spawn_tokio;
use cosmic_services::brightness::{self, Brightness};
use futures::{StreamExt, channel::mpsc, stream};
use tokio::sync::watch;

/// The least time between two writes while a slider is dragged.
const WRITE_EVERY: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug)]
pub enum Reading {
    Screen(Brightness),
    Keyboard(Brightness),
}

/// Takes new levels. Only the latest of each is written.
pub struct Levels {
    pub screen: watch::Sender<i32>,
    pub keyboard: watch::Sender<i32>,
    /// Asks for the keyboard's level again.
    pub read_keyboard: watch::Sender<()>,
}

pub fn connect() -> (Levels, mpsc::UnboundedReceiver<Reading>) {
    let (screen, screen_levels) = watch::channel(0);
    let (keyboard, keyboard_levels) = watch::channel(0);
    let (read_keyboard, reads) = watch::channel(());
    let (readings, receiver) = mpsc::unbounded();
    spawn_tokio(follow(screen_levels, keyboard_levels, reads, readings));
    let levels = Levels {
        screen,
        keyboard,
        read_keyboard,
    };
    (levels, receiver)
}

async fn follow(
    screen: watch::Receiver<i32>,
    keyboard: watch::Receiver<i32>,
    mut reads: watch::Receiver<()>,
    readings: mpsc::UnboundedSender<Reading>,
) {
    let session = zbus::Connection::session()
        .await
        .inspect_err(|error| tracing::error!(%error, "no session bus"))
        .ok();
    let system = zbus::Connection::system()
        .await
        .inspect_err(|error| tracing::error!(%error, "no system bus"))
        .ok();

    if let Some(session) = session.clone() {
        let mut screen = screen;
        tokio::spawn(async move {
            while screen.changed().await.is_ok() {
                let level = *screen.borrow_and_update();
                if let Err(error) = brightness::set_display_brightness(&session, level).await {
                    tracing::error!(%error, "could not set the screen brightness");
                }
                tokio::time::sleep(WRITE_EVERY).await;
            }
        });
    }
    if let Some(system) = system.clone() {
        let mut keyboard = keyboard;
        let connection = system.clone();
        tokio::spawn(async move {
            while keyboard.changed().await.is_ok() {
                let level = *keyboard.borrow_and_update();
                if let Err(error) = brightness::set_keyboard_brightness(&connection, level).await {
                    tracing::error!(%error, "could not set the keyboard brightness");
                }
                tokio::time::sleep(WRITE_EVERY).await;
            }
        });
        let readings = readings.clone();
        tokio::spawn(async move {
            while reads.changed().await.is_ok() {
                if let Ok(level) = brightness::keyboard_level(&system).await {
                    let level = Reading::Keyboard(Brightness::Level(level));
                    readings.unbounded_send(level).ok();
                }
            }
        });
    }

    let screen = match session {
        Some(session) => brightness::display_brightness(session).boxed(),
        None => stream::empty().boxed(),
    };
    let mut changes = stream::select(
        screen.map(Reading::Screen),
        brightness::keyboard_brightness()
            .map(Reading::Keyboard)
            .boxed(),
    );
    while let Some(reading) = changes.next().await {
        if readings.unbounded_send(reading).is_err() {
            break;
        }
    }
}
