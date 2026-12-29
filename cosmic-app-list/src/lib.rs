// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The app tray: pinned applications and those with open windows.

mod catalog;
mod localize;
mod menu;
mod model;
mod previews;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cosmic_app_list_config::{APP_ID, AppListConfig, ToplevelFilter};
use cosmic_applet_toplevels::{
    Event, ExtForeignToplevelHandleV1, ExtWorkspaceHandleV1, Request, Requests, State,
    ToplevelInfo, WlOutput, connect,
};
use cosmic_config::{Config, CosmicConfigEntry};
use cosmic_gpui::applet::{
    Applet, PanelSize, Popup, Tooltip, activation_token, autosize, follow_config,
    privileged_socket, spawn_tokio,
};
use cosmic_gpui::{CosmicTheme, lookup_icon, radius, rgba};
use cosmic_launch::gpu;
use cosmic_services::applications::Application;
use freedesktop_desktop_entry::get_languages_from_env;
use futures::{StreamExt, channel::oneshot};
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Empty, ExternalPaths, ImageSource, MouseButton,
    MouseDownEvent, Pixels, RenderImage, SharedString, Window, canvas, div, img, prelude::*, px,
};

use crate::catalog::Catalog;
use crate::model::{Dock, DockWindow, Item};

pub fn run() {
    localize::localize();
    let socket = privileged_socket();
    Applet::from_env().run(APP_ID, move |applet, _, cx| {
        cx.new(|cx| AppList::new(applet, socket, cx))
    });
}

impl DockWindow for ToplevelInfo {
    type Key = ExtForeignToplevelHandleV1;

    fn key(&self) -> &Self::Key {
        &self.foreign_toplevel
    }

    fn app_id(&self) -> &str {
        &self.app_id
    }
}

/// An icon being dragged within the tray.
#[derive(Clone)]
struct DragItem {
    id: u32,
    icon: Option<PathBuf>,
    size: Pixels,
}

impl Render for DragItem {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self.icon.clone() {
            Some(icon) => img(icon).size(self.size).into_any_element(),
            None => Empty.into_any_element(),
        }
    }
}

/// The sizes of an icon's cell, for the panel's size and side.
#[derive(Clone, Copy)]
struct Cell {
    icon: f32,
    width: f32,
    height: f32,
    /// The room between the icon and the panel's edge.
    edge: f32,
    dot: f32,
    bar: f32,
}

impl Cell {
    fn of(applet: &Applet) -> Self {
        let icon = applet.size.get_applet_icon_size(false) as f32;
        let along = f32::from(applet.size.get_applet_shrinkable_padding(false));
        let across = f32::from(applet.size.get_applet_padding(false));
        let (x, y) = if applet.is_horizontal() {
            (along, across)
        } else {
            (across, along)
        };
        let size = applet.size.get_applet_icon_size_with_padding(false);
        let (dot, bar) = if size <= PanelSize::S.get_applet_icon_size_with_padding(false) {
            (1.0, 8.0)
        } else if size <= PanelSize::M.get_applet_icon_size_with_padding(false) {
            (2.0, 8.0)
        } else {
            (2.0, 12.0)
        };
        Self {
            icon,
            width: icon + x * 2.0,
            height: icon + y * 2.0,
            edge: across,
            dot,
            bar,
        }
    }
}

/// Where each icon was last drawn, to put popups next to it.
type Positions = Rc<RefCell<HashMap<u32, Bounds<Pixels>>>>;

pub struct AppList {
    applet: Applet,
    config: AppListConfig,
    catalog: Catalog,
    dock: Dock<ToplevelInfo>,
    requests: Option<Requests>,
    outputs: Vec<(WlOutput, Option<String>)>,
    active_workspaces: Vec<ExtWorkspaceHandleV1>,
    thumbnails: HashMap<ExtForeignToplevelHandleV1, Arc<RenderImage>>,
    gpus: Arc<Vec<gpu::Descriptor>>,
    positions: Positions,
    popup: Popup,
    /// The item the popup was last opened for.
    popup_item: Option<u32>,
    tooltips: HashMap<u32, Tooltip>,
}

impl AppList {
    fn new(
        applet: Applet,
        socket: Option<std::os::unix::net::UnixStream>,
        cx: &mut Context<Self>,
    ) -> Self {
        let requests = match connect(socket) {
            Ok((requests, mut events)) => {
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
                Some(requests)
            }
            Err(error) => {
                tracing::error!(%error, "cannot list windows");
                None
            }
        };
        let config = follow_config(APP_ID, cx, |this: &mut Self, config, cx| {
            this.apply_config(config, cx)
        });
        let (sender, gpus) = oneshot::channel();
        spawn_tokio(async move {
            let found = async {
                let system = zbus::Connection::system().await.ok()?;
                let gpus = gpu::enumerate(&system).await?;
                Some(gpus.collect::<Vec<_>>())
            };
            sender.send(found.await.unwrap_or_default()).ok();
        });
        cx.spawn(async move |this, cx| {
            if let Ok(gpus) = gpus.await {
                this.update(cx, |this: &mut Self, _| this.gpus = Arc::new(gpus))
                    .ok();
            }
        })
        .detach();

        let catalog = Catalog::new(get_languages_from_env());
        let mut dock = Dock::default();
        dock.set_pinned(&config.favorites, |name| catalog.pinned(name));
        Self {
            applet,
            config,
            catalog,
            dock,
            requests,
            outputs: Vec::new(),
            active_workspaces: Vec::new(),
            thumbnails: HashMap::new(),
            gpus: Arc::default(),
            positions: Positions::default(),
            popup: Popup::default(),
            popup_item: None,
            tooltips: HashMap::new(),
        }
    }

    fn apply_config(&mut self, config: AppListConfig, cx: &mut Context<Self>) {
        let catalog = &self.catalog;
        self.dock
            .set_pinned(&config.favorites, |name| catalog.pinned(name));
        self.config = config;
        cx.notify();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Toplevel(info) => {
                let catalog = &mut self.catalog;
                self.dock
                    .show(*info, |info| catalog.window(&info.app_id, &info.title));
            }
            Event::Closed(handle) => {
                self.dock.close(&handle);
                if let Some(image) = self.thumbnails.remove(&handle) {
                    cx.drop_image(image, None);
                }
            }
            Event::Thumbnail(handle, image) => {
                if let Some(old) = self.thumbnails.insert(handle, image) {
                    cx.drop_image(old, None);
                }
            }
            Event::Output { output, name } => {
                self.outputs.retain(|(known, _)| *known != output);
                self.outputs.push((output, name));
            }
            Event::OutputRemoved(output) => self.outputs.retain(|(known, _)| *known != output),
            Event::ActiveWorkspaces(workspaces) => self.active_workspaces = workspaces,
        }
        cx.notify();
    }

    fn request(&self, request: Request) {
        if let Some(requests) = &self.requests {
            requests.send(request);
        }
    }

    /// The output the panel is on, if the compositor has told of it.
    fn own_output(&self) -> Option<&WlOutput> {
        self.outputs
            .iter()
            .find(|(_, name)| name.as_deref() == Some(&self.applet.output_name))
            .map(|(output, _)| output)
    }

    fn on_active_workspace(&self, window: &ToplevelInfo) -> bool {
        self.active_workspaces
            .iter()
            .any(|workspace| window.workspace.contains(workspace))
    }

    fn on_own_output(&self, window: &ToplevelInfo) -> Option<bool> {
        let own = self.own_output()?;
        Some(window.output.contains(own))
    }

    /// Whether the tray counts this window, as configured.
    fn counts(&self, window: &ToplevelInfo) -> bool {
        let on_workspace = self.active_workspaces.is_empty()
            || window.workspace.is_empty()
            || self.on_active_workspace(window);
        match self.config.filter_top_levels {
            None => true,
            Some(ToplevelFilter::ActiveWorkspace) => on_workspace,
            Some(ToplevelFilter::ConfiguredOutput) => {
                on_workspace && self.on_own_output(window).unwrap_or(true)
            }
        }
    }

    fn windows_of<'a>(&self, item: &'a Item<ToplevelInfo>) -> Vec<&'a ToplevelInfo> {
        item.windows.iter().filter(|w| self.counts(w)).collect()
    }

    fn is_focused(&self, window: &ToplevelInfo) -> bool {
        window.state.contains(&State::Activated)
            && self.on_active_workspace(window)
            && self.on_own_output(window) == Some(true)
    }

    /// Brings the window forward, or minimizes it if it has the focus.
    fn toggle_window(&self, window: &ToplevelInfo) {
        let handle = window.foreign_toplevel.clone();
        self.request(if self.is_focused(window) {
            Request::Minimize(handle)
        } else {
            Request::Activate(handle)
        });
    }

    /// Starts the application, or one of its actions. `window` is the one which
    /// was clicked; a popup closes once the application has been asked for.
    fn launch(
        &mut self,
        app: Arc<Application>,
        action: Option<String>,
        gpu_override: Option<gpu::Preference>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preference = gpu_override.unwrap_or(if app.prefers_dgpu {
            gpu::Preference::NonDefault
        } else {
            gpu::Preference::Default
        });
        let gpu_id = preference.select(&self.gpus).map(gpu::Preference::Id);
        let gpus = self.gpus.clone();
        // Asked for while the click is still being handled, so that the
        // application may take the focus.
        let token = activation_token(&app.id, window, cx);
        cx.spawn(async move |this, cx| {
            let env = token.await.into_iter().flat_map(|token| {
                [
                    ("XDG_ACTIVATION_TOKEN".to_string(), token.clone()),
                    ("DESKTOP_STARTUP_ID".to_string(), token),
                ]
            });
            let env: Vec<_> = env.collect();
            spawn_tokio(async move {
                let session = match zbus::Connection::session().await {
                    Ok(session) => session,
                    Err(error) => {
                        tracing::error!(%error, "cannot start apps without a session bus");
                        return;
                    }
                };
                if let Err(error) = cosmic_launch::spawn(
                    &session,
                    &*app,
                    action.as_deref(),
                    &gpus,
                    gpu_id,
                    env,
                    &[] as &[String],
                )
                .await
                {
                    tracing::error!(?error, "failed to start the app");
                }
            });
            this.update(cx, |this: &mut Self, cx| this.popup.close(cx))
                .ok();
        })
        .detach();
    }

    fn quit(&self, id: u32) {
        let Some(item) = self.dock.item(id) else {
            return;
        };
        for window in &item.windows {
            self.request(Request::Close(window.foreign_toplevel.clone()));
        }
    }

    /// Keeps what the tray now shows pinned.
    fn change_pinned(
        &mut self,
        change: impl FnOnce(&mut Dock<ToplevelInfo>),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.dock);
        let favorites = self.dock.favorites();
        match Config::new(APP_ID, AppListConfig::VERSION) {
            Ok(store) => self.config.update_pinned(favorites, &store),
            Err(error) => tracing::error!(%error, "cannot save the pinned apps"),
        }
        cx.notify();
    }

    fn pin_files(&mut self, paths: &ExternalPaths, index: usize, cx: &mut Context<Self>) {
        let locales = get_languages_from_env();
        let apps: Vec<_> = paths
            .paths()
            .iter()
            .filter(|path| path.extension().is_some_and(|e| e == "desktop"))
            .filter_map(|path| Application::load(path, &locales))
            .filter(|app| app.exec.is_some())
            .collect();
        if apps.is_empty() {
            return;
        }
        self.change_pinned(
            |dock| {
                for (offset, app) in apps.into_iter().enumerate() {
                    dock.pin_app(app, index.saturating_add(offset));
                }
            },
            cx,
        );
    }

    fn anchor_of(&self, id: u32) -> Option<Bounds<Pixels>> {
        self.positions.borrow().get(&id).copied()
    }

    fn hide_tooltips(&mut self, cx: &mut Context<Self>) {
        for tooltip in self.tooltips.values_mut() {
            tooltip.hide(cx);
        }
    }

    /// Whether a click on `id` should only close the popup it opened.
    fn close_popup_of(&mut self, id: u32, cx: &mut Context<Self>) -> bool {
        let open = self.popup.is_open(cx);
        if open {
            self.popup.close(cx);
        }
        open && self.popup_item == Some(id)
    }

    fn open_menu(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_tooltips(cx);
        if self.close_popup_of(id, cx) {
            return;
        }
        let Some(anchor) = self.anchor_of(id) else {
            return;
        };
        self.popup_item = Some(id);
        let applet = cx.entity();
        self.popup
            .open_at(&self.applet, anchor, window, cx, move |_, cx| {
                cx.new(|cx| menu::Menu::new(applet, id, cx))
            });
    }

    fn open_previews(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_tooltips(cx);
        if self.close_popup_of(id, cx) {
            return;
        }
        let (Some(anchor), Some(item)) = (self.anchor_of(id), self.dock.item(id)) else {
            return;
        };
        for info in self.windows_of(item) {
            self.request(Request::Capture(info.foreign_toplevel.clone()));
        }
        self.popup_item = Some(id);
        let applet = cx.entity();
        self.popup
            .open_at(&self.applet, anchor, window, cx, move |_, cx| {
                cx.new(|cx| previews::Previews::new(applet, id, cx))
            });
    }

    fn icon_of(app: &Application) -> Option<PathBuf> {
        lookup_icon(&app.icon).or_else(|| lookup_icon("application-default"))
    }

    /// One application's icon and the mark under it that shows its windows.
    fn cell(
        &self,
        item: &Item<ToplevelInfo>,
        pinned_index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = CosmicTheme::get(cx);
        let cell = Cell::of(&self.applet);
        let windows = self.windows_of(item);
        let count = windows.len();
        let focused = windows.iter().any(|w| self.is_focused(w));
        let colors = &theme.text_button;
        let (hover, selected) = (rgba(colors.hover), rgba(colors.pressed));
        let mark = if focused {
            rgba(theme.accent_color())
        } else {
            rgba(theme.on_bg_color())
        };
        let corners = radius(theme.radius_s());
        let dot_corners = radius(theme.radius_xs());
        let id = item.id;
        let app = item.app.clone();
        let icon = Self::icon_of(&app);
        let only = (count == 1).then(|| windows[0].clone());
        let name: SharedString = app.name.clone().into();

        let indicator = (count > 0).then(|| {
            let thickness = cell.dot * 2.0;
            let length = if count > 1 { cell.bar } else { thickness };
            let inset = px((cell.edge - thickness - 1.0).max(0.0));
            let mark = div().bg(mark).rounded(dot_corners);
            let strip = div().absolute().flex().justify_center().items_center();
            match self.applet.anchor {
                cosmic_gpui::applet::PanelAnchor::Top => strip
                    .top(inset)
                    .left_0()
                    .w_full()
                    .child(mark.w(px(length)).h(px(thickness))),
                cosmic_gpui::applet::PanelAnchor::Bottom => strip
                    .bottom(inset)
                    .left_0()
                    .w_full()
                    .child(mark.w(px(length)).h(px(thickness))),
                cosmic_gpui::applet::PanelAnchor::Left => strip
                    .left(inset)
                    .top_0()
                    .h_full()
                    .child(mark.w(px(thickness)).h(px(length))),
                cosmic_gpui::applet::PanelAnchor::Right => strip
                    .right(inset)
                    .top_0()
                    .h_full()
                    .child(mark.w(px(thickness)).h(px(length))),
            }
        });

        let positions = self.positions.clone();
        let measure = canvas(
            move |bounds, _, _| {
                positions.borrow_mut().insert(id, bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let drag = self.config.enable_drag_source.then(|| DragItem {
            id,
            icon: icon.clone(),
            size: px(cell.icon),
        });
        let launched = app.clone();
        let applet = cx.entity();

        div()
            .id(("item", id as usize))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(cell.width))
            .h(px(cell.height))
            .rounded(corners)
            .cursor_pointer()
            .when(focused, |s| s.bg(selected))
            .hover(move |s| s.bg(hover))
            .child(measure)
            .children(icon.map(|icon| img(ImageSource::from(icon)).size(px(cell.icon))))
            .children(indicator)
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                let applet = this.applet.clone();
                let quiet = *hovered && (this.popup.is_open(cx) || cx.has_active_drag());
                let Some(anchor) = this.anchor_of(id) else {
                    return;
                };
                if !quiet {
                    this.tooltips.entry(id).or_default().hover_at(
                        *hovered,
                        &applet,
                        name.clone(),
                        anchor,
                        window,
                        cx,
                    );
                }
            }))
            // Popups open as the button goes down: only then may they take a
            // grab, which closes them on a click elsewhere.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.open_menu(id, window, cx)
                }),
            )
            .when(count > 1, |s| {
                s.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.open_previews(id, window, cx)
                    }),
                )
            })
            .when(count <= 1, |s| {
                let app = app.clone();
                s.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.hide_tooltips(cx);
                    this.popup.close(cx);
                    match &only {
                        Some(open) => this.toggle_window(open),
                        None => this.launch(app.clone(), None, None, window, cx),
                    }
                }))
            })
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    this.launch(launched.clone(), None, None, window, cx);
                }
            }))
            .when_some(drag, |s, drag| {
                s.on_drag(drag, move |drag, _, _, cx| {
                    // Pressing on an application with several windows opened
                    // its previews, which a drag does not want.
                    applet.update(cx, |this, cx| {
                        this.popup.close(cx);
                        this.hide_tooltips(cx);
                    });
                    cx.new(|_| drag.clone())
                })
            })
            .when_some(pinned_index, |s, index| {
                s.on_drop(cx.listener(move |this, drag: &DragItem, _, cx| {
                    cx.stop_propagation();
                    this.change_pinned(|dock| dock.move_pinned(drag.id, index), cx);
                }))
                .on_drop(cx.listener(
                    move |this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        this.pin_files(paths, index, cx);
                    },
                ))
            })
            .into_any_element()
    }
}

impl Render for AppList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CosmicTheme::get(cx);
        let divider = rgba(theme.background(theme.frosted_applets).divider);
        let cell = Cell::of(&self.applet);
        let horizontal = self.applet.is_horizontal();
        let spacing = px(self.applet.spacing as f32);

        let ids: HashSet<u32> = self.dock.items().map(|item| item.id).collect();
        self.positions.borrow_mut().retain(|id, _| ids.contains(id));
        self.tooltips.retain(|id, tooltip| {
            let keep = ids.contains(id);
            if !keep {
                tooltip.hide(cx);
            }
            keep
        });

        let pinned: Vec<_> = self
            .dock
            .pinned
            .iter()
            .enumerate()
            .map(|(index, item)| self.cell(item, Some(index), cx))
            .collect();
        let running: Vec<_> = self
            .dock
            .running
            .iter()
            .filter(|item| item.windows.iter().any(|w| self.counts(w)))
            .map(|item| self.cell(item, None, cx))
            .collect();

        let row = |children: Vec<AnyElement>| {
            let list = div().flex().gap(spacing).children(children);
            if horizontal { list } else { list.flex_col() }
        };
        let empty = pinned.is_empty() && running.is_empty();
        let end = pinned.len();
        // Somewhere to drop the first application to pin.
        let target = pinned.is_empty() && cx.has_active_drag();
        let show_pinned = !pinned.is_empty() || target;
        let divide = show_pinned && !running.is_empty();

        let pinned = show_pinned.then(|| {
            row(pinned)
                .id("pinned")
                .when(target, |s| {
                    s.child(
                        div()
                            .w(px(cell.width))
                            .h(px(cell.height))
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(
                                lookup_icon("starred-symbolic")
                                    .map(|icon| cosmic_gpui::icon(icon, px(cell.icon), divider)),
                            ),
                    )
                })
                .on_drop(cx.listener(move |this, drag: &DragItem, _, cx| {
                    this.change_pinned(|dock| dock.move_pinned(drag.id, end), cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                    this.pin_files(paths, end, cx);
                }))
        });
        let line = divide.then(|| {
            let line = div().flex_none().bg(divider);
            if horizontal {
                line.w(px(1.0)).h(px(cell.icon))
            } else {
                line.h(px(1.0)).w(px(cell.icon))
            }
        });
        let fallback = empty.then(|| {
            div()
                .id("empty")
                .w(px(cell.width))
                .h(px(cell.height))
                .flex()
                .items_center()
                .justify_center()
                .children(lookup_icon(APP_ID).map(|icon| img(icon).size(px(cell.icon))))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.pin_files(paths, 0, cx);
                }))
        });

        let list = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(pinned)
            .children(line)
            .when(!running.is_empty(), |s| s.child(row(running)))
            .children(fallback);
        let list = if horizontal { list } else { list.flex_col() };
        div().size_full().child(autosize(list))
    }
}
