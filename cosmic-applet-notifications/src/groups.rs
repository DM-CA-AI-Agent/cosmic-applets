// SPDX-License-Identifier: GPL-3.0-only

//! Notifications grouped by the application which sent them.

use cosmic_notifications_util::Notification;

pub struct Group<T> {
    pub app_name: String,
    /// Oldest first, and never empty.
    pub entries: Vec<T>,
    pub expanded: bool,
}

/// What grouping needs to know about a notification.
pub trait Entry {
    fn id(&self) -> u32;
    fn app_name(&self) -> &str;
}

impl Entry for Notification {
    fn id(&self) -> u32 {
        self.id
    }

    fn app_name(&self) -> &str {
        &self.app_name
    }
}

/// The groups, the one which appeared first at the front.
pub struct Groups<T>(Vec<Group<T>>);

impl<T> Default for Groups<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Entry> Groups<T> {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Group<T>> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn find(&self, id: u32) -> Option<&T> {
        self.0
            .iter()
            .flat_map(|group| &group.entries)
            .find(|entry| entry.id() == id)
    }

    /// Adds `entry`, replacing and returning one with the same identifier.
    pub fn insert(&mut self, entry: T) -> Option<T> {
        let Some(group) = self
            .0
            .iter_mut()
            .find(|group| group.app_name == entry.app_name())
        else {
            self.0.push(Group {
                app_name: entry.app_name().to_owned(),
                entries: vec![entry],
                expanded: false,
            });
            return None;
        };
        match group.entries.iter_mut().find(|old| old.id() == entry.id()) {
            Some(old) => Some(std::mem::replace(old, entry)),
            None => {
                group.entries.push(entry);
                None
            }
        }
    }

    /// Removes the notification with this identifier, if there is one.
    pub fn remove(&mut self, id: u32) -> Vec<T> {
        let mut removed = Vec::new();
        for group in &mut self.0 {
            if let Some(index) = group.entries.iter().position(|e| e.id() == id) {
                removed.push(group.entries.remove(index));
            }
        }
        self.0.retain(|group| !group.entries.is_empty());
        removed
    }

    pub fn remove_group(&mut self, app_name: &str) -> Vec<T> {
        match self.0.iter().position(|g| g.app_name == app_name) {
            Some(index) => self.0.remove(index).entries,
            None => Vec::new(),
        }
    }

    pub fn clear(&mut self) -> Vec<T> {
        self.0.drain(..).flat_map(|group| group.entries).collect()
    }

    pub fn set_expanded(&mut self, app_name: &str, expanded: bool) {
        if let Some(group) = self.0.iter_mut().find(|g| g.app_name == app_name) {
            group.expanded = expanded;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Entry for (u32, &'static str) {
        fn id(&self) -> u32 {
            self.0
        }

        fn app_name(&self) -> &str {
            self.1
        }
    }

    #[test]
    fn groups_by_application_and_replaces_by_identifier() {
        let mut groups = Groups::default();
        assert!(groups.insert((1, "mail")).is_none());
        assert!(groups.insert((2, "chat")).is_none());
        assert!(groups.insert((3, "mail")).is_none());
        assert_eq!(groups.insert((1, "mail")), Some((1, "mail")));
        let sizes: Vec<_> = groups.iter().map(|g| g.entries.len()).collect();
        assert_eq!(sizes, [2, 1]);
    }

    #[test]
    fn a_group_goes_with_its_last_notification() {
        let mut groups = Groups::default();
        groups.insert((1, "mail"));
        groups.insert((2, "chat"));
        assert_eq!(groups.remove(1), [(1, "mail")]);
        assert_eq!(groups.iter().count(), 1);
        assert_eq!(groups.remove_group("chat"), [(2, "chat")]);
        assert!(groups.is_empty());
    }
}
