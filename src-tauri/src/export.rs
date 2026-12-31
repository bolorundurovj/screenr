use crate::library::take_in_library;
use crate::AppState;
use ffmpeg_sidecar::command::FfmpegCommand;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use tauri::State;

/// Destination beside the source, avoiding collisions with earlier exports.
fn export_path(source: &Path, suffix: &str, extension: &str) -> Result<PathBuf, String> {
    let parent = source.parent().ok_or("Take has no parent folder")?;
    let stem = source
        .file_stem()
        .ok_or("Take has no file name")?
        .to_string_lossy()
        .to_string();

    let mut candidate = parent.join(format!("{stem}{suffix}.{extension}"));
    let mut counter = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{stem}{suffix}-{counter}.{extension}"));
        counter += 1;
    }
    Ok(candidate)
}

fn validate_range(start_secs: f64, end_secs: f64) -> Result<f64, String> {
    if !start_secs.is_finite() || !end_secs.is_finite() || start_secs < 0.0 {
        return Err("Invalid trim range".to_string());
    }
    let duration = end_secs - start_secs;
    if duration <= 0.0 {
        return Err("Trim range is empty".to_string());
    }
    Ok(duration)
}

fn run(command: &mut FfmpegCommand) -> Result<(), String> {
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("ffmpeg exited with an error".to_string());
    }
    Ok(())
}

/// `Fast` copies the H.264 stream, so the cut lands on the keyframe before the
/// start. `Precise` re-encodes and cuts on the exact frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrimMode {
    Fast,
    Precise,
}

/// Below this length a re-encode is cheap enough to be the default.
const PRECISE_DEFAULT_MAX_SECS: f64 = 60.0;

fn resolve_mode(mode: Option<TrimMode>, duration: f64) -> TrimMode {
    mode.unwrap_or(if duration < PRECISE_DEFAULT_MAX_SECS {
        TrimMode::Precise
    } else {
        TrimMode::Fast
    })
}

/// VP9 cannot be stream-copied into a widely playable MP4, so WebM always
/// re-encodes; H.264 sources (mp4, mkv) only re-encode for a precise cut.
fn needs_reencode(source: &Path, mode: TrimMode) -> bool {
    let is_webm = source
        .extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("webm"));
    is_webm || mode == TrimMode::Precise
}

/// Audio is always encoded to AAC so any source audio (Opus, PCM) fits the
/// container, and only video and audio are mapped because MP4 cannot hold
/// every stream type Matroska can.
fn mp4_args(reencode: bool) -> Vec<&'static str> {
    let mut args = vec!["-map", "0:v:0", "-map", "0:a?"];
    if reencode {
        args.extend([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p",
        ]);
    } else {
        args.extend(["-c:v", "copy"]);
    }
    args.extend(["-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart"]);
    args
}

/// The seek goes before `-i` in both modes: with stream copy it jumps to the
/// preceding keyframe, and when re-encoding ffmpeg decodes from that keyframe
/// and discards frames up to the exact start, which is frame accurate without
/// decoding the whole take. `-t` is used rather than `-to` because after an
/// input seek the output timestamps restart at zero.
fn write_mp4(
    source: &Path,
    span: Option<(f64, f64)>,
    suffix: &str,
    reencode: bool,
) -> Result<PathBuf, String> {
    let destination = export_path(source, suffix, "mp4")?;

    let mut command = FfmpegCommand::new();
    command.arg("-y");
    if let Some((start, _)) = span {
        command.args(["-ss", &start.to_string()]);
    }
    command.args(["-i", &source.to_string_lossy()]);
    if let Some((_, duration)) = span {
        command.args(["-t", &duration.to_string()]);
    }
    command.args(mp4_args(reencode));
    if !reencode {
        command.args(["-avoid_negative_ts", "make_zero"]);
    }
    command.arg(destination.to_string_lossy().to_string());

    if let Err(e) = run(&mut command) {
        let _ = std::fs::remove_file(&destination);
        return Err(e);
    }
    Ok(destination)
}

pub fn trim_to_mp4(
    source: &Path,
    start_secs: f64,
    end_secs: f64,
    mode: Option<TrimMode>,
) -> Result<PathBuf, String> {
    if !source.exists() {
        return Err("Take not found".to_string());
    }
    let duration = validate_range(start_secs, end_secs)?;
    let reencode = needs_reencode(source, resolve_mode(mode, duration));
    write_mp4(source, Some((start_secs, duration)), "-trimmed", reencode)
}

pub fn convert_file_to_mp4(source: &Path) -> Result<PathBuf, String> {
    if !source.exists() {
        return Err("Take not found".to_string());
    }
    write_mp4(source, None, "", needs_reencode(source, TrimMode::Fast))
}

#[tauri::command(async)]
pub fn trim_video(
    path: String,
    start_secs: f64,
    end_secs: f64,
    mode: Option<TrimMode>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let source = take_in_library(&path, &state)?;
    let out = trim_to_mp4(&source, start_secs, end_secs, mode)?;
    Ok(out.to_string_lossy().to_string())
}

#[tauri::command(async)]
pub fn convert_to_mp4(path: String, state: State<'_, AppState>) -> Result<String, String> {
    let source = take_in_library(&path, &state)?;
    let out = convert_file_to_mp4(&source)?;
    Ok(out.to_string_lossy().to_string())
}

#[tauri::command(async)]
pub fn export_gif(
    path: String,
    start_secs: f64,
    end_secs: f64,
    fps: Option<u32>,
    width: Option<u32>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let source = take_in_library(&path, &state)?;
    let out = render_gif(&source, start_secs, end_secs, fps, width)?;
    Ok(out.to_string_lossy().to_string())
}

/// Render a trimmed span to an animated GIF using a two-pass palette.
///
/// The generated palette is what separates a usable GIF from a badly dithered
/// one. Frame rate and width are held down to keep the file size reasonable.
pub fn render_gif(
    source: &Path,
    start_secs: f64,
    end_secs: f64,
    fps: Option<u32>,
    width: Option<u32>,
) -> Result<PathBuf, String> {
    let path = source.to_string_lossy().to_string();
    if !source.exists() {
        return Err("Take not found".to_string());
    }
    let duration = validate_range(start_secs, end_secs)?;

    let fps = fps.unwrap_or(12).clamp(1, 30);
    let width = width.unwrap_or(640).clamp(120, 1920);
    let destination = export_path(source, "", "gif")?;

    // Keyed on the destination too, so overlapping exports never share a palette.
    let destination_stem = destination
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let palette = std::env::temp_dir().join(format!(
        "screenr-palette-{}-{destination_stem}.png",
        std::process::id()
    ));
    let filters = format!("fps={fps},scale={width}:-1:flags=lanczos");

    let mut pass_one = FfmpegCommand::new();
    pass_one
        .args(["-y", "-ss", &start_secs.to_string()])
        .args(["-i", &path])
        .args(["-t", &duration.to_string()])
        .args(["-vf", &format!("{filters},palettegen=stats_mode=diff")])
        .arg(palette.to_string_lossy().to_string());
    run(&mut pass_one)?;

    let mut pass_two = FfmpegCommand::new();
    pass_two
        .args(["-y", "-ss", &start_secs.to_string()])
        .args(["-i", &path])
        .args(["-t", &duration.to_string()])
        .args(["-i", &palette.to_string_lossy()])
        .args([
            "-lavfi",
            &format!("{filters}[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=3"),
        ])
        .arg(destination.to_string_lossy().to_string());
    let result = run(&mut pass_two);

    let _ = std::fs::remove_file(&palette);
    result?;

    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Unique scratch directory so parallel tests never collide.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("screenr-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn rejects_a_backwards_range() {
        assert!(validate_range(10.0, 4.0).is_err());
    }

    #[test]
    fn rejects_an_empty_range() {
        assert!(validate_range(5.0, 5.0).is_err());
    }

    #[test]
    fn rejects_a_negative_start() {
        assert!(validate_range(-1.0, 5.0).is_err());
    }

    #[test]
    fn rejects_non_finite_bounds() {
        assert!(validate_range(f64::NAN, 5.0).is_err());
        assert!(validate_range(0.0, f64::INFINITY).is_err());
    }

    #[test]
    fn returns_the_duration_of_a_valid_range() {
        assert_eq!(validate_range(2.5, 7.5).unwrap(), 5.0);
    }

    #[test]
    fn export_path_sits_beside_the_source() {
        let dir = scratch("export-beside");
        let source = dir.join("take.mp4");

        let out = export_path(&source, "-trimmed", "mp4").unwrap();

        assert_eq!(out.parent().unwrap(), dir);
        assert_eq!(out.file_name().unwrap(), "take-trimmed.mp4");
    }

    #[test]
    fn export_path_changes_the_extension_for_gif() {
        let dir = scratch("export-gif");
        let source = dir.join("take.mkv");

        let out = export_path(&source, "", "gif").unwrap();

        assert_eq!(out.file_name().unwrap(), "take.gif");
    }

    #[test]
    fn export_path_does_not_overwrite_an_earlier_export() {
        let dir = scratch("export-collide");
        let source = dir.join("take.mp4");
        fs::write(dir.join("take-trimmed.mp4"), b"first").unwrap();
        fs::write(dir.join("take-trimmed-2.mp4"), b"second").unwrap();

        let out = export_path(&source, "-trimmed", "mp4").unwrap();

        assert_eq!(out.file_name().unwrap(), "take-trimmed-3.mp4");
        assert!(!out.exists());
    }

    #[test]
    fn short_spans_default_to_precise() {
        assert_eq!(resolve_mode(None, 12.0), TrimMode::Precise);
        assert_eq!(resolve_mode(None, 59.9), TrimMode::Precise);
    }

    #[test]
    fn long_spans_default_to_fast() {
        assert_eq!(resolve_mode(None, 60.0), TrimMode::Fast);
        assert_eq!(resolve_mode(None, 600.0), TrimMode::Fast);
    }

    #[test]
    fn an_explicit_mode_wins_over_the_default() {
        assert_eq!(resolve_mode(Some(TrimMode::Fast), 5.0), TrimMode::Fast);
        assert_eq!(
            resolve_mode(Some(TrimMode::Precise), 900.0),
            TrimMode::Precise
        );
    }

    #[test]
    fn trim_mode_deserializes_lowercase() {
        let mode: TrimMode = serde_json::from_str("\"precise\"").unwrap();
        assert_eq!(mode, TrimMode::Precise);
        let mode: TrimMode = serde_json::from_str("\"fast\"").unwrap();
        assert_eq!(mode, TrimMode::Fast);
    }

    #[test]
    fn h264_sources_stream_copy_in_fast_mode() {
        assert!(!needs_reencode(Path::new("take.mp4"), TrimMode::Fast));
        assert!(!needs_reencode(Path::new("take.mkv"), TrimMode::Fast));
    }

    #[test]
    fn webm_always_reencodes() {
        assert!(needs_reencode(Path::new("take.webm"), TrimMode::Fast));
        assert!(needs_reencode(Path::new("TAKE.WEBM"), TrimMode::Fast));
    }

    #[test]
    fn precise_mode_always_reencodes() {
        assert!(needs_reencode(Path::new("take.mp4"), TrimMode::Precise));
    }

    #[test]
    fn stream_copy_args_copy_video_and_encode_aac() {
        let args = mp4_args(false).join(" ");
        assert!(args.contains("-c:v copy"));
        assert!(args.contains("-c:a aac"));
        assert!(!args.contains("libx264"));
    }

    #[test]
    fn reencode_args_produce_h264_and_aac() {
        let args = mp4_args(true).join(" ");
        assert!(args.contains("-c:v libx264"));
        assert!(args.contains("-pix_fmt yuv420p"));
        assert!(args.contains("-c:a aac"));
    }

    #[test]
    fn mp4_args_map_only_video_and_optional_audio() {
        let args = mp4_args(false).join(" ");
        assert!(args.starts_with("-map 0:v:0 -map 0:a?"));
    }

    #[test]
    fn library_check_accepts_a_file_in_the_folder() {
        let dir = scratch("export-in-library");
        let take = dir.join("take.mp4");
        fs::write(&take, b"x").unwrap();

        let ok = crate::library::path_in_folder(&take.to_string_lossy(), &dir.to_string_lossy());

        assert!(ok.is_ok());
    }

    #[test]
    fn library_check_rejects_a_file_elsewhere() {
        let library = scratch("export-library-root");
        let elsewhere = scratch("export-elsewhere");
        let take = elsewhere.join("take.mp4");
        fs::write(&take, b"x").unwrap();

        let result =
            crate::library::path_in_folder(&take.to_string_lossy(), &library.to_string_lossy());

        assert!(result.is_err());
    }

    #[test]
    fn library_check_rejects_parent_traversal() {
        let library = scratch("export-traversal");
        let sneaky = library.join("..").join("take.mp4");

        let result =
            crate::library::path_in_folder(&sneaky.to_string_lossy(), &library.to_string_lossy());

        assert!(result.is_err());
    }

    #[test]
    fn library_check_rejects_without_a_save_folder() {
        assert!(crate::library::path_in_folder("C:/takes/take.mp4", "").is_err());
    }

    #[test]
    fn trimming_a_missing_take_fails() {
        let dir = scratch("export-missing");
        assert!(trim_to_mp4(&dir.join("ghost.mp4"), 0.0, 1.0, None).is_err());
        assert!(convert_file_to_mp4(&dir.join("ghost.mkv")).is_err());
    }
}
