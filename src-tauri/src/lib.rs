pub mod audio;
pub mod capture;
pub mod export;
pub mod library;
pub mod overlay;
pub mod platform;
pub mod settings;
#[cfg(target_os = "windows")]
pub mod window_capture;

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

pub struct AppState {
    pub is_recording: Arc<AtomicBool>,
    pub is_paused: Arc<AtomicBool>,
    pub settings: Arc<Mutex<settings::Settings>>,
    pub encoder: Arc<AtomicU8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EncoderStatus {
    Downloading = 0,
    Ready = 1,
    Failed = 2,
}

impl EncoderStatus {
    pub fn load(cell: &AtomicU8) -> Self {
        match cell.load(Ordering::SeqCst) {
            1 => Self::Ready,
            2 => Self::Failed,
            _ => Self::Downloading,
        }
    }
}

/// Only a failed encoder is reset, so a second click cannot start a parallel
/// download.
pub fn begin_encoder_retry(cell: &AtomicU8) -> bool {
    cell.compare_exchange(
        EncoderStatus::Failed as u8,
        EncoderStatus::Downloading as u8,
        Ordering::SeqCst,
        Ordering::SeqCst,
    )
    .is_ok()
}

fn set_encoder_status(app: &AppHandle, cell: &AtomicU8, status: EncoderStatus) {
    cell.store(status as u8, Ordering::SeqCst);
    let _ = app.emit("encoder_status", status);
}

impl AppState {
    /// A poisoned lock is reported to the caller rather than panicking, which
    /// would otherwise take down every later command too.
    pub fn settings(&self) -> Result<settings::Settings, String> {
        self.settings
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| "Settings are unavailable".to_string())
    }

    pub fn replace_settings(&self, next: settings::Settings) -> Result<(), String> {
        let mut guard = self
            .settings
            .lock()
            .map_err(|_| "Settings are unavailable".to_string())?;
        *guard = next;
        Ok(())
    }
}

/// Fetch the bundled ffmpeg build if this machine does not have one yet.
///
/// Runs off the main thread because the first launch downloads roughly a
/// hundred megabytes. Recording checks availability separately rather than
/// assuming this finished. The outcome is stored as well as emitted, because
/// the webview may not be listening yet when it lands.
fn ensure_ffmpeg(app: AppHandle, encoder: Arc<AtomicU8>) {
    std::thread::spawn(move || {
        let status = if ffmpeg_sidecar::command::ffmpeg_is_installed() {
            EncoderStatus::Ready
        } else {
            match ffmpeg_sidecar::download::auto_download() {
                Ok(()) => EncoderStatus::Ready,
                Err(e) => {
                    eprintln!("could not obtain ffmpeg: {e}");
                    EncoderStatus::Failed
                }
            }
        };
        set_encoder_status(&app, &encoder, status);
    });
}

#[tauri::command]
fn get_encoder_status(state: State<'_, AppState>) -> EncoderStatus {
    EncoderStatus::load(&state.encoder)
}

#[tauri::command]
fn retry_encoder_download(app: AppHandle, state: State<'_, AppState>) -> EncoderStatus {
    if begin_encoder_retry(&state.encoder) {
        let _ = app.emit("encoder_status", EncoderStatus::Downloading);
        ensure_ffmpeg(app, state.encoder.clone());
    }
    EncoderStatus::load(&state.encoder)
}

/// Register the system-wide record toggle.
///
/// Registered here rather than from the webview so it keeps working while the
/// main window is hidden or unfocused, which is the whole point of it.
#[cfg(desktop)]
fn register_shortcuts(app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::Emitter;
    use tauri_plugin_global_shortcut::{
        Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
    };

    let toggle = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyR);

    app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |app, shortcut, event| {
                // Fires on press and release; acting on both would toggle twice.
                if shortcut == &toggle && event.state() == ShortcutState::Pressed {
                    let _ = app.emit("shortcut_toggle_recording", ());
                }
            })
            .build(),
    )?;

    app.global_shortcut().register(toggle)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let settings = settings::load_settings(app.handle());

            // tauri.conf.json only scopes the default videos folder, so a save
            // folder pointed anywhere else has to be granted at runtime.
            settings::allow_asset_access(app.handle(), &settings.save_folder);

            let encoder = Arc::new(AtomicU8::new(EncoderStatus::Downloading as u8));

            app.manage(AppState {
                is_recording: Arc::new(AtomicBool::new(false)),
                is_paused: Arc::new(AtomicBool::new(false)),
                settings: Arc::new(Mutex::new(settings)),
                encoder: encoder.clone(),
            });

            ensure_ffmpeg(app.handle().clone(), encoder);

            // A shortcut already claimed by another app is not fatal; the app
            // stays usable through the UI.
            #[cfg(desktop)]
            if let Err(e) = register_shortcuts(app.handle()) {
                eprintln!("could not register global shortcut: {e}");
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_encoder_status,
            retry_encoder_download,
            capture::get_displays,
            capture::get_windows,
            capture::start_recording,
            capture::stop_recording,
            capture::pause_recording,
            capture::resume_recording,
            audio::system_audio_supported,
            settings::get_settings,
            settings::save_settings,
            overlay::open_overlay,
            overlay::close_overlay,
            library::get_takes,
            library::delete_take,
            library::reveal_take,
            export::trim_video,
            export::convert_to_mp4,
            export::export_gif,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_status_round_trips_through_the_atomic() {
        for status in [
            EncoderStatus::Downloading,
            EncoderStatus::Ready,
            EncoderStatus::Failed,
        ] {
            let cell = AtomicU8::new(status as u8);
            assert_eq!(EncoderStatus::load(&cell), status);
        }
    }

    #[test]
    fn encoder_status_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&EncoderStatus::Downloading).unwrap(),
            "\"downloading\""
        );
        assert_eq!(
            serde_json::to_string(&EncoderStatus::Ready).unwrap(),
            "\"ready\""
        );
        assert_eq!(
            serde_json::to_string(&EncoderStatus::Failed).unwrap(),
            "\"failed\""
        );
    }

    #[test]
    fn retry_only_starts_from_failed() {
        let cell = AtomicU8::new(EncoderStatus::Failed as u8);
        assert!(begin_encoder_retry(&cell));
        assert_eq!(EncoderStatus::load(&cell), EncoderStatus::Downloading);

        assert!(!begin_encoder_retry(&cell));

        cell.store(EncoderStatus::Ready as u8, Ordering::SeqCst);
        assert!(!begin_encoder_retry(&cell));
        assert_eq!(EncoderStatus::load(&cell), EncoderStatus::Ready);
    }
}
