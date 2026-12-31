use crate::AppState;
use base64::{engine::general_purpose, Engine as _};
use ffmpeg_sidecar::command::{ffmpeg_is_installed, FfmpegCommand};
use ffmpeg_sidecar::event::FfmpegEvent;
use ffmpeg_sidecar::ffmpeg_time_duration::FfmpegTimeDuration;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use tauri::{AppHandle, Emitter, Manager, State};

const THUMBNAIL_WIDTH: u32 = 160;

const VIDEO_EXTENSIONS: [&str; 3] = ["mp4", "webm", "mkv"];
const GIF_EXTENSION: &str = "gif";

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TakeKind {
    Video,
    Gif,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Take {
    pub name: String,
    pub absolute_path: String,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified_time: u64,
    pub has_srt: bool,
    pub kind: TakeKind,
    /// Filled from the cache when known; otherwise sent later by `take_media`.
    pub duration_secs: Option<f64>,
    pub thumbnail: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TakeMedia {
    pub absolute_path: String,
    pub duration_secs: Option<f64>,
    pub thumbnail: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub duration_secs: Option<f64>,
    pub has_thumbnail: bool,
}

/// FNV-1a, so cache names stay the same across Rust releases.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// A rewritten file gets a new key, so a stale poster is never shown.
fn cache_key(path: &str, modified_time: u64) -> String {
    format!(
        "{:016x}",
        fnv1a(format!("{path}|{modified_time}").as_bytes())
    )
}

struct CacheEntry {
    duration: PathBuf,
    thumbnail: PathBuf,
}

impl CacheEntry {
    fn new(dir: &Path, key: &str) -> Self {
        Self {
            duration: dir.join(format!("{key}.duration")),
            thumbnail: dir.join(format!("{key}.jpg")),
        }
    }

    /// The duration file doubles as the "already processed" marker, so a file
    /// ffmpeg cannot read is not retried on every visit.
    fn read(&self) -> Option<(Option<f64>, Option<String>)> {
        let duration = fs::read_to_string(&self.duration).ok()?;
        let duration = duration
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|d| d.is_finite());
        let thumbnail = fs::read(&self.thumbnail).ok().map(|bytes| {
            format!(
                "data:image/jpeg;base64,{}",
                general_purpose::STANDARD.encode(bytes)
            )
        });
        Some((duration, thumbnail))
    }

    fn write_duration(&self, duration: Option<f64>) {
        let text = duration.map(|d| d.to_string()).unwrap_or_default();
        let _ = fs::write(&self.duration, text);
    }
}

fn render_poster(source: &Path, thumbnail: &Path, seek: Option<&str>) -> Option<f64> {
    let mut command = FfmpegCommand::new();
    command.overwrite();
    if let Some(position) = seek {
        command.seek(position);
    }
    command
        .input(source.to_string_lossy())
        .frames(1)
        .args(["-vf", &format!("scale={THUMBNAIL_WIDTH}:-2")])
        .args(["-q:v", "5"])
        .output(thumbnail.to_string_lossy());

    let mut child = command.spawn().ok()?;
    let mut duration = None;
    if let Ok(iter) = child.iter() {
        for event in iter {
            if let FfmpegEvent::ParsedDuration(parsed) = event {
                if parsed.input_index == 0 {
                    duration = Some(parsed.duration);
                }
            }
        }
    }
    let _ = child.wait();
    duration
}

/// For streams without a duration header, such as live-written MKV.
fn measure_by_copy(source: &Path) -> Option<f64> {
    let mut command = FfmpegCommand::new();
    command
        .input(source.to_string_lossy())
        .args(["-map", "0:v:0", "-c", "copy", "-f", "null"])
        .output("-");

    let mut child = command.spawn().ok()?;
    let mut last = None;
    if let Ok(iter) = child.iter() {
        for event in iter {
            if let FfmpegEvent::Progress(progress) = event {
                last = FfmpegTimeDuration::from_str(&progress.time).map(|t| t.as_seconds());
            }
        }
    }
    let _ = child.wait();
    last.filter(|d| *d > 0.0)
}

pub fn probe_media(source: &Path, thumbnail: &Path) -> MediaInfo {
    let _ = fs::remove_file(thumbnail);
    let mut duration = render_poster(source, thumbnail, Some("1"));
    if !thumbnail.exists() {
        duration = render_poster(source, thumbnail, None).or(duration);
    }
    if duration.is_none() {
        duration = measure_by_copy(source);
    }
    MediaInfo {
        duration_secs: duration,
        has_thumbnail: thumbnail.exists(),
    }
}

fn in_flight() -> &'static Mutex<HashSet<String>> {
    static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Claims a key so a second visit to the Library does not start a duplicate
/// ffmpeg run for a take that is still being processed.
fn claim(key: &str) -> bool {
    in_flight()
        .lock()
        .map(|mut keys| keys.insert(key.to_string()))
        .unwrap_or(false)
}

fn release(key: &str) {
    if let Ok(mut keys) = in_flight().lock() {
        keys.remove(key);
    }
}

fn thumbnail_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("thumbnails");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn apply_cache(takes: &mut [Take], dir: &Path) -> Vec<(String, String)> {
    let mut pending = Vec::new();
    for take in takes.iter_mut().filter(|t| t.kind == TakeKind::Video) {
        let key = cache_key(&take.absolute_path, take.modified_time);
        match CacheEntry::new(dir, &key).read() {
            Some((duration, thumbnail)) => {
                take.duration_secs = duration;
                take.thumbnail = thumbnail;
            }
            None => pending.push((key, take.absolute_path.clone())),
        }
    }
    pending
}

fn generate_in_background(app: AppHandle, dir: PathBuf, pending: Vec<(String, String)>) {
    let pending: Vec<_> = pending.into_iter().filter(|(key, _)| claim(key)).collect();
    if pending.is_empty() {
        return;
    }

    std::thread::spawn(move || {
        for (key, path) in pending {
            let entry = CacheEntry::new(&dir, &key);
            let info = probe_media(Path::new(&path), &entry.thumbnail);
            entry.write_duration(info.duration_secs);
            let thumbnail = entry.read().and_then(|(_, thumbnail)| thumbnail);
            release(&key);

            let _ = app.emit(
                "take_media",
                TakeMedia {
                    absolute_path: path,
                    duration_secs: info.duration_secs,
                    thumbnail,
                },
            );
        }
    });
}

fn kind_for_extension(extension: &str) -> Option<TakeKind> {
    if VIDEO_EXTENSIONS.contains(&extension) {
        Some(TakeKind::Video)
    } else if extension == GIF_EXTENSION {
        Some(TakeKind::Gif)
    } else {
        None
    }
}

fn read_take(path: &Path) -> Option<Take> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    let kind = kind_for_extension(&extension)?;

    let metadata = fs::metadata(path).ok()?;
    let modified_time = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();

    Some(Take {
        name: path.file_name()?.to_string_lossy().to_string(),
        absolute_path: path.to_string_lossy().to_string(),
        size: metadata.len(),
        modified_time,
        has_srt: path.with_extension("srt").exists(),
        kind,
        duration_secs: None,
        thumbnail: None,
    })
}

/// Returns before ffmpeg runs on uncached takes so the Library shows at once;
/// their media follows as `take_media` events.
#[tauri::command(async)]
pub fn get_takes(app: AppHandle, state: State<'_, AppState>) -> Result<Vec<Take>, String> {
    let folder = state.settings()?.save_folder;
    if folder.is_empty() {
        return Ok(Vec::new());
    }

    // A folder that has not been created yet is empty, not an error.
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Cannot read {folder}: {e}")),
    };

    let mut takes: Vec<Take> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter_map(|path| read_take(&path))
        .collect();

    takes.sort_by_key(|take| Reverse(take.modified_time));

    if let Some(dir) = thumbnail_dir(&app) {
        let pending = apply_cache(&mut takes, &dir);
        if !pending.is_empty() && ffmpeg_is_installed() {
            generate_in_background(app, dir, pending);
        }
    }
    Ok(takes)
}

/// Reject anything outside the configured save folder before touching disk.
pub(crate) fn take_in_library(path: &str, state: &AppState) -> Result<std::path::PathBuf, String> {
    path_in_folder(path, &state.settings()?.save_folder)
}

pub(crate) fn path_in_folder(path: &str, folder: &str) -> Result<std::path::PathBuf, String> {
    if folder.is_empty() {
        return Err("No save folder configured".to_string());
    }

    let path = Path::new(path);
    let parent = path.parent().ok_or("Not a file path")?;

    let same_folder = match (parent.canonicalize(), Path::new(folder).canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same_folder {
        return Err("That file is not in the library folder".to_string());
    }

    Ok(path.to_path_buf())
}

#[tauri::command]
pub fn delete_take(path: String, state: State<'_, AppState>) -> Result<(), String> {
    let path = take_in_library(&path, &state)?;

    fs::remove_file(&path).map_err(|e| format!("Could not delete take: {e}"))?;

    let srt = path.with_extension("srt");
    if srt.exists() {
        let _ = fs::remove_file(srt);
    }
    Ok(())
}

#[tauri::command]
pub fn reveal_take(path: String, state: State<'_, AppState>) -> Result<(), String> {
    let path = take_in_library(&path, &state)?;
    tauri_plugin_opener::reveal_item_in_dir(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("screenr-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn reads_size_and_name_from_a_video() {
        let dir = scratch("lib-reads");
        let path = write(&dir, "take.mp4", b"0123456789");

        let take = read_take(&path).expect("should read an mp4");

        assert_eq!(take.name, "take.mp4");
        assert_eq!(take.size, 10);
        assert_eq!(take.absolute_path, path.to_string_lossy());
    }

    #[test]
    fn accepts_every_supported_container() {
        let dir = scratch("lib-containers");
        for name in ["a.mp4", "b.webm", "c.mkv"] {
            let path = write(&dir, name, b"x");
            assert!(read_take(&path).is_some(), "{name} should be listed");
        }
    }

    #[test]
    fn videos_are_tagged_as_video() {
        let dir = scratch("lib-video-kind");
        let path = write(&dir, "take.webm", b"x");
        assert_eq!(read_take(&path).unwrap().kind, TakeKind::Video);
    }

    #[test]
    fn lists_gif_exports_tagged_as_gif() {
        let dir = scratch("lib-gif");
        let path = write(&dir, "take.gif", b"GIF89a");

        let take = read_take(&path).expect("a gif export should be listed");

        assert_eq!(take.name, "take.gif");
        assert_eq!(take.kind, TakeKind::Gif);
    }

    #[test]
    fn take_kind_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&TakeKind::Gif).unwrap(), "\"gif\"");
        assert_eq!(
            serde_json::to_string(&TakeKind::Video).unwrap(),
            "\"video\""
        );
    }

    #[test]
    fn extension_matching_ignores_case() {
        let dir = scratch("lib-case");
        let path = write(&dir, "SHOUTING.MP4", b"x");
        assert!(read_take(&path).is_some());
    }

    #[test]
    fn skips_files_that_are_not_recordings() {
        let dir = scratch("lib-skips");
        for name in ["notes.txt", "take.srt", "noextension"] {
            let path = write(&dir, name, b"x");
            assert!(read_take(&path).is_none(), "{name} should be skipped");
        }
    }

    #[test]
    fn flags_a_take_that_has_subtitles_beside_it() {
        let dir = scratch("lib-srt");
        let with_subs = write(&dir, "narrated.mp4", b"x");
        write(&dir, "narrated.srt", b"1\n");
        let without = write(&dir, "silent.mp4", b"x");

        assert!(read_take(&with_subs).unwrap().has_srt);
        assert!(!read_take(&without).unwrap().has_srt);
    }

    #[test]
    fn a_missing_file_yields_nothing_rather_than_panicking() {
        let dir = scratch("lib-missing");
        assert!(read_take(&dir.join("ghost.mp4")).is_none());
    }

    #[test]
    fn cache_key_is_stable_for_the_same_file() {
        assert_eq!(cache_key("C:/a.mp4", 10), cache_key("C:/a.mp4", 10));
        assert_eq!(cache_key("C:/a.mp4", 10).len(), 16);
    }

    #[test]
    fn cache_key_changes_with_path_or_mtime() {
        let base = cache_key("C:/a.mp4", 10);
        assert_ne!(base, cache_key("C:/b.mp4", 10));
        assert_ne!(base, cache_key("C:/a.mp4", 11));
    }

    #[test]
    fn an_unprocessed_entry_reads_as_missing() {
        let dir = scratch("lib-cache-miss");
        assert!(CacheEntry::new(&dir, "nothing").read().is_none());
    }

    #[test]
    fn a_cached_entry_round_trips_duration_and_poster() {
        let dir = scratch("lib-cache-hit");
        let entry = CacheEntry::new(&dir, "k");
        fs::write(&entry.thumbnail, [0xff, 0xd8, 0xff]).unwrap();
        entry.write_duration(Some(12.5));

        let (duration, thumbnail) = entry.read().expect("entry was written");

        assert_eq!(duration, Some(12.5));
        assert_eq!(thumbnail.as_deref(), Some("data:image/jpeg;base64,/9j/"));
    }

    #[test]
    fn a_failed_probe_is_cached_so_it_is_not_retried() {
        let dir = scratch("lib-cache-failed");
        let entry = CacheEntry::new(&dir, "k");
        entry.write_duration(None);

        assert_eq!(entry.read(), Some((None, None)));
    }

    fn take_at(dir: &Path, name: &str) -> Take {
        read_take(&write(dir, name, b"x")).unwrap()
    }

    #[test]
    fn apply_cache_fills_known_takes_and_returns_the_rest() {
        let library = scratch("lib-apply-library");
        let cache = scratch("lib-apply-cache");
        let mut takes = vec![take_at(&library, "known.mp4"), take_at(&library, "new.mp4")];
        let known = CacheEntry::new(
            &cache,
            &cache_key(&takes[0].absolute_path, takes[0].modified_time),
        );
        known.write_duration(Some(3.0));

        let pending = apply_cache(&mut takes, &cache);

        assert_eq!(takes[0].duration_secs, Some(3.0));
        assert_eq!(takes[1].duration_secs, None);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1, takes[1].absolute_path);
    }

    #[test]
    fn apply_cache_skips_gifs() {
        let library = scratch("lib-apply-gif");
        let cache = scratch("lib-apply-gif-cache");
        let mut takes = vec![take_at(&library, "clip.gif")];

        assert!(apply_cache(&mut takes, &cache).is_empty());
    }

    #[test]
    fn a_key_cannot_be_claimed_twice_until_released() {
        assert!(claim("lib-test-claim"));
        assert!(!claim("lib-test-claim"));
        release("lib-test-claim");
        assert!(claim("lib-test-claim"));
        release("lib-test-claim");
    }

    #[test]
    fn take_serializes_media_fields_in_camel_case() {
        let dir = scratch("lib-serialize");
        let json = serde_json::to_value(take_at(&dir, "a.mp4")).unwrap();
        assert!(json.get("durationSecs").unwrap().is_null());
        assert!(json.get("thumbnail").unwrap().is_null());
    }

    fn make_clip(path: &Path, seconds: &str) {
        let status = FfmpegCommand::new()
            .overwrite()
            .args(["-f", "lavfi", "-i"])
            .arg(format!("testsrc=size=320x240:rate=30:duration={seconds}"))
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .output(path.to_string_lossy())
            .spawn()
            .and_then(|mut child| child.wait())
            .expect("ffmpeg should run");
        assert!(status.success());
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn probing_a_take_reads_its_duration_and_writes_a_poster() {
        let dir = scratch("lib-probe");
        let clip = dir.join("clip.mp4");
        make_clip(&clip, "3");
        let poster = dir.join("poster.jpg");

        let info = probe_media(&clip, &poster);

        let duration = info.duration_secs.expect("duration should be read");
        assert!((duration - 3.0).abs() < 0.2, "got {duration}");
        assert!(info.has_thumbnail);
        assert!(fs::metadata(&poster).unwrap().len() > 0);
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn probing_a_clip_shorter_than_the_seek_still_writes_a_poster() {
        let dir = scratch("lib-probe-short");
        let clip = dir.join("short.mp4");
        make_clip(&clip, "0.5");
        let poster = dir.join("poster.jpg");

        let info = probe_media(&clip, &poster);

        assert!(info.has_thumbnail);
        assert!(info.duration_secs.is_some());
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn probing_something_that_is_not_a_video_fails_quietly() {
        let dir = scratch("lib-probe-junk");
        let junk = write(&dir, "junk.mp4", b"not a video");
        let poster = dir.join("poster.jpg");

        let info = probe_media(&junk, &poster);

        assert_eq!(info, MediaInfo::default());
    }
}
