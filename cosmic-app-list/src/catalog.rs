// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Which installed application a window or a pinned name belongs to.

use cosmic_services::applications::Application;
use freedesktop_desktop_entry::{DesktopEntry, Iter, default_paths, find_app_by_id, unicase};

pub struct Catalog {
    locales: Vec<String>,
    entries: Vec<DesktopEntry>,
}

impl Catalog {
    pub fn new(locales: Vec<String>) -> Self {
        let mut catalog = Self {
            locales,
            entries: Vec::new(),
        };
        catalog.reload();
        catalog
    }

    fn reload(&mut self) {
        self.entries = Iter::new(default_paths())
            .filter_map(|path| DesktopEntry::from_path(path, Some(&self.locales)).ok())
            .collect();
    }

    fn find(&self, id: &str) -> Option<Application> {
        find_app_by_id(&self.entries, unicase::Ascii::new(id))
            .map(|entry| Application::from_entry(entry, &self.locales))
    }

    /// A stand-in for an application without a desktop entry.
    fn unknown(id: &str) -> Application {
        Application {
            id: id.to_owned(),
            name: id.to_owned(),
            icon: id.to_owned(),
            ..Default::default()
        }
    }

    pub fn pinned(&self, name: &str) -> Application {
        self.find(name).unwrap_or_else(|| Self::unknown(name))
    }

    /// The application of a window which calls itself `app_id`.
    pub fn window(&mut self, app_id: &str, title: &str) -> Application {
        if let Some(app) = self.find(app_id) {
            return app;
        }
        // It may have been installed since the entries were read.
        self.reload();
        if let Some(app) = self.find(app_id) {
            return app;
        }
        tracing::warn!(app_id, "could not find desktop entry for app");
        // Proton and Wine windows often do not say which game they are, but
        // their titles match the name in a desktop entry.
        let proton = app_id == "steam_app_default";
        if proton || app_id.ends_with(".exe") {
            let by_title = self
                .entries
                .iter()
                .map(|entry| Application::from_entry(entry, &self.locales))
                .find(|app| {
                    app.name == title && (!proton || app.categories.iter().any(|c| c == "Game"))
                });
            if let Some(app) = by_title {
                return app;
            }
        }
        Self::unknown(app_id)
    }
}
