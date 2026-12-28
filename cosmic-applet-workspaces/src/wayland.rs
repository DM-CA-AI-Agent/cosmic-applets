// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use calloop::channel::*;
use cctk::{
    sctk::{
        self,
        output::{OutputHandler, OutputState},
        reexports::{
            calloop,
            calloop_wayland_source::WaylandSource,
            client::{self as wayland_client},
            protocols::ext::workspace::v1::client::ext_workspace_handle_v1::ExtWorkspaceHandleV1,
        },
        registry::{ProvidesRegistryState, RegistryState},
    },
    workspace::{Workspace, WorkspaceHandler, WorkspaceState},
};
use futures::channel::mpsc;
use std::os::unix::net::UnixStream;
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::wl_output::{self, WlOutput},
};

#[derive(Debug, Clone)]
pub enum WorkspaceEvent {
    Activate(ExtWorkspaceHandleV1),
}

/// Reports the workspaces of the panel's output on `tx`, and takes requests on
/// the returned channel. `socket` is the panel's privileged one, if it gave one.
pub fn spawn_workspaces(
    socket: Option<UnixStream>,
    tx: mpsc::UnboundedSender<Vec<Workspace>>,
) -> anyhow::Result<SyncSender<WorkspaceEvent>> {
    let (workspaces_tx, workspaces_rx) = calloop::channel::sync_channel(100);

    let conn = match socket {
        Some(socket) => Connection::from_socket(socket)?,
        // `WAYLAND_SOCKET` can only be taken once, and the window needs it.
        None if std::env::var_os("WAYLAND_SOCKET").is_some() => {
            anyhow::bail!("the panel gave no socket for workspace protocols")
        }
        None => Connection::connect_to_env()?,
    };

    std::thread::spawn(move || {
        let configured_output = std::env::var("COSMIC_PANEL_OUTPUT")
            .ok()
            .unwrap_or_default();
        let mut event_loop = calloop::EventLoop::<State>::try_new().unwrap();
        let loop_handle = event_loop.handle();
        let (globals, event_queue) = registry_queue_init(&conn).unwrap();
        let qhandle = event_queue.handle();

        WaylandSource::new(conn, event_queue)
            .insert(loop_handle)
            .unwrap();

        let registry_state = RegistryState::new(&globals);
        let mut state = State {
            // Must be before `WorkspaceState`
            output_state: OutputState::new(&globals, &qhandle),
            configured_output,
            workspace_state: WorkspaceState::new(&registry_state, &qhandle),
            registry_state,
            expected_output: None,
            tx,
            running: true,
            have_workspaces: false,
        };
        let loop_handle = event_loop.handle();
        loop_handle
            .insert_source(workspaces_rx, |e, (), state| match e {
                Event::Msg(WorkspaceEvent::Activate(handle)) => {
                    handle.activate();
                    if let Ok(workspace_manager) = state.workspace_state.workspace_manager().get() {
                        workspace_manager.commit();
                    }
                }
                Event::Closed => {
                    if let Ok(workspace_manager) = state.workspace_state.workspace_manager().get() {
                        for g in state.workspace_state.workspace_groups() {
                            g.handle.destroy();
                        }
                        workspace_manager.stop();
                    }
                }
            })
            .unwrap();
        while state.running {
            if let Err(error) = event_loop.dispatch(None, &mut state) {
                tracing::error!(%error, "lost the workspace connection");
                break;
            }
        }
    });

    Ok(workspaces_tx)
}

#[derive(Debug)]
pub struct State {
    running: bool,
    tx: mpsc::UnboundedSender<Vec<Workspace>>,
    configured_output: String,
    expected_output: Option<WlOutput>,
    output_state: OutputState,
    registry_state: RegistryState,
    workspace_state: WorkspaceState,
    have_workspaces: bool,
}

impl State {
    pub fn workspace_list(&self) -> Vec<Workspace> {
        self.workspace_state
            .workspace_groups()
            .filter(|g| {
                g.outputs
                    .iter()
                    .any(|o| Some(o) == self.expected_output.as_ref())
            })
            .flat_map(|g| {
                g.workspaces
                    .iter()
                    .filter_map(|handle| self.workspace_state.workspace_info(handle))
            })
            .cloned()
            .collect()
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    sctk::registry_handlers![OutputState,];
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let info = self.output_state.info(&output).unwrap();
        if info.name.as_deref() == Some(&self.configured_output) {
            self.expected_output = Some(output);
            if self.have_workspaces {
                let _ = self.tx.unbounded_send(self.workspace_list());
            }
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl WorkspaceHandler for State {
    fn workspace_state(&mut self) -> &mut WorkspaceState {
        &mut self.workspace_state
    }

    fn done(&mut self) {
        self.have_workspaces = true;
        let _ = self.tx.unbounded_send(self.workspace_list());
    }
}

cctk::delegate_workspace!(State);
sctk::delegate_output!(State);
sctk::delegate_registry!(State);
