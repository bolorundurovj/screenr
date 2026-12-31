use crate::library::take_in_library;
use crate::settings::Settings;
use crate::AppState;
use ffmpeg_sidecar::command::FfmpegCommand;
use ffmpeg_sidecar::event::FfmpegEvent;
use ffmpeg_sidecar::ffmpeg_time_duration::FfmpegTimeDuration;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};
use ureq::unversioned::multipart::{Form, Part};

const KEYRING_SERVICE: &str = "ScreenR";
const KEYRING_USER: &str = "transcription-api-key";

/// Hosted endpoints commonly reject uploads over 25 MB; the margin leaves
/// room for the form fields and container overhead.
const MAX_UPLOAD_BYTES: u64 = 24 * 1024 * 1024;
const CHUNK_SAFETY: f64 = 0.9;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const TEST_TIMEOUT: Duration = Duration::from_secs(30);

pub const WHISPER_CPP: &str = "whisper.cpp";

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn format_timestamp(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let s = (total_ms / 1000) % 60;
    let m = (total_ms / 60_000) % 60;
    let h = total_ms / 3_600_000;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn parse_timestamp(value: &str) -> Option<f64> {
    let value = value.trim().replace('.', ",");
    let (clock, ms) = value.split_once(',').unwrap_or((value.as_str(), "0"));
    let parts: Vec<f64> = clock
        .split(':')
        .map(|p| p.trim().parse::<f64>().ok())
        .collect::<Option<_>>()?;
    let seconds = parts.iter().fold(0.0, |acc, p| acc * 60.0 + p);
    let ms: f64 = format!("0.{}", ms.trim()).parse().ok()?;
    Some(seconds + ms)
}

/// Empty segments are dropped so players do not show blank cues.
pub fn build_srt(segments: &[Segment]) -> String {
    let mut out = String::new();
    let mut index = 1;
    for segment in segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        let end = segment.end.max(segment.start);
        out.push_str(&format!(
            "{index}\n{} --> {}\n{text}\n\n",
            format_timestamp(segment.start),
            format_timestamp(end)
        ));
        index += 1;
    }
    out
}

pub fn parse_srt(body: &str) -> Vec<Segment> {
    let normalized = body.replace("\r\n", "\n");
    let mut segments = Vec::new();
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| l.trim().is_empty());
        let mut timing = match lines.next() {
            Some(line) => line,
            None => continue,
        };
        if !timing.contains("-->") {
            timing = match lines.next() {
                Some(line) => line,
                None => continue,
            };
        }
        let Some((start, end)) = timing.split_once("-->") else {
            continue;
        };
        let end = end.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (parse_timestamp(start), parse_timestamp(end)) else {
            continue;
        };
        let text = lines.collect::<Vec<_>>().join("\n");
        segments.push(Segment { start, end, text });
    }
    segments
}

/// WebVTT for the player's `<track>`, which does not accept SRT.
pub fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for segment in parse_srt(srt) {
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_timestamp(segment.start).replace(',', "."),
            format_timestamp(segment.end).replace(',', "."),
            segment.text.trim()
        ));
    }
    out
}

#[derive(Deserialize)]
struct VerboseJson {
    #[serde(default)]
    text: String,
    #[serde(default)]
    segments: Vec<VerboseSegment>,
}

#[derive(Deserialize)]
struct VerboseSegment {
    start: f64,
    end: f64,
    text: String,
}

/// Some engines answer `verbose_json` with only `text`; that becomes one cue
/// spanning the chunk rather than no subtitles at all.
pub fn segments_from_json(body: &str, duration: f64) -> Result<Vec<Segment>, String> {
    let parsed: VerboseJson = serde_json::from_str(body)
        .map_err(|e| format!("Unexpected transcription response: {e}"))?;
    if !parsed.segments.is_empty() {
        return Ok(parsed
            .segments
            .into_iter()
            .map(|s| Segment {
                start: s.start,
                end: s.end,
                text: s.text,
            })
            .collect());
    }
    if parsed.text.trim().is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![Segment {
        start: 0.0,
        end: duration.max(0.0),
        text: parsed.text,
    }])
}

pub fn offset_segments(segments: Vec<Segment>, offset: f64) -> Vec<Segment> {
    segments
        .into_iter()
        .map(|s| Segment {
            start: s.start + offset,
            end: s.end + offset,
            text: s.text,
        })
        .collect()
}

/// Assumes a constant bitrate, which holds for the fixed-rate audio this
/// module writes.
pub fn chunk_spans(duration: f64, size_bytes: u64, max_bytes: u64) -> Vec<(f64, f64)> {
    if duration <= 0.0 || size_bytes <= max_bytes {
        return vec![(0.0, duration.max(0.0))];
    }
    let budget = max_bytes as f64 * CHUNK_SAFETY;
    let count = (size_bytes as f64 / budget).ceil().max(1.0) as usize;
    let length = duration / count as f64;
    (0..count)
        .map(|i| {
            let start = i as f64 * length;
            let len = if i + 1 == count {
                duration - start
            } else {
                length
            };
            (start, len)
        })
        .collect()
}

/// whisper.cpp's server takes the OpenAI form fields at `/inference`; the
/// other engines follow the OpenAI path.
pub fn transcription_url(engine: &str, endpoint: &str) -> String {
    let base = endpoint.trim().trim_end_matches('/');
    if base.ends_with("/inference") || base.ends_with("/audio/transcriptions") {
        return base.to_string();
    }
    if engine == WHISPER_CPP {
        format!("{base}/inference")
    } else {
        format!("{base}/audio/transcriptions")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioFormat {
    Opus,
    Wav,
}

impl AudioFormat {
    /// whisper.cpp's server only decodes WAV unless started with `--convert`.
    fn for_engine(engine: &str) -> Self {
        if engine == WHISPER_CPP {
            Self::Wav
        } else {
            Self::Opus
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Opus => "ogg",
            Self::Wav => "wav",
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Opus => "audio/ogg",
            Self::Wav => "audio/wav",
        }
    }

    fn codec_args(self) -> Vec<&'static str> {
        match self {
            Self::Opus => vec!["-c:a", "libopus", "-b:a", "24k"],
            Self::Wav => vec!["-c:a", "pcm_s16le"],
        }
    }
}

fn progress_seconds(event: &FfmpegEvent) -> Option<f64> {
    match event {
        FfmpegEvent::Progress(progress) => {
            FfmpegTimeDuration::from_str(&progress.time).map(|t| t.as_seconds())
        }
        _ => None,
    }
}

fn run_ffmpeg(command: &mut FfmpegCommand) -> Result<Option<f64>, String> {
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut last = None;
    let mut error = None;
    if let Ok(iter) = child.iter() {
        for event in iter {
            if let Some(secs) = progress_seconds(&event) {
                last = Some(secs);
            }
            if let FfmpegEvent::Error(message) = event {
                error = Some(message);
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(error.unwrap_or_else(|| "ffmpeg exited with an error".to_string()));
    }
    Ok(last)
}

/// 16 kHz mono is what Whisper models are trained on.
fn extract_audio(source: &Path, destination: &Path, format: AudioFormat) -> Result<f64, String> {
    let mut command = FfmpegCommand::new();
    command
        .arg("-y")
        .input(source.to_string_lossy())
        .args(["-vn", "-ac", "1", "-ar", "16000"])
        .args(format.codec_args())
        .output(destination.to_string_lossy());
    let duration = run_ffmpeg(&mut command)
        .map_err(|e| format!("Could not extract audio: {e}"))?
        .unwrap_or(0.0);
    if !destination.exists() {
        return Err("This take has no audio track to transcribe".to_string());
    }
    Ok(duration)
}

fn cut_chunk(source: &Path, destination: &Path, start: f64, length: f64) -> Result<(), String> {
    let mut command = FfmpegCommand::new();
    command
        .arg("-y")
        .args(["-ss", &start.to_string()])
        .input(source.to_string_lossy())
        .args(["-t", &length.to_string(), "-c", "copy"])
        .output(destination.to_string_lossy());
    run_ffmpeg(&mut command)
        .map(|_| ())
        .map_err(|e| format!("Could not split audio: {e}"))
}

pub struct Endpoint {
    pub url: String,
    pub model: String,
    pub language: String,
    pub api_key: Option<String>,
}

impl Endpoint {
    pub fn from_settings(settings: &Settings, api_key: Option<String>) -> Result<Self, String> {
        if settings.ai_endpoint.trim().is_empty() {
            return Err("Set a transcription endpoint in Settings > AI".to_string());
        }
        Ok(Self {
            url: transcription_url(&settings.ai_engine, &settings.ai_endpoint),
            model: settings.ai_model.trim().to_string(),
            language: settings.ai_language.trim().to_string(),
            api_key: api_key.filter(|k| !k.is_empty()),
        })
    }
}

fn post_audio(
    endpoint: &Endpoint,
    audio: &Path,
    mime: &str,
    response_format: &str,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into();

    let file_name = audio
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "audio".to_string());
    let part = Part::file(audio)
        .map_err(|e| format!("Could not read extracted audio: {e}"))?
        .file_name(&file_name)
        .mime_str(mime)
        .map_err(|e| e.to_string())?;

    let mut form = Form::new()
        .part("file", part)
        .text("response_format", response_format);
    if !endpoint.model.is_empty() {
        form = form.text("model", &endpoint.model);
    }
    if !endpoint.language.is_empty() {
        form = form.text("language", &endpoint.language);
    }

    let mut request = agent.post(&endpoint.url);
    if let Some(key) = &endpoint.api_key {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }
    let mut response = request
        .send(form)
        .map_err(|e| format!("Could not reach {}: {e}", endpoint.url))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Could not read the transcription response: {e}"))?;
    Ok((status, body))
}

fn describe_failure(status: u16, body: &str) -> String {
    let detail: String = body.trim().chars().take(300).collect();
    if detail.is_empty() {
        format!("Transcription failed with HTTP {status}")
    } else {
        format!("Transcription failed with HTTP {status}: {detail}")
    }
}

/// The `verbose_json` fallback is for engines or models that only return JSON.
pub fn transcribe_file(
    endpoint: &Endpoint,
    audio: &Path,
    mime: &str,
    duration: f64,
) -> Result<Vec<Segment>, String> {
    let (status, body) = post_audio(endpoint, audio, mime, "srt", REQUEST_TIMEOUT)?;
    if (200..300).contains(&status) {
        let segments = parse_srt(&body);
        if !segments.is_empty() || body.trim().is_empty() {
            return Ok(segments);
        }
        if let Ok(segments) = segments_from_json(&body, duration) {
            return Ok(segments);
        }
    } else if matches!(status, 401 | 403 | 404) {
        return Err(describe_failure(status, &body));
    }

    let (status, body) = post_audio(endpoint, audio, mime, "verbose_json", REQUEST_TIMEOUT)?;
    if !(200..300).contains(&status) {
        return Err(describe_failure(status, &body));
    }
    segments_from_json(&body, duration)
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Progress<'a> {
    path: &'a str,
    stage: &'a str,
    done: usize,
    total: usize,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Finished<'a> {
    path: &'a str,
    srt_path: &'a str,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Failed<'a> {
    path: &'a str,
    error: &'a str,
}

fn jobs() -> &'static Mutex<HashSet<String>> {
    static JOBS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Held for the length of a job so the Review button and the automatic run
/// after a take cannot transcribe the same file twice at once.
struct JobGuard(String);

impl JobGuard {
    fn claim(path: &str) -> Option<Self> {
        let mut jobs = jobs().lock().ok()?;
        jobs.insert(path.to_string())
            .then(|| Self(path.to_string()))
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Ok(mut jobs) = jobs().lock() {
            jobs.remove(&self.0);
        }
    }
}

fn is_running(path: &str) -> bool {
    jobs().lock().map(|j| j.contains(path)).unwrap_or(false)
}

fn scratch_dir() -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("screenr-transcribe-{stamp}"));
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create a temporary folder: {e}"))?;
    Ok(dir)
}

/// The secret-service backend deadlocks when called from an async runtime
/// thread, so every keyring call gets a thread of its own.
fn on_own_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    std::thread::spawn(f)
        .join()
        .map_err(|_| "The system keychain call failed".to_string())
}

fn keyring_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())
}

fn load_api_key() -> Option<String> {
    on_own_thread(|| keyring_entry().ok()?.get_password().ok())
        .ok()
        .flatten()
}

fn store_api_key(key: String) -> Result<(), String> {
    on_own_thread(move || {
        let entry = keyring_entry()?;
        if key.trim().is_empty() {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        } else {
            entry.set_password(key.trim()).map_err(|e| e.to_string())
        }
    })?
    .map_err(|e| format!("Could not update the system keychain: {e}"))
}

fn run_job(
    app: &AppHandle,
    source: &Path,
    path: &str,
    settings: &Settings,
) -> Result<PathBuf, String> {
    let endpoint = Endpoint::from_settings(settings, load_api_key())?;
    let format = AudioFormat::for_engine(&settings.ai_engine);
    let report = |stage: &str, done: usize, total: usize| {
        let _ = app.emit(
            "transcription_progress",
            Progress {
                path,
                stage,
                done,
                total,
            },
        );
    };

    let dir = scratch_dir()?;
    let result = (|| {
        report("extracting", 0, 1);
        let audio = dir.join(format!("audio.{}", format.extension()));
        let duration = extract_audio(source, &audio, format)?;
        let size = fs::metadata(&audio).map(|m| m.len()).unwrap_or(0);

        let spans = chunk_spans(duration, size, MAX_UPLOAD_BYTES);
        let mut segments = Vec::new();
        for (index, (start, length)) in spans.iter().copied().enumerate() {
            report("uploading", index, spans.len());
            let chunk = if spans.len() == 1 {
                audio.clone()
            } else {
                let chunk = dir.join(format!("chunk-{index}.{}", format.extension()));
                cut_chunk(&audio, &chunk, start, length)?;
                chunk
            };
            let found = transcribe_file(&endpoint, &chunk, format.mime(), length)?;
            segments.extend(offset_segments(found, start));
        }

        report("writing", spans.len(), spans.len());
        if segments.iter().all(|s| s.text.trim().is_empty()) {
            return Err("No speech was found in this take".to_string());
        }
        let srt_path = source.with_extension("srt");
        let mut file =
            fs::File::create(&srt_path).map_err(|e| format!("Could not write subtitles: {e}"))?;
        file.write_all(build_srt(&segments).as_bytes())
            .map_err(|e| format!("Could not write subtitles: {e}"))?;
        Ok(srt_path)
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

/// The outcome is emitted as well as returned so a Review screen opened
/// mid-job still hears how it ended.
fn transcribe_and_report(
    app: &AppHandle,
    source: &Path,
    path: &str,
    settings: &Settings,
) -> Result<String, String> {
    let Some(_guard) = JobGuard::claim(path) else {
        return Err("This take is already being transcribed".to_string());
    };
    match run_job(app, source, path, settings) {
        Ok(srt) => {
            let srt = srt.to_string_lossy().to_string();
            let _ = app.emit(
                "transcription_finished",
                Finished {
                    path,
                    srt_path: &srt,
                },
            );
            Ok(srt)
        }
        Err(error) => {
            let _ = app.emit(
                "transcription_failed",
                Failed {
                    path,
                    error: &error,
                },
            );
            Err(error)
        }
    }
}

#[tauri::command(async)]
pub fn transcribe_take(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let source = take_in_library(&path, &state)?;
    let settings = state.settings()?;
    transcribe_and_report(&app, &source, &path, &settings)
}

/// Runs in the background so transcription never holds up saving the take.
#[tauri::command]
pub fn auto_transcribe(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let settings = state.settings()?;
    if !settings.srt_default {
        return Ok(false);
    }
    let source = take_in_library(&path, &state)?;
    if source.with_extension("srt").exists() || is_running(&path) {
        return Ok(false);
    }
    std::thread::spawn(move || {
        if let Err(e) = transcribe_and_report(&app, &source, &path, &settings) {
            eprintln!("automatic transcription failed: {e}");
        }
    });
    Ok(true)
}

#[tauri::command]
pub fn is_transcribing(path: String) -> bool {
    is_running(&path)
}

#[tauri::command]
pub fn read_subtitles(path: String, state: State<'_, AppState>) -> Result<Option<String>, String> {
    let srt = take_in_library(&path, &state)?.with_extension("srt");
    if !srt.exists() {
        return Ok(None);
    }
    let body = fs::read_to_string(&srt).map_err(|e| format!("Could not read subtitles: {e}"))?;
    Ok(Some(srt_to_vtt(&body)))
}

fn write_silence(path: &Path) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for _ in 0..spec.sample_rate {
        writer.write_sample(0i16).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

/// Any 2xx, even for silence, proves the endpoint, model and key work.
pub fn test_endpoint(endpoint: &Endpoint) -> Result<String, String> {
    let dir = scratch_dir()?;
    let audio = dir.join("silence.wav");
    let result = write_silence(&audio).and_then(|_| {
        post_audio(
            endpoint,
            &audio,
            AudioFormat::Wav.mime(),
            "json",
            TEST_TIMEOUT,
        )
    });
    let _ = fs::remove_dir_all(&dir);
    let (status, body) = result?;
    if (200..300).contains(&status) {
        Ok(format!("Connected to {} (HTTP {status})", endpoint.url))
    } else {
        Err(describe_failure(status, &body))
    }
}

/// Takes the settings being edited so they can be checked before saving.
#[tauri::command(async)]
pub fn test_transcription(settings: Settings) -> Result<String, String> {
    test_endpoint(&Endpoint::from_settings(&settings, load_api_key())?)
}

#[tauri::command(async)]
pub fn set_transcription_key(key: String) -> Result<(), String> {
    store_api_key(key)
}

#[tauri::command(async)]
pub fn has_transcription_key() -> bool {
    load_api_key().is_some_and(|k| !k.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;

    fn seg(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.to_string(),
        }
    }

    #[test]
    fn srt_is_built_from_segments() {
        let srt = build_srt(&[seg(0.0, 1.5, " Hello "), seg(61.25, 3725.0, "World")]);
        assert_eq!(
            srt,
            "1\n00:00:00,000 --> 00:00:01,500\nHello\n\n2\n00:01:01,250 --> 01:02:05,000\nWorld\n\n"
        );
    }

    #[test]
    fn empty_segments_are_skipped_and_numbering_stays_contiguous() {
        let srt = build_srt(&[seg(0.0, 1.0, "  "), seg(1.0, 2.0, "Kept")]);
        assert!(srt.starts_with("1\n00:00:01,000"), "{srt}");
    }

    #[test]
    fn srt_round_trips_through_the_parser() {
        let segments = vec![seg(0.5, 2.0, "One"), seg(2.0, 4.25, "Two\nlines")];
        assert_eq!(parse_srt(&build_srt(&segments)), segments);
    }

    #[test]
    fn parser_accepts_crlf_and_dot_milliseconds() {
        let parsed = parse_srt("1\r\n00:00:01.200 --> 00:00:02.000\r\nHi\r\n\r\n");
        assert_eq!(parsed, vec![seg(1.2, 2.0, "Hi")]);
    }

    #[test]
    fn verbose_json_segments_are_used() {
        let body = r#"{"text":"a b","segments":[{"start":0.0,"end":1.0,"text":"a"},{"start":1.0,"end":2.0,"text":"b"}]}"#;
        assert_eq!(
            segments_from_json(body, 9.0).unwrap(),
            vec![seg(0.0, 1.0, "a"), seg(1.0, 2.0, "b")]
        );
    }

    #[test]
    fn json_with_only_text_spans_the_chunk() {
        assert_eq!(
            segments_from_json(r#"{"text":"all of it"}"#, 12.0).unwrap(),
            vec![seg(0.0, 12.0, "all of it")]
        );
    }

    #[test]
    fn small_files_are_sent_whole() {
        assert_eq!(
            chunk_spans(600.0, 1_000_000, MAX_UPLOAD_BYTES),
            vec![(0.0, 600.0)]
        );
    }

    #[test]
    fn large_files_split_into_contiguous_chunks_under_the_limit() {
        let duration = 3.0 * 3600.0;
        let size = 60 * 1024 * 1024;
        let spans = chunk_spans(duration, size, MAX_UPLOAD_BYTES);
        assert_eq!(spans.len(), 3);
        let mut expected_start = 0.0;
        for (start, length) in &spans {
            assert!((start - expected_start).abs() < 1e-6);
            let bytes = size as f64 * length / duration;
            assert!(bytes <= MAX_UPLOAD_BYTES as f64, "{bytes}");
            expected_start = start + length;
        }
        assert!((expected_start - duration).abs() < 1e-6);
    }

    #[test]
    fn chunk_offsets_shift_segment_times() {
        let shifted = offset_segments(vec![seg(1.0, 2.5, "x")], 600.0);
        assert_eq!(shifted, vec![seg(601.0, 602.5, "x")]);
    }

    #[test]
    fn urls_follow_the_engine() {
        assert_eq!(
            transcription_url(WHISPER_CPP, "http://127.0.0.1:8080/"),
            "http://127.0.0.1:8080/inference"
        );
        assert_eq!(
            transcription_url("Speaches", "http://localhost:8000/v1"),
            "http://localhost:8000/v1/audio/transcriptions"
        );
        assert_eq!(
            transcription_url("OpenAI-compatible", "https://x/v1/audio/transcriptions"),
            "https://x/v1/audio/transcriptions"
        );
    }

    #[test]
    fn vtt_conversion_uses_dot_milliseconds() {
        let vtt = srt_to_vtt("1\n00:00:01,000 --> 00:00:02,500\nHi\n\n");
        assert_eq!(vtt, "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHi\n\n");
    }

    fn serve(replies: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut payload = vec![0u8; length];
                reader.read_exact(&mut payload).unwrap();
                head.push_str(&String::from_utf8_lossy(&payload));
                seen.push(head);
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
            seen
        });
        (url, handle)
    }

    fn audio_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("screenr-test-transcribe-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audio.wav");
        write_silence(&path).unwrap();
        path
    }

    fn endpoint(url: &str) -> Endpoint {
        Endpoint {
            url: transcription_url("Speaches", url),
            model: "whisper-1".to_string(),
            language: "en".to_string(),
            api_key: Some("secret".to_string()),
        }
    }

    #[test]
    fn requests_carry_the_openai_form_fields_and_key() {
        let (url, server) = serve(vec![(200, "1\n00:00:00,000 --> 00:00:01,000\nHello\n\n")]);
        let segments =
            transcribe_file(&endpoint(&url), &audio_file("shape"), "audio/wav", 1.0).unwrap();
        assert_eq!(segments, vec![seg(0.0, 1.0, "Hello")]);

        let request = &server.join().unwrap()[0];
        assert!(
            request.starts_with("POST /v1/audio/transcriptions "),
            "{request}"
        );
        assert!(
            request.contains("Authorization: Bearer secret")
                || request.contains("authorization: Bearer secret")
        );
        assert!(request
            .to_ascii_lowercase()
            .contains("content-type: multipart/form-data; boundary="));
        for field in [
            "\"file\"; filename=\"audio.wav\"",
            "name=\"model\"",
            "name=\"language\"",
            "name=\"response_format\"",
        ] {
            assert!(request.contains(field), "missing {field}");
        }
        assert!(
            request.contains("\r\n\r\nsrt\r\n"),
            "should ask for srt first"
        );
    }

    #[test]
    fn a_rejected_srt_request_falls_back_to_verbose_json() {
        let (url, server) = serve(vec![
            (400, r#"{"error":"response_format srt is not supported"}"#),
            (
                200,
                r#"{"text":"Hi","segments":[{"start":0.0,"end":0.8,"text":"Hi"}]}"#,
            ),
        ]);
        let segments =
            transcribe_file(&endpoint(&url), &audio_file("fallback"), "audio/wav", 1.0).unwrap();
        assert_eq!(segments, vec![seg(0.0, 0.8, "Hi")]);
        let seen = server.join().unwrap();
        assert!(seen[1].contains("\r\n\r\nverbose_json\r\n"));
    }

    #[test]
    fn auth_failures_are_reported_without_retrying() {
        let (url, server) = serve(vec![(401, "bad key")]);
        let error =
            transcribe_file(&endpoint(&url), &audio_file("auth"), "audio/wav", 1.0).unwrap_err();
        assert!(
            error.contains("401") && error.contains("bad key"),
            "{error}"
        );
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn connection_test_reports_success() {
        let (url, server) = serve(vec![(200, r#"{"text":""}"#)]);
        let message = test_endpoint(&endpoint(&url)).unwrap();
        assert!(message.contains("HTTP 200"), "{message}");
        assert!(server.join().unwrap()[0].contains("\r\n\r\njson\r\n"));
    }
}
