// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Thumbnails of windows, over the screencopy protocol and shared memory.
//!
//! Each capture has a thread of its own which waits for the compositor, so
//! that the thread reading the compositor's events is never held up.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use cctk::{
    screencopy::{
        CaptureFrame, CaptureOptions, CaptureSession, CaptureSource, Capturer, FailureReason,
        Formats, Frame, ScreencopyFrameData, ScreencopyFrameDataExt, ScreencopyHandler,
        ScreencopySessionData, ScreencopySessionDataExt, ScreencopyState,
    },
    wayland_client::{
        Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
        protocol::{wl_buffer, wl_shm, wl_shm_pool},
    },
};

use crate::{AppData, Event, ExtForeignToplevelHandleV1};

/// The longer side of a thumbnail, in pixels.
const THUMBNAIL_SIZE: u32 = 256;
/// No window is this large. A buffer size beyond it is not to be trusted.
const MAX_SIDE: u32 = 16384;

#[derive(Default)]
struct Progress {
    formats: Option<Formats>,
    result: Option<Result<(), WEnum<FailureReason>>>,
    stopped: bool,
}

#[derive(Default)]
struct Session {
    changed: Condvar,
    progress: Mutex<Progress>,
}

impl Session {
    fn of(session: &CaptureSession) -> Option<&Self> {
        Some(&session.data::<SessionData>()?.session)
    }

    fn update(&self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.progress.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }

    fn wait_until(&self, done: impl Fn(&Progress) -> bool) -> MutexGuard<'_, Progress> {
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed
            .wait_while(progress, |p| !p.stopped && !done(p))
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct SessionData {
    session: Arc<Session>,
    data: ScreencopySessionData,
}

impl ScreencopySessionDataExt for SessionData {
    fn screencopy_session_data(&self) -> &ScreencopySessionData {
        &self.data
    }
}

struct FrameData {
    data: ScreencopyFrameData,
    session: CaptureSession,
}

impl ScreencopyFrameDataExt for FrameData {
    fn screencopy_frame_data(&self) -> &ScreencopyFrameData {
        &self.data
    }
}

struct Capture {
    qh: QueueHandle<AppData>,
    conn: Connection,
    shm: wl_shm::WlShm,
    capturer: Capturer,
}

impl Capture {
    /// The window's contents as `(width, height, RGBA bytes)`.
    fn pixels(&self, window: &ExtForeignToplevelHandleV1) -> Option<(u32, u32, Vec<u8>)> {
        let session = Arc::new(Session::default());
        let capture = self
            .capturer
            .create_session(
                &CaptureSource::Toplevel(window.clone()),
                CaptureOptions::empty(),
                &self.qh,
                SessionData {
                    session: session.clone(),
                    data: ScreencopySessionData::default(),
                },
            )
            .ok()?;
        self.conn.flush().ok()?;

        let formats = session.wait_until(|p| p.formats.is_some()).formats.take()?;
        let (width, height) = formats.buffer_size;
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        if !formats.shm_formats.contains(&wl_shm::Format::Abgr8888) {
            tracing::error!(?formats, "no suitable buffer format");
            return None;
        }
        let length = i32::try_from(u64::from(width) * u64::from(height) * 4).ok()?;

        let memory =
            rustix::fs::memfd_create(c"applet-screencopy", rustix::fs::MemfdFlags::CLOEXEC).ok()?;
        rustix::fs::ftruncate(&memory, length as u64).ok()?;
        let pool = self.shm.create_pool(memory.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            width as i32 * 4,
            wl_shm::Format::Abgr8888,
            &self.qh,
            (),
        );
        capture.capture(
            &buffer,
            &[],
            &self.qh,
            FrameData {
                data: ScreencopyFrameData::default(),
                session: capture.clone(),
            },
        );
        let result = self
            .conn
            .flush()
            .ok()
            .and_then(|()| session.wait_until(|p| p.result.is_some()).result.take());
        pool.destroy();
        buffer.destroy();
        result?.ok()?;

        // Read rather than map the memory: the compositor shares it.
        let mut pixels = vec![0; length as usize];
        File::from(memory).read_exact_at(&mut pixels, 0).ok()?;
        Some((width, height, pixels))
    }
}

/// Shrinks to the thumbnail's size and swaps to the BGRA order GPUI draws.
fn thumbnail(width: u32, height: u32, rgba: Vec<u8>) -> Option<gpui::RenderImage> {
    let mut image = image::RgbaImage::from_raw(width, height, rgba)?;
    let ratio = width.max(height) as f32 / THUMBNAIL_SIZE as f32;
    if ratio > 1.0 {
        let side = |side: u32| ((side as f32 / ratio).round() as u32).max(1);
        image = image::imageops::resize(
            &image,
            side(width),
            side(height),
            image::imageops::FilterType::Triangle,
        );
    }
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(gpui::RenderImage::new(vec![image::Frame::new(image)]))
}

impl AppData {
    pub(crate) fn capture(&mut self, window: ExtForeignToplevelHandleV1) {
        let capturing = self.capturing.clone();
        if !capturing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(window.clone())
        {
            return;
        }
        let capture = Capture {
            qh: self.queue_handle.clone(),
            conn: self.conn.clone(),
            shm: self.shm_state.wl_shm().clone(),
            capturer: self.screencopy_state.capturer().clone(),
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let image = capture
                .pixels(&window)
                .and_then(|(width, height, pixels)| thumbnail(width, height, pixels));
            capturing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&window);
            match image {
                Some(image) => {
                    events
                        .unbounded_send(Event::Thumbnail(window, Arc::new(image)))
                        .ok();
                }
                None => tracing::warn!("could not capture the window"),
            }
        });
    }
}

impl ScreencopyHandler for AppData {
    fn screencopy_state(&mut self) -> &mut ScreencopyState {
        &mut self.screencopy_state
    }

    fn init_done(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        session: &CaptureSession,
        formats: &Formats,
    ) {
        if let Some(session) = Session::of(session) {
            session.update(|p| p.formats = Some(formats.clone()));
        }
    }

    fn ready(&mut self, _: &Connection, _: &QueueHandle<Self>, frame: &CaptureFrame, _: Frame) {
        if let Some(session) = frame
            .data::<FrameData>()
            .and_then(|data| Session::of(&data.session))
        {
            session.update(|p| p.result = Some(Ok(())));
        }
    }

    fn failed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        frame: &CaptureFrame,
        reason: WEnum<FailureReason>,
    ) {
        if let Some(session) = frame
            .data::<FrameData>()
            .and_then(|data| Session::of(&data.session))
        {
            session.update(|p| p.result = Some(Err(reason)));
        }
    }

    fn stopped(&mut self, _: &Connection, _: &QueueHandle<Self>, session: &CaptureSession) {
        if let Some(session) = Session::of(session) {
            session.update(|p| p.stopped = true);
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for AppData {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

cctk::delegate_screencopy!(AppData);
delegate_noop!(AppData: ignore wl_buffer::WlBuffer);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_keep_the_shape_and_swap_red_and_blue() {
        let red = [255, 0, 0, 255].repeat(512 * 256);
        let image = thumbnail(512, 256, red).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (256, 128));
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
    }
}
