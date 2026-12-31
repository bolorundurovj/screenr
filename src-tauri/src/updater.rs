use crate::AppState;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, State};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
}

/// Restarting mid-recording would throw the take away, so installs wait.
pub fn ensure_idle(is_recording: &AtomicBool) -> Result<(), String> {
    if is_recording.load(Ordering::SeqCst) {
        Err("Stop the recording before installing the update".to_string())
    } else {
        Ok(())
    }
}

fn describe(e: impl std::fmt::Display) -> String {
    format!("Could not check for updates: {e}")
}

#[cfg(desktop)]
async fn find_update(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    use tauri_plugin_updater::UpdaterExt;
    app.updater()
        .map_err(describe)?
        .check()
        .await
        .map_err(describe)
}

#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    #[cfg(desktop)]
    {
        Ok(find_update(&app).await?.map(|update| UpdateInfo {
            version: update.version,
            current_version: update.current_version,
            notes: update.body.filter(|body| !body.trim().is_empty()),
        }))
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err("Updates are not supported on this platform".to_string())
    }
}

#[tauri::command]
pub async fn install_update(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    ensure_idle(&state.is_recording)?;
    #[cfg(desktop)]
    {
        let update = find_update(&app)
            .await?
            .ok_or_else(|| "ScreenR is already up to date".to_string())?;
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(|e| format!("Could not install the update: {e}"))?;
        app.restart();
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err("Updates are not supported on this platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_is_refused_while_recording() {
        assert!(ensure_idle(&AtomicBool::new(true)).is_err());
        assert!(ensure_idle(&AtomicBool::new(false)).is_ok());
    }

    #[test]
    fn update_info_serializes_camel_case() {
        let info = UpdateInfo {
            version: "2.1.0".into(),
            current_version: "2.0.1".into(),
            notes: None,
        };
        assert_eq!(
            serde_json::to_value(info).unwrap(),
            serde_json::json!({"version": "2.1.0", "currentVersion": "2.0.1", "notes": null})
        );
    }

    #[test]
    fn config_points_the_updater_at_signed_github_releases() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);

        let updater = &conf["plugins"]["updater"];
        assert!(!updater["pubkey"].as_str().unwrap_or_default().is_empty());
        let endpoints = updater["endpoints"].as_array().unwrap();
        assert!(endpoints.iter().any(|e| e
            .as_str()
            .is_some_and(|url| url.starts_with("https://") && url.ends_with("/latest.json"))));
    }
}
