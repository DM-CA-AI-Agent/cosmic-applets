// SPDX-License-Identifier: GPL-3.0-only

//! Turning what a tray item says about its icon into something to draw.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cosmic_gpui::lookup_icon;
use gpui::RenderImage;

use crate::item::Pixmap;

/// No tray icon is this large. Anything beyond it is not to be trusted.
const MAX_SIDE: u32 = 1024;
/// How far below an item's own icon directory to look.
const SEARCH_DEPTH: usize = 4;

#[derive(Clone, Default)]
pub enum Icon {
    /// A monochrome icon, drawn in the panel's text colour.
    Symbolic(PathBuf),
    Colored(PathBuf),
    Pixels(Arc<RenderImage>),
    #[default]
    Missing,
}

/// The largest usable pixmap, in the order GPUI draws.
fn largest(pixmaps: Vec<Pixmap>) -> Option<(u32, u32, Vec<u8>)> {
    pixmaps
        .into_iter()
        .filter_map(|pixmap| {
            let width = u32::try_from(pixmap.width).ok()?;
            let height = u32::try_from(pixmap.height).ok()?;
            let usable = (1..=MAX_SIDE).contains(&width)
                && (1..=MAX_SIDE).contains(&height)
                && pixmap.bytes.len() == width as usize * height as usize * 4;
            usable.then_some((width, height, pixmap.bytes))
        })
        .max_by_key(|(width, height, _)| (*width, *height))
        .map(|(width, height, mut bytes)| {
            // ARGB to BGRA.
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel.reverse();
            }
            (width, height, bytes)
        })
}

/// Looks for `name` in the directory an item ships its icons in.
fn find_in(directory: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    for extension in ["svg", "png"] {
        let path = directory.join(format!("{name}.{extension}"));
        if path.is_file() {
            return Some(path);
        }
    }
    let depth = depth.checked_sub(1)?;
    std::fs::read_dir(directory)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .find_map(|entry| find_in(&entry.path(), name, depth))
}

fn from_path(path: PathBuf, symbolic: bool) -> Icon {
    if symbolic && path.extension().is_some_and(|e| e == "svg") {
        Icon::Symbolic(path)
    } else {
        Icon::Colored(path)
    }
}

/// The icon by its name, or else from its pixmaps. A name may be a path.
pub fn resolve(name: &str, pixmaps: Vec<Pixmap>, theme_path: Option<&Path>) -> Icon {
    if name.is_empty() {
        let image = largest(pixmaps)
            .and_then(|(width, height, bytes)| image::RgbaImage::from_raw(width, height, bytes));
        if let Some(image) = image {
            return Icon::Pixels(Arc::new(RenderImage::new(vec![image::Frame::new(image)])));
        }
    } else if Path::new(name).is_absolute() {
        if Path::new(name).is_file() {
            return from_path(name.into(), true);
        }
    } else {
        let symbolic = name.ends_with("-symbolic");
        // A name with a separator in it could climb out of the directory.
        let own = theme_path
            .filter(|_| !name.contains('/'))
            .and_then(|directory| find_in(directory, name, SEARCH_DEPTH));
        if let Some(path) = own.or_else(|| lookup_icon(name)) {
            return from_path(path, symbolic);
        }
    }
    ["application-default", "application-x-executable"]
        .into_iter()
        .find_map(lookup_icon)
        .map_or(Icon::Missing, Icon::Colored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixmap(width: i32, height: i32, length: usize) -> Pixmap {
        Pixmap {
            width,
            height,
            bytes: [1, 2, 3, 4].repeat(length / 4),
        }
    }

    #[test]
    fn takes_the_largest_well_formed_pixmap_as_bgra() {
        let pixmaps = vec![
            pixmap(1, 1, 4),
            pixmap(2, 2, 16),
            // Claims more than it carries, and a negative size.
            pixmap(64, 64, 16),
            pixmap(-1, 4, 16),
        ];
        let (width, height, bytes) = largest(pixmaps).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(&bytes[..4], &[4, 3, 2, 1]);
    }

    #[test]
    fn finds_icons_below_the_items_directory() {
        let root = std::env::temp_dir().join(format!("tray-icons-{}", std::process::id()));
        let deep = root.join("hicolor/22x22");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("tray.png"), b"").unwrap();
        assert_eq!(find_in(&root, "tray", 4), Some(deep.join("tray.png")));
        assert_eq!(find_in(&root, "tray", 1), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
