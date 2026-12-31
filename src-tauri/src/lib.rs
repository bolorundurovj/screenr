pub mod audio;
pub mod capture;
pub mod cursor;
pub mod export;
pub mod library;
pub mod overlay;
pub mod platform;
pub mod settings;
pub mod transcribe;
pub mod updater;
#[cfg(target_os = "windows")]
pub mod window_capture;

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(desktop)]
use tauri_plugin_global_shortcut::{GlobalShortcut, Modifiers, Shortcut, ShortcutState};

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
fn register_shortcuts(
    app: &tauri::AppHandle,
    accelerator: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    app.plugin(tauri_plugin_global_shortcut::Builder::new().build())?;

    let toggle = parse_shortcut(accelerator).or_else(|e| {
        eprintln!("ignoring saved shortcut: {e}");
        parse_shortcut(&settings::default_shortcut())
    })?;
    register_toggle(app, toggle)?;
    Ok(())
}

/// A bare key or Shift alone is refused: claimed system-wide it would swallow
/// ordinary typing in every other app.
#[cfg(desktop)]
pub fn parse_shortcut(accelerator: &str) -> Result<Shortcut, String> {
    let accelerator = accelerator.trim();
    if accelerator.is_empty() {
        return Err("Choose a shortcut".to_string());
    }
    let shortcut: Shortcut = accelerator
        .parse()
        .map_err(|_| format!("{accelerator} is not a valid shortcut"))?;
    if !shortcut
        .mods
        .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER)
    {
        return Err(format!(
            "{accelerator} needs Ctrl, Alt or Cmd so it does not block normal typing"
        ));
    }
    if shortcut == overlay::draw_shortcut() {
        return Err(format!("{accelerator} is reserved for the drawing pen"));
    }
    Ok(shortcut)
}

#[cfg(desktop)]
fn shortcut_manager(app: &AppHandle) -> Result<&GlobalShortcut<tauri::Wry>, String> {
    app.try_state::<GlobalShortcut<tauri::Wry>>()
        .map(|state| state.inner())
        .ok_or_else(|| "Global shortcuts are unavailable".to_string())
}

#[cfg(desktop)]
fn register_toggle(app: &AppHandle, shortcut: Shortcut) -> Result<(), String> {
    shortcut_manager(app)?
        .on_shortcut(shortcut, |app, _, event| {
            // Fires on press and release; acting on both would toggle twice.
            if event.state() == ShortcutState::Pressed {
                let _ = app.emit("shortcut_toggle_recording", ());
            }
        })
        .map_err(|e| e.to_string())
}

/// `previous` is restored on failure so a refused choice does not leave the
/// app without a record toggle.
#[cfg(desktop)]
pub fn apply_shortcut(app: &AppHandle, previous: &str, next: &str) -> Result<(), String> {
    let next_key = parse_shortcut(next)?;
    let manager = shortcut_manager(app)?;
    if manager.is_registered(next_key) {
        return Ok(());
    }

    let previous_key = parse_shortcut(previous).ok();
    if let Some(key) = previous_key {
        let _ = manager.unregister(key);
    }

    if let Err(e) = register_toggle(app, next_key) {
        if let Some(key) = previous_key {
            let _ = register_toggle(app, key);
        }
        return Err(format!(
            "{} could not be registered. Another app or the system may already use it ({e})",
            next.trim()
        ));
    }
    Ok(())
}

#[cfg(not(desktop))]
pub fn apply_shortcut(_app: &AppHandle, _previous: &str, _next: &str) -> Result<(), String> {
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let settings = settings::load_settings(app.handle());
            #[cfg(desktop)]
            let shortcut = settings.shortcut.clone();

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
            if let Err(e) = register_shortcuts(app.handle(), &shortcut) {
                eprintln!("could not register global shortcut: {e}");
            }

            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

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
            overlay::get_draw_state,
            overlay::set_draw_state,
            overlay::draw_action,
            library::get_takes,
            library::delete_take,
            library::reveal_take,
            export::trim_video,
            export::convert_to_mp4,
            export::export_gif,
            transcribe::transcribe_take,
            transcribe::auto_transcribe,
            transcribe::is_transcribing,
            transcribe::read_subtitles,
            transcribe::test_transcription,
            transcribe::set_transcription_key,
            transcribe::has_transcription_key,
            updater::check_for_update,
            updater::install_update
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

    #[cfg(desktop)]
    #[test]
    fn the_default_shortcut_parses() {
        assert!(parse_shortcut(&settings::default_shortcut()).is_ok());
    }

    #[cfg(desktop)]
    #[test]
    fn shortcuts_parse_case_insensitively() {
        assert_eq!(
            parse_shortcut("ctrl+shift+r").unwrap(),
            parse_shortcut("Ctrl+Shift+R").unwrap()
        );
        assert!(parse_shortcut("Alt+F9").is_ok());
        assert!(parse_shortcut("Cmd+Alt+5").is_ok());
    }

    #[cfg(desktop)]
    #[test]
    fn shortcuts_without_a_real_modifier_are_refused() {
        for accelerator in ["", "  ", "R", "Shift+R", "F9"] {
            assert!(parse_shortcut(accelerator).is_err(), "{accelerator:?}");
        }
    }

    #[cfg(desktop)]
    #[test]
    fn malformed_shortcuts_are_refused() {
        for accelerator in ["Ctrl+Shift+Nope", "Ctrl+R+Shift", "Ctrl++R", "Ctrl+Shift"] {
            assert!(parse_shortcut(accelerator).is_err(), "{accelerator:?}");
        }
    }

    #[cfg(desktop)]
    #[test]
    fn the_drawing_shortcut_is_reserved() {
        assert!(parse_shortcut("Ctrl+Shift+D").is_err());
        assert!(parse_shortcut("shift+ctrl+d").is_err());
    }
}
