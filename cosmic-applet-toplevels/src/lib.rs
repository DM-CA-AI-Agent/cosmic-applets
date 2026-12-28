// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The windows the compositor knows about, for the applets which list them.
//!
//! A thread of its own speaks the COSMIC Wayland protocols and reports on a
//! channel, so none of this depends on a UI toolkit's event loop.

mod capture;

use std::collections::HashSet;
use std::os::unix::net::UnixStream;

use anyhow::Context as _;
use cctk::{
    screencopy::ScreencopyState,
    sctk::{
        self,
        output::{OutputHandler, OutputState},
        reexports::{calloop, calloop_wayland_source::WaylandSource},
        registry::{ProvidesRegistryState, RegistryState},
        seat::{Capability, SeatHandler, SeatState},
        shm::{Shm, ShmHandler},
    },
    toplevel_info::{ToplevelInfoHandler, ToplevelInfoState},
    toplevel_management::{ToplevelManagerHandler, ToplevelManagerState},
    wayland_client::{
        Connection, QueueHandle, WEnum, globals::registry_queue_init, protocol::wl_seat::WlSeat,
    },
    workspace::{WorkspaceHandler, WorkspaceState},
};
use cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1;
use freedesktop_desktop_entry as fde;
use futures::channel::mpsc;

pub use cctk::sctk::reexports::protocols::ext::{
    foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
    workspace::v1::client::ext_workspace_handle_v1::ExtWorkspaceHandleV1,
};
pub use cctk::toplevel_info::ToplevelInfo;
pub use cctk::wayland_client::protocol::wl_output::WlOutput;
pub use cosmic_protocols::toplevel_info::v1::client::zcosmic_toplevel_handle_v1::State;

/// What the compositor reports. The stream ends if the connection is lost.
pub enum Event {
    Output {
        output: WlOutput,
        name: Option<String>,
    },
    OutputRemoved(WlOutput),
    /// The active workspace of each group of outputs.
    ActiveWorkspaces(Vec<ExtWorkspaceHandleV1>),
    /// A window was opened or changed.
    Toplevel(Box<ToplevelInfo>),
    Closed(ExtForeignToplevelHandleV1),
    /// The answer to [`Request::Capture`].
    Thumbnail(
        ExtForeignToplevelHandleV1,
        std::sync::Arc<gpui::RenderImage>,
    ),
}

pub enum Request {
    Activate(ExtForeignToplevelHandleV1),
    Minimize(ExtForeignToplevelHandleV1),
    Close(ExtForeignToplevelHandleV1),
    /// Take a small picture of the window.
    Capture(ExtForeignToplevelHandleV1),
}

#[derive(Clone)]
pub struct Requests(calloop::channel::Sender<Request>);

impl Requests {
    pub fn send(&self, request: Request) {
        if self.0.send(request).is_err() {
            tracing::error!("the window list has stopped");
        }
    }
}

/// Starts following the compositor's windows. `socket` is the panel's
/// privileged one, if it gave one.
pub fn connect(
    socket: Option<UnixStream>,
) -> anyhow::Result<(Requests, mpsc::UnboundedReceiver<Event>)> {
    let conn = match socket {
        Some(socket) => Connection::from_socket(socket)?,
        // `WAYLAND_SOCKET` can only be taken once, and the window needs it.
        None if std::env::var_os("WAYLAND_SOCKET").is_some() => {
            anyhow::bail!("the panel gave no socket for window protocols")
        }
        None => Connection::connect_to_env()?,
    };
    let (events, receiver) = mpsc::unbounded();
    let (requests, channel) = calloop::channel::channel();
    std::thread::spawn(move || {
        if let Err(error) = run(conn, events, channel) {
            tracing::error!("the window list stopped: {error:#}");
        }
    });
    Ok((Requests(requests), receiver))
}

/// The desktop entry of the application with this window identifier.
pub fn desktop_entry(app_id: &str, locales: &[String]) -> fde::DesktopEntry {
    let entries: Vec<_> = fde::Iter::new(fde::default_paths())
        .filter_map(|path| fde::DesktopEntry::from_path(path, Some(locales)).ok())
        .collect();
    if let Some(entry) = fde::find_app_by_id(&entries, fde::unicase::Ascii::new(app_id)) {
        return entry.clone();
    }
    tracing::warn!(app_id, "could not find desktop entry for app");
    let mut entry = fde::DesktopEntry {
        appid: app_id.to_owned(),
        groups: Default::default(),
        path: Default::default(),
        ubuntu_gettext_domain: None,
    };
    entry.add_desktop_entry("Name".to_owned(), app_id.to_owned());
    entry
}

struct AppData {
    exit: bool,
    events: mpsc::UnboundedSender<Event>,
    conn: Connection,
    queue_handle: QueueHandle<Self>,
    output_state: OutputState,
    workspace_state: WorkspaceState,
    toplevel_info_state: ToplevelInfoState,
    toplevel_manager_state: ToplevelManagerState,
    screencopy_state: ScreencopyState,
    registry_state: RegistryState,
    seat_state: SeatState,
    shm_state: Shm,
    /// Windows with a capture under way.
    capturing: std::sync::Arc<std::sync::Mutex<HashSet<ExtForeignToplevelHandleV1>>>,
}

fn run(
    conn: Connection,
    events: mpsc::UnboundedSender<Event>,
    requests: calloop::channel::Channel<Request>,
) -> anyhow::Result<()> {
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let mut event_loop = calloop::EventLoop::<AppData>::try_new()?;
    let qh = event_queue.handle();
    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(requests, |event, (), state| match event {
            calloop::channel::Event::Msg(request) => state.handle(request),
            calloop::channel::Event::Closed => state.exit = true,
        })
        .map_err(|error| error.error)?;

    let registry_state = RegistryState::new(&globals);
    let mut state = AppData {
        exit: false,
        events,
        output_state: OutputState::new(&globals, &qh),
        workspace_state: WorkspaceState::new(&registry_state, &qh),
        toplevel_info_state: ToplevelInfoState::try_new(&registry_state, &qh)
            .context("the compositor does not list windows")?,
        toplevel_manager_state: ToplevelManagerState::try_new(&registry_state, &qh)
            .context("the compositor does not manage windows")?,
        screencopy_state: ScreencopyState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm_state: Shm::bind(&globals, &qh)?,
        registry_state,
        capturing: Default::default(),
        conn,
        queue_handle: qh,
    };
    while !state.exit {
        event_loop.dispatch(None, &mut state)?;
    }
    Ok(())
}

impl AppData {
    fn emit(&mut self, event: Event) {
        if self.events.unbounded_send(event).is_err() {
            self.exit = true;
        }
    }

    fn handle(&mut self, request: Request) {
        let (Request::Activate(handle)
        | Request::Minimize(handle)
        | Request::Close(handle)
        | Request::Capture(handle)) = &request;
        let Some(window) = self
            .toplevel_info_state
            .info(handle)
            .and_then(|info| info.cosmic_toplevel.clone())
        else {
            return;
        };
        let manager = &self.toplevel_manager_state.manager;
        match request {
            Request::Activate(_) => {
                if let Some(seat) = self.seat_state.seats().next() {
                    manager.activate(&window, &seat);
                }
            }
            Request::Minimize(_) => manager.set_minimized(&window),
            Request::Close(_) => manager.close(&window),
            Request::Capture(handle) => self.capture(handle),
        }
    }

    fn changed(&mut self, handle: &ExtForeignToplevelHandleV1) {
        if let Some(info) = self.toplevel_info_state.info(handle) {
            let info = Box::new(info.clone());
            self.emit(Event::Toplevel(info));
        }
    }

    fn output(&mut self, output: WlOutput) {
        if let Some(info) = self.output_state.info(&output) {
            self.emit(Event::Output {
                output,
                name: info.name,
            });
        }
    }
}

impl ToplevelInfoHandler for AppData {
    fn toplevel_info_state(&mut self) -> &mut ToplevelInfoState {
        &mut self.toplevel_info_state
    }

    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        handle: &ExtForeignToplevelHandleV1,
    ) {
        self.changed(handle);
    }

    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        handle: &ExtForeignToplevelHandleV1,
    ) {
        self.changed(handle);
    }

    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        handle: &ExtForeignToplevelHandleV1,
    ) {
        self.emit(Event::Closed(handle.clone()));
    }
}

impl ToplevelManagerHandler for AppData {
    fn toplevel_manager_state(&mut self) -> &mut ToplevelManagerState {
        &mut self.toplevel_manager_state
    }

    fn capabilities(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: Vec<WEnum<zcosmic_toplevel_manager_v1::ZcosmicToplelevelManagementCapabilitiesV1>>,
    ) {
    }
}

impl WorkspaceHandler for AppData {
    fn workspace_state(&mut self) -> &mut WorkspaceState {
        &mut self.workspace_state
    }

    fn done(&mut self) {
        use cctk::sctk::reexports::protocols::ext::workspace::v1::client::ext_workspace_handle_v1;
        let active = self
            .workspace_state
            .workspace_groups()
            .filter_map(|group| {
                group
                    .workspaces
                    .iter()
                    .filter_map(|handle| self.workspace_state.workspace_info(handle))
                    .find(|w| w.state.contains(ext_workspace_handle_v1::State::Active))
                    .map(|w| w.handle.clone())
            })
            .collect();
        self.emit(Event::ActiveWorkspaces(active));
    }
}

impl OutputHandler for AppData {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.output(output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.output(output);
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.emit(Event::OutputRemoved(output));
    }
}

impl SeatHandler for AppData {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat, _: Capability) {}

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        _: Capability,
    ) {
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl ShmHandler for AppData {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm_state
    }
}

impl ProvidesRegistryState for AppData {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    sctk::registry_handlers!(OutputState);
}

sctk::delegate_output!(AppData);
sctk::delegate_seat!(AppData);
sctk::delegate_shm!(AppData);
sctk::delegate_registry!(AppData);
cctk::delegate_toplevel_info!(AppData);
cctk::delegate_toplevel_manager!(AppData);
cctk::delegate_workspace!(AppData);
