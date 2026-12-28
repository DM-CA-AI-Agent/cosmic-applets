// SPDX-License-Identifier: GPL-3.0-only

//! Talks to `com.system76.CosmicSettings.Audio` on the applet's tokio runtime.

use std::{io::ErrorKind, time::Duration};

use cosmic_gpui::applet::spawn_tokio;
use cosmic_settings_audio_client::{self as audio_client, CosmicAudioProxy};
use futures::{FutureExt, StreamExt, channel::mpsc};

use crate::model::NodeId;

const RETRY: Duration = Duration::from_secs(3);

pub enum Event {
    /// A new connection, which reports everything again.
    Connected,
    Audio(audio_client::Event),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    SetDefault(NodeId),
    ToggleSinkMute,
    ToggleSourceMute,
    SetSinkVolume(u32),
    SetSourceVolume(u32),
}

/// Dragging a slider asks for a volume far more often than the service can set
/// one, so of the volumes waiting only the latest of each kind is kept.
fn latest_volumes(commands: Vec<Command>) -> Vec<Command> {
    let mut kept: Vec<Command> = Vec::with_capacity(commands.len());
    for command in commands {
        if matches!(
            command,
            Command::SetSinkVolume(_) | Command::SetSourceVolume(_)
        ) {
            kept.retain(|other| std::mem::discriminant(other) != std::mem::discriminant(&command));
        }
        kept.push(command);
    }
    kept
}

pub fn connect() -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (commands, command_receiver) = mpsc::unbounded();
    let (events, event_receiver) = mpsc::unbounded();
    spawn_tokio(run(command_receiver, events));
    (commands, event_receiver)
}

async fn run(mut commands: mpsc::UnboundedReceiver<Command>, events: mpsc::UnboundedSender<Event>) {
    loop {
        let mut client = match audio_client::connect().await {
            Ok(client) => client,
            Err(error) => {
                if let zlink::Error::Io(ref error) = error
                    && error.kind() == ErrorKind::NotFound
                {
                    tracing::error!("cosmic-settings-daemon varlink service not found");
                } else {
                    tracing::error!(?error, "failed to connect to the audio service");
                }
                tokio::time::sleep(RETRY).await;
                continue;
            }
        };

        if let Ok(Ok(mut stream)) = client.recv_events().await {
            events.unbounded_send(Event::Connected).ok();
            loop {
                futures::select! {
                    message = stream.next().fuse() => match message {
                        Some(Ok(event)) => {
                            if events.unbounded_send(Event::Audio(event)).is_err() {
                                return;
                            }
                        }
                        Some(Err(error)) => tracing::error!(?error, "audio event error"),
                        None => break,
                    },
                    command = commands.next() => {
                        let Some(command) = command else {
                            return;
                        };
                        let mut waiting = vec![command];
                        while let Ok(command) = commands.try_recv() {
                            waiting.push(command);
                        }
                        for command in latest_volumes(waiting) {
                            apply(&mut client, command).await;
                        }
                    }
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn apply(client: &mut audio_client::Client, command: Command) {
    let connection = &mut client.conn;
    match command {
        Command::SetDefault(node) => drop(connection.set_default(node, true).await),
        Command::ToggleSinkMute => drop(connection.sink_mute_toggle().await),
        Command::ToggleSourceMute => drop(connection.source_mute_toggle().await),
        Command::SetSinkVolume(volume) => drop(connection.set_sink_volume(volume).await),
        Command::SetSourceVolume(volume) => drop(connection.set_source_volume(volume).await),
    }
}

#[cfg(test)]
mod tests {
    use super::Command::*;
    use super::*;

    #[test]
    fn keeps_only_the_latest_volume_of_each_kind() {
        let waiting = vec![
            SetSinkVolume(1),
            ToggleSinkMute,
            SetSourceVolume(5),
            SetSinkVolume(2),
        ];
        assert_eq!(
            latest_volumes(waiting),
            vec![ToggleSinkMute, SetSourceVolume(5), SetSinkVolume(2)]
        );
    }
}
