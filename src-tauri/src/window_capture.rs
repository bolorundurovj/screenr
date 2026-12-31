//! xcap can only screenshot a window, which redoes the whole capture setup for
//! every frame. A Windows Graphics Capture session instead pushes frames as the
//! window changes, the same way the display path works.

use image::RgbaImage;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

type HandlerError = Box<dyn std::error::Error + Send + Sync>;

/// The recording loop takes one frame per tick, so a short queue absorbs bursts
/// without letting latency build up behind a slow encoder.
const QUEUE_DEPTH: usize = 3;

struct Handler {
    frames: Option<SyncSender<RgbaImage>>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = SyncSender<RgbaImage>;
    type Error = HandlerError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            frames: Some(ctx.flags),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let Some(sender) = &self.frames else {
            capture_control.stop();
            return Ok(());
        };

        let mut buffer = frame.buffer()?;
        let (width, height) = (buffer.width(), buffer.height());
        let pixels = buffer.as_nopadding_buffer()?.to_vec();
        let Some(image) = RgbaImage::from_raw(width, height, pixels) else {
            return Ok(());
        };

        match sender.try_send(image) {
            // A full queue means the recorder is behind; dropping here keeps
            // it on recent frames rather than an ever older backlog.
            Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                self.frames = None;
                capture_control.stop();
                Ok(())
            }
        }
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        // Dropping the sender tells the recorder the window is gone.
        self.frames = None;
        Ok(())
    }
}

pub struct WindowStream {
    control: Option<CaptureControl<Handler, HandlerError>>,
    frames: Receiver<RgbaImage>,
}

impl WindowStream {
    /// xcap's id is the HWND truncated to 32 bits. Handles are guaranteed to
    /// fit in 32 bits and are sign-extended, so widening through i32 restores
    /// the original value.
    pub fn start(window_id: u32) -> Result<Self, String> {
        let hwnd = window_id as i32 as isize as *mut std::ffi::c_void;
        let window = Window::from_raw_hwnd(hwnd);
        if !window.is_valid() {
            return Err(format!("window {window_id} cannot be streamed"));
        }

        // xcap screenshots carry no cursor, so streamed frames leave it out too
        // and both paths look the same. Older builds cannot hide the cursor or
        // the yellow border, and asking anyway fails the session, which is
        // worse than either.
        let cursor = if GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
            CursorCaptureSettings::WithoutCursor
        } else {
            CursorCaptureSettings::Default
        };
        let border = if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };

        let (sender, frames) = sync_channel(QUEUE_DEPTH);
        let settings = Settings::new(
            window,
            cursor,
            border,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            sender,
        );

        let control = Handler::start_free_threaded(settings).map_err(|e| e.to_string())?;
        Ok(Self {
            control: Some(control),
            frames,
        })
    }

    pub fn try_next(&self) -> Option<RgbaImage> {
        match self.frames.try_recv() {
            Ok(image) => Some(image),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => None,
        }
    }
}

impl Drop for WindowStream {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.stop();
        }
    }
}
