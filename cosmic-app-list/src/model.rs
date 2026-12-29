// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! What the tray shows: the pinned applications, then the others with windows.

use std::sync::Arc;

use cosmic_services::applications::Application;

/// A window, as much as arranging the tray needs to know of it.
pub trait DockWindow {
    type Key: PartialEq;
    fn key(&self) -> &Self::Key;
    fn app_id(&self) -> &str;
}

/// One icon.
pub struct Item<W> {
    /// Stays the same while the icon is shown.
    pub id: u32,
    pub app: Arc<Application>,
    /// The name the application is pinned under, which may differ from `app.id`.
    pub pinned_as: String,
    pub windows: Vec<W>,
}

pub struct Dock<W> {
    pub pinned: Vec<Item<W>>,
    pub running: Vec<Item<W>>,
    next_id: u32,
}

impl<W> Default for Dock<W> {
    fn default() -> Self {
        Self {
            pinned: Vec::new(),
            running: Vec::new(),
            next_id: 0,
        }
    }
}

impl<W: DockWindow> Dock<W> {
    fn item_for(&mut self, app: Application, pinned_as: String) -> Item<W> {
        self.next_id += 1;
        Item {
            id: self.next_id,
            app: Arc::new(app),
            pinned_as,
            windows: Vec::new(),
        }
    }

    pub fn items(&self) -> impl Iterator<Item = &Item<W>> {
        self.pinned.iter().chain(&self.running)
    }

    pub fn item(&self, id: u32) -> Option<&Item<W>> {
        self.items().find(|item| item.id == id)
    }

    pub fn is_pinned(&self, id: u32) -> bool {
        self.pinned.iter().any(|item| item.id == id)
    }

    /// The names to save as pinned.
    pub fn favorites(&self) -> Vec<String> {
        self.pinned
            .iter()
            .map(|item| item.pinned_as.clone())
            .collect()
    }

    /// Takes the pinned applications from the configuration.
    pub fn set_pinned(&mut self, names: &[String], mut find: impl FnMut(&str) -> Application) {
        let mut open: Vec<Item<W>> = self
            .pinned
            .drain(..)
            .chain(self.running.drain(..))
            .collect();
        for name in names {
            let app = find(name);
            let item = match open.iter().position(|item| item.app.id == app.id) {
                Some(index) => {
                    let mut item = open.remove(index);
                    item.pinned_as.clone_from(name);
                    item
                }
                None => self.item_for(app, name.clone()),
            };
            self.pinned.push(item);
        }
        open.retain(|item| !item.windows.is_empty());
        self.running = open;
    }

    /// A window was opened or has changed.
    pub fn show(&mut self, window: W, find: impl FnOnce(&W) -> Application) {
        let changed_app = match self.window_mut(window.key()) {
            Some(known) if known.app_id() == window.app_id() => {
                *known = window;
                return;
            }
            Some(_) => true,
            None => false,
        };
        if changed_app {
            self.close(window.key());
        }
        let app = find(&window);
        match self
            .pinned
            .iter_mut()
            .chain(&mut self.running)
            .find(|item| item.app.id == app.id)
        {
            Some(item) => item.windows.push(window),
            None => {
                let name = app.id.clone();
                let mut item = self.item_for(app, name);
                item.windows.push(window);
                self.running.push(item);
            }
        }
    }

    fn window_mut(&mut self, key: &W::Key) -> Option<&mut W> {
        self.pinned
            .iter_mut()
            .chain(&mut self.running)
            .flat_map(|item| &mut item.windows)
            .find(|window| window.key() == key)
    }

    pub fn close(&mut self, key: &W::Key) {
        for item in self.pinned.iter_mut().chain(&mut self.running) {
            item.windows.retain(|window| window.key() != key);
        }
        self.running.retain(|item| !item.windows.is_empty());
    }

    pub fn unpin(&mut self, id: u32) {
        if let Some(index) = self.pinned.iter().position(|item| item.id == id) {
            let item = self.pinned.remove(index);
            if !item.windows.is_empty() {
                self.running.push(item);
            }
        }
    }

    /// Puts the item at `index` of the pinned ones, pinning it if need be.
    pub fn move_pinned(&mut self, id: u32, index: usize) {
        let item = if let Some(from) = self.pinned.iter().position(|item| item.id == id) {
            self.pinned.remove(from)
        } else if let Some(from) = self.running.iter().position(|item| item.id == id) {
            self.running.remove(from)
        } else {
            return;
        };
        self.pinned.insert(index.min(self.pinned.len()), item);
    }

    /// Pins an application, such as one dropped on the tray, at `index`.
    pub fn pin_app(&mut self, app: Application, index: usize) {
        let known = self
            .items()
            .find(|item| item.app.id == app.id)
            .map(|item| item.id);
        let id = match known {
            Some(id) => id,
            None => {
                let name = app.id.clone();
                let item = self.item_for(app, name);
                let id = item.id;
                self.pinned.push(item);
                id
            }
        };
        self.move_pinned(id, index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Window(u32, &'static str);

    impl DockWindow for Window {
        type Key = u32;
        fn key(&self) -> &u32 {
            &self.0
        }
        fn app_id(&self) -> &str {
            self.1
        }
    }

    fn app(id: &str) -> Application {
        Application {
            id: id.to_owned(),
            ..Default::default()
        }
    }

    fn show(dock: &mut Dock<Window>, key: u32, id: &'static str) {
        dock.show(Window(key, id), |window| app(window.app_id()));
    }

    fn names(items: &[Item<Window>]) -> Vec<(&str, usize)> {
        items
            .iter()
            .map(|item| (item.app.id.as_str(), item.windows.len()))
            .collect()
    }

    fn dock(pinned: &[&str]) -> Dock<Window> {
        let mut dock = Dock::default();
        let pinned: Vec<String> = pinned.iter().map(|name| name.to_string()).collect();
        dock.set_pinned(&pinned, app);
        dock
    }

    #[test]
    fn windows_join_their_application() {
        let mut dock = dock(&["files"]);
        show(&mut dock, 1, "files");
        show(&mut dock, 2, "term");
        show(&mut dock, 3, "term");
        assert_eq!(names(&dock.pinned), [("files", 1)]);
        assert_eq!(names(&dock.running), [("term", 2)]);
        dock.close(&2);
        dock.close(&3);
        dock.close(&1);
        assert_eq!(names(&dock.pinned), [("files", 0)]);
        assert!(dock.running.is_empty());
    }

    #[test]
    fn a_window_that_changes_application_moves() {
        let mut dock = dock(&[]);
        show(&mut dock, 1, "launcher");
        show(&mut dock, 1, "game");
        assert_eq!(names(&dock.running), [("game", 1)]);
    }

    #[test]
    fn pinning_and_unpinning_keeps_windows() {
        let mut dock = dock(&["a", "b"]);
        show(&mut dock, 1, "c");
        let c = dock.running[0].id;
        dock.move_pinned(c, 1);
        assert_eq!(dock.favorites(), ["a", "c", "b"]);
        dock.unpin(c);
        assert_eq!(dock.favorites(), ["a", "b"]);
        assert_eq!(names(&dock.running), [("c", 1)]);
        let a = dock.pinned[0].id;
        dock.move_pinned(a, 9);
        assert_eq!(dock.favorites(), ["b", "a"]);
    }

    #[test]
    fn a_dropped_application_is_pinned_once() {
        let mut dock = dock(&["a", "b"]);
        dock.pin_app(app("c"), 0);
        dock.pin_app(app("b"), 0);
        assert_eq!(dock.favorites(), ["b", "c", "a"]);
    }

    #[test]
    fn new_configuration_keeps_windows_and_ids() {
        let mut dock = dock(&["a"]);
        show(&mut dock, 1, "a");
        show(&mut dock, 2, "b");
        let (a, b) = (dock.pinned[0].id, dock.running[0].id);
        dock.set_pinned(&["b".to_owned()], app);
        assert_eq!(dock.pinned[0].id, b);
        assert_eq!(dock.running[0].id, a);
        assert_eq!(names(&dock.pinned), [("b", 1)]);
        assert_eq!(names(&dock.running), [("a", 1)]);
    }
}
