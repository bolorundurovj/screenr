use std::sync::Mutex;
use tauri::{
    AppHandle, LogicalPosition, Manager, Monitor, PhysicalPosition, Position, WebviewUrl,
    WebviewWindowBuilder,
};

/// Logical size of the floating control bar, matching the overlay template.
const OVERLAY_WIDTH: f64 = 460.0;
const OVERLAY_HEIGHT: f64 = 132.0;

const BOTTOM_MARGIN: f64 = 36.0;

const OVERLAY_LABEL: &str = "overlay";

/// The frontend can reopen the bar without naming the sources it must avoid.
static RECORDED_SOURCES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn remember_sources(source_ids: &[String]) {
    if let Ok(mut guard) = RECORDED_SOURCES.lock() {
        *guard = source_ids.to_vec();
    }
}

fn remembered_sources() -> Vec<String> {
    RECORDED_SOURCES
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

fn recorded_origin(source_id: &str) -> Option<(i32, i32)> {
    let (kind, raw_id) = source_id.split_once(':')?;
    let id = raw_id.parse::<u32>().ok()?;

    let monitor = match kind {
        "monitor" => xcap::Monitor::all()
            .ok()?
            .into_iter()
            .find(|m| m.id().unwrap_or(0) == id)?,
        "window" => xcap::Window::all()
            .ok()?
            .into_iter()
            .find(|w| w.id().unwrap_or(0) == id)?
            .current_monitor()
            .ok()?,
        _ => return None,
    };

    Some((monitor.x().ok()?, monitor.y().ok()?))
}

/// macOS reports xcap positions in points while Tauri scales them to pixels.
fn xcap_origin(monitor: &Monitor) -> (i32, i32) {
    let position = monitor.position();
    if cfg!(target_os = "macos") {
        let logical = position.to_logical::<f64>(monitor.scale_factor());
        (logical.x.round() as i32, logical.y.round() as i32)
    } else {
        (position.x, position.y)
    }
}

fn same_origin(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1
}

fn pick_monitor(
    origins: &[(i32, i32)],
    primary: Option<usize>,
    recorded: &[(i32, i32)],
) -> Option<usize> {
    if origins.is_empty() {
        return None;
    }
    let is_recorded = |index: usize| recorded.iter().any(|r| same_origin(origins[index], *r));

    if let Some(primary) = primary.filter(|&p| p < origins.len() && !is_recorded(p)) {
        return Some(primary);
    }
    (0..origins.len())
        .find(|&index| !is_recorded(index))
        .or(primary.filter(|&p| p < origins.len()))
        .or(Some(0))
}

fn choose_monitor(app: &AppHandle, source_ids: &[String]) -> Option<Monitor> {
    let monitors = app.available_monitors().ok().unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten();
    if monitors.is_empty() {
        return primary;
    }

    let origins: Vec<(i32, i32)> = monitors.iter().map(xcap_origin).collect();
    let primary_index = primary.as_ref().and_then(|p| {
        monitors
            .iter()
            .position(|m| m.position() == p.position() && m.size() == p.size())
    });
    let recorded: Vec<(i32, i32)> = source_ids
        .iter()
        .filter_map(|id| recorded_origin(id))
        .collect();

    pick_monitor(&origins, primary_index, &recorded).map(|index| monitors[index].clone())
}

fn logical_bar_position(monitor: &Monitor) -> LogicalPosition<f64> {
    let scale = monitor.scale_factor();
    let size = monitor.size().to_logical::<f64>(scale);
    let origin = monitor.position().to_logical::<f64>(scale);

    LogicalPosition::new(
        origin.x + (size.width - OVERLAY_WIDTH) / 2.0,
        origin.y + size.height - OVERLAY_HEIGHT - BOTTOM_MARGIN,
    )
}

/// Windows and Linux place windows in physical pixels, which stays right when
/// monitors use different scales; macOS places them in global points.
fn bar_position(monitor: &Monitor) -> Position {
    if cfg!(target_os = "macos") {
        return Position::Logical(logical_bar_position(monitor));
    }

    let scale = monitor.scale_factor();
    let origin = monitor.position();
    let size = monitor.size();
    let width = (OVERLAY_WIDTH * scale).round() as i32;
    let height = ((OVERLAY_HEIGHT + BOTTOM_MARGIN) * scale).round() as i32;

    Position::Physical(PhysicalPosition::new(
        origin.x + (size.width as i32 - width) / 2,
        origin.y + size.height as i32 - height,
    ))
}

#[tauri::command]
pub async fn open_overlay(app: AppHandle, source_ids: Option<Vec<String>>) -> Result<(), String> {
    let source_ids = source_ids.unwrap_or_else(remembered_sources);
    let monitor = choose_monitor(&app, &source_ids);

    if let Some(existing) = app.get_webview_window(OVERLAY_LABEL) {
        if let Some(monitor) = &monitor {
            let _ = existing.set_position(bar_position(monitor));
        }
        crate::platform::exclude_from_capture(&existing);
        existing.show().map_err(|e| e.to_string())?;
        return Ok(());
    }

    // The bar is deliberately small rather than fullscreen: a fullscreen
    // overlay swallows every click on the desktop being recorded.
    let mut builder =
        WebviewWindowBuilder::new(&app, OVERLAY_LABEL, WebviewUrl::App("#/overlay".into()))
            .title("ScreenR Recording Controls")
            .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
            .resizable(false)
            .transparent(true)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            // Taking focus would pull the user out of whatever they are recording.
            .focused(false);

    if let Some(monitor) = &monitor {
        let position = logical_bar_position(monitor);
        builder = builder.position(position.x, position.y);
    }

    let window = builder.build().map_err(|e| e.to_string())?;
    crate::platform::exclude_from_capture(&window);

    // The builder converts its logical position with the scale of whichever
    // display the window starts on, so correct it once the window exists.
    if let Some(monitor) = &monitor {
        let _ = window.set_position(bar_position(monitor));
    }
    Ok(())
}

/// Close the bar if it is open. Safe to call when it is not.
pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = window.close();
    }
}

#[tauri::command]
pub async fn close_overlay(app: AppHandle) -> Result<(), String> {
    close(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: (i32, i32) = (-1920, 0);
    const MAIN: (i32, i32) = (0, 0);
    const RIGHT: (i32, i32) = (2560, 0);

    #[test]
    fn no_monitors_gives_nothing() {
        assert_eq!(pick_monitor(&[], None, &[MAIN]), None);
    }

    #[test]
    fn single_recorded_monitor_still_hosts_the_bar() {
        assert_eq!(pick_monitor(&[MAIN], Some(0), &[MAIN]), Some(0));
    }

    #[test]
    fn prefers_the_primary_when_it_is_not_recorded() {
        assert_eq!(
            pick_monitor(&[LEFT, MAIN, RIGHT], Some(1), &[RIGHT]),
            Some(1)
        );
    }

    #[test]
    fn moves_off_a_recorded_primary() {
        assert_eq!(pick_monitor(&[MAIN, RIGHT], Some(0), &[MAIN]), Some(1));
    }

    #[test]
    fn falls_back_to_the_primary_when_every_monitor_is_recorded() {
        assert_eq!(pick_monitor(&[LEFT, MAIN], Some(1), &[LEFT, MAIN]), Some(1));
    }

    #[test]
    fn falls_back_to_the_first_without_a_primary() {
        assert_eq!(pick_monitor(&[LEFT, MAIN], None, &[LEFT, MAIN]), Some(0));
    }

    #[test]
    fn nothing_recorded_uses_the_primary() {
        assert_eq!(pick_monitor(&[LEFT, MAIN], Some(1), &[]), Some(1));
    }

    #[test]
    fn tolerates_rounding_in_origins() {
        assert_eq!(pick_monitor(&[MAIN, RIGHT], Some(0), &[(1, -1)]), Some(1));
    }

    #[test]
    fn ignores_an_out_of_range_primary() {
        assert_eq!(pick_monitor(&[MAIN, RIGHT], Some(5), &[MAIN]), Some(1));
    }
}
