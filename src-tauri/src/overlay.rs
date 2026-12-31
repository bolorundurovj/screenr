use crate::AppState;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Monitor, PhysicalPosition,
    PhysicalSize, Position, Size, WebviewUrl, WebviewWindowBuilder, Wry,
};
use tauri_plugin_global_shortcut::{
    Code, GlobalShortcut, Modifiers, Shortcut, ShortcutEvent, ShortcutState,
};

/// Logical size of the floating control bar, matching the overlay template.
/// Wide enough for the drawing tools as well as the transport controls.
const OVERLAY_WIDTH: f64 = 560.0;
const OVERLAY_HEIGHT: f64 = 132.0;

const BOTTOM_MARGIN: f64 = 36.0;

const OVERLAY_LABEL: &str = "overlay";
const DRAW_LABEL: &str = "draw";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DrawAvailability {
    Off,
    Ready,
    /// Window capture reads the window's own pixels, so strokes on top of it
    /// would never reach the file.
    WindowTake,
    NoDisplay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DrawTool {
    Pen,
    Highlighter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DrawAction {
    Undo,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawState {
    pub availability: DrawAvailability,
    pub enabled: bool,
    pub tool: DrawTool,
    pub fade: bool,
}

impl DrawState {
    const fn idle() -> Self {
        Self {
            availability: DrawAvailability::Off,
            enabled: false,
            tool: DrawTool::Pen,
            fade: false,
        }
    }

    fn fresh(availability: DrawAvailability) -> Self {
        Self {
            availability,
            ..Self::idle()
        }
    }

    /// Drawing can only be turned on when there is a draw window to take input.
    fn patched(self, enabled: Option<bool>, tool: Option<DrawTool>, fade: Option<bool>) -> Self {
        let ready = self.availability == DrawAvailability::Ready;
        Self {
            enabled: ready && enabled.unwrap_or(self.enabled),
            tool: tool.unwrap_or(self.tool),
            fade: fade.unwrap_or(self.fade),
            ..self
        }
    }
}

static DRAW_STATE: Mutex<DrawState> = Mutex::new(DrawState::idle());

fn draw_state() -> DrawState {
    DRAW_STATE
        .lock()
        .map(|guard| *guard)
        .unwrap_or(DrawState::idle())
}

fn draw_availability(draw_tools: bool, source_ids: &[String]) -> DrawAvailability {
    if !draw_tools {
        return DrawAvailability::Off;
    }
    if source_ids.iter().any(|id| id.starts_with("window:")) {
        return DrawAvailability::WindowTake;
    }
    if source_ids.iter().any(|id| id.starts_with("monitor:")) {
        DrawAvailability::Ready
    } else {
        DrawAvailability::NoDisplay
    }
}

pub fn draw_shortcut() -> Shortcut {
    Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyD)
}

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

fn monitor_at(origins: &[(i32, i32)], target: (i32, i32)) -> Option<usize> {
    origins
        .iter()
        .position(|origin| same_origin(*origin, target))
}

fn draw_monitor(app: &AppHandle, source_ids: &[String]) -> Option<Monitor> {
    let target = source_ids
        .iter()
        .filter(|id| id.starts_with("monitor:"))
        .find_map(|id| recorded_origin(id))?;
    let monitors = app.available_monitors().ok()?;
    let origins: Vec<(i32, i32)> = monitors.iter().map(xcap_origin).collect();
    monitor_at(&origins, target).map(|index| monitors[index].clone())
}

fn place_draw_window(window: &tauri::WebviewWindow, monitor: &Monitor) {
    let (position, size) = if cfg!(target_os = "macos") {
        let scale = monitor.scale_factor();
        let origin = monitor.position().to_logical::<f64>(scale);
        let size = monitor.size().to_logical::<f64>(scale);
        (
            Position::Logical(origin),
            Size::Logical(LogicalSize::new(size.width, size.height)),
        )
    } else {
        let size = monitor.size();
        (
            Position::Physical(*monitor.position()),
            Size::Physical(PhysicalSize::new(size.width, size.height)),
        )
    };
    let _ = window.set_position(position);
    let _ = window.set_size(size);
}

/// Unlike the bar it is left in captures, so strokes land in the file without
/// extra encoding work.
fn open_draw_window(app: &AppHandle, monitor: &Monitor) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window(DRAW_LABEL) {
        place_draw_window(&existing, monitor);
        let _ = existing.set_ignore_cursor_events(true);
        return existing.show().map_err(|e| e.to_string());
    }

    let scale = monitor.scale_factor();
    let origin = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);

    let window = WebviewWindowBuilder::new(app, DRAW_LABEL, WebviewUrl::App("#/draw".into()))
        .title("ScreenR Drawing")
        .inner_size(size.width, size.height)
        .position(origin.x, origin.y)
        .resizable(false)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .build()
        .map_err(|e| e.to_string())?;

    place_draw_window(&window, monitor);
    // Keeps the recorded desktop clickable until the pen is turned on.
    window
        .set_ignore_cursor_events(true)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn shortcuts(app: &AppHandle) -> Option<tauri::State<'_, GlobalShortcut<Wry>>> {
    app.try_state::<GlobalShortcut<Wry>>()
}

fn on_draw_shortcut(app: &AppHandle, _shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state() == ShortcutState::Pressed {
        let enabled = !draw_state().enabled;
        update_draw_state(app, Some(enabled), None, None);
    }
}

/// Best effort: a shortcut claimed elsewhere leaves the bar button working.
fn register_draw_shortcut(app: &AppHandle) {
    let Some(shortcuts) = shortcuts(app) else {
        return;
    };
    if shortcuts.is_registered(draw_shortcut()) {
        return;
    }
    if let Err(e) = shortcuts.on_shortcut(draw_shortcut(), on_draw_shortcut) {
        eprintln!("could not register drawing shortcut: {e}");
    }
}

fn unregister_draw_shortcut(app: &AppHandle) {
    if let Some(shortcuts) = shortcuts(app) {
        if shortcuts.is_registered(draw_shortcut()) {
            let _ = shortcuts.unregister(draw_shortcut());
        }
    }
}

fn update_draw_state(
    app: &AppHandle,
    enabled: Option<bool>,
    tool: Option<DrawTool>,
    fade: Option<bool>,
) -> DrawState {
    let (previous, next) = match DRAW_STATE.lock() {
        Ok(mut guard) => {
            let previous = *guard;
            *guard = previous.patched(enabled, tool, fade);
            (previous, *guard)
        }
        Err(_) => return DrawState::idle(),
    };

    if previous.enabled != next.enabled {
        if let Some(window) = app.get_webview_window(DRAW_LABEL) {
            let _ = window.set_ignore_cursor_events(!next.enabled);
            if next.enabled {
                // Focus lets the canvas hear Esc.
                let _ = window.set_focus();
                // Focusing raises the draw window; put the bar back above it
                // so its buttons stay clickable.
                if let Some(bar) = app.get_webview_window(OVERLAY_LABEL) {
                    let _ = bar.set_always_on_top(false);
                    let _ = bar.set_always_on_top(true);
                }
            }
        }
    }

    let _ = app.emit("draw_state", next);
    next
}

fn prepare_drawing(app: &AppHandle, source_ids: &[String]) {
    let draw_tools = app
        .try_state::<AppState>()
        .and_then(|state| state.settings().ok())
        .is_some_and(|settings| settings.draw_tools);

    let mut availability = draw_availability(draw_tools, source_ids);
    if availability == DrawAvailability::Ready {
        let opened = draw_monitor(app, source_ids)
            .ok_or_else(|| "recorded display not found".to_string())
            .and_then(|monitor| open_draw_window(app, &monitor));
        match opened {
            Ok(()) => register_draw_shortcut(app),
            Err(e) => {
                eprintln!("could not open the drawing window: {e}");
                availability = DrawAvailability::NoDisplay;
            }
        }
    }
    if availability != DrawAvailability::Ready {
        close_drawing(app);
    }

    if let Ok(mut guard) = DRAW_STATE.lock() {
        *guard = DrawState::fresh(availability);
    }
    let _ = app.emit("draw_state", draw_state());
}

fn close_drawing(app: &AppHandle) {
    unregister_draw_shortcut(app);
    if let Some(window) = app.get_webview_window(DRAW_LABEL) {
        let _ = window.close();
    }
    if let Ok(mut guard) = DRAW_STATE.lock() {
        *guard = DrawState::idle();
    }
}

#[tauri::command]
pub fn get_draw_state() -> DrawState {
    draw_state()
}

#[tauri::command]
pub fn set_draw_state(
    app: AppHandle,
    enabled: Option<bool>,
    tool: Option<DrawTool>,
    fade: Option<bool>,
) -> DrawState {
    update_draw_state(&app, enabled, tool, fade)
}

#[tauri::command]
pub fn draw_action(app: AppHandle, action: DrawAction) -> Result<(), String> {
    app.emit_to(DRAW_LABEL, "draw_action", action)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_overlay(app: AppHandle, source_ids: Option<Vec<String>>) -> Result<(), String> {
    let source_ids = source_ids.unwrap_or_else(remembered_sources);
    let monitor = choose_monitor(&app, &source_ids);

    // Opened before the bar so the bar starts above it.
    prepare_drawing(&app, &source_ids);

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

pub fn close(app: &AppHandle) {
    close_drawing(app);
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

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn drawing_is_off_when_the_setting_is_off() {
        assert_eq!(
            draw_availability(false, &ids(&["monitor:1"])),
            DrawAvailability::Off
        );
    }

    #[test]
    fn display_takes_can_draw() {
        assert_eq!(
            draw_availability(true, &ids(&["monitor:1", "monitor:2"])),
            DrawAvailability::Ready
        );
    }

    #[test]
    fn window_takes_cannot_draw() {
        assert_eq!(
            draw_availability(true, &ids(&["window:10"])),
            DrawAvailability::WindowTake
        );
        assert_eq!(
            draw_availability(true, &ids(&["monitor:1", "window:10"])),
            DrawAvailability::WindowTake
        );
    }

    #[test]
    fn no_sources_cannot_draw() {
        assert_eq!(draw_availability(true, &[]), DrawAvailability::NoDisplay);
    }

    #[test]
    fn pen_only_turns_on_when_ready() {
        let blocked =
            DrawState::fresh(DrawAvailability::WindowTake).patched(Some(true), None, None);
        assert!(!blocked.enabled);

        let ready = DrawState::fresh(DrawAvailability::Ready).patched(Some(true), None, None);
        assert!(ready.enabled);
        assert!(!ready.patched(Some(false), None, None).enabled);
    }

    #[test]
    fn patch_keeps_fields_it_does_not_name() {
        let state = DrawState::fresh(DrawAvailability::Ready)
            .patched(Some(true), Some(DrawTool::Highlighter), Some(true))
            .patched(None, None, None);
        assert!(state.enabled);
        assert_eq!(state.tool, DrawTool::Highlighter);
        assert!(state.fade);
        assert_eq!(state.availability, DrawAvailability::Ready);
    }

    #[test]
    fn draw_window_finds_the_recorded_monitor() {
        assert_eq!(monitor_at(&[LEFT, MAIN, RIGHT], RIGHT), Some(2));
        assert_eq!(monitor_at(&[LEFT, MAIN], (1, 0)), Some(1));
        assert_eq!(monitor_at(&[LEFT, MAIN], RIGHT), None);
    }

    #[test]
    fn draw_state_serializes_for_the_frontend() {
        let json = serde_json::to_string(&DrawState::fresh(DrawAvailability::WindowTake)).unwrap();
        assert_eq!(
            json,
            r#"{"availability":"windowTake","enabled":false,"tool":"pen","fade":false}"#
        );
        let action: DrawAction = serde_json::from_str("\"undo\"").unwrap();
        assert_eq!(action, DrawAction::Undo);
    }
}
