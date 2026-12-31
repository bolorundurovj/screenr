use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use ffmpeg_sidecar::command::FfmpegCommand;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Writer = Arc<Mutex<Option<Track>>>;

struct Track {
    wav: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    samples: u64,
    pacing: Option<Pacing>,
}

impl Track {
    fn new(wav: hound::WavWriter<std::io::BufWriter<std::fs::File>>) -> Self {
        Self {
            wav,
            samples: 0,
            pacing: None,
        }
    }

    fn write(&mut self, sample: i16) {
        if self.wav.write_sample(sample).is_ok() {
            self.samples += 1;
        }
    }

    fn pad_to(&mut self, target: u64) {
        while self.samples < target {
            self.write(0);
        }
    }

    /// The tolerance keeps normal buffering latency from triggering padding.
    fn catch_up(&mut self, now: Instant, tolerance: Duration) {
        let Some(pacing) = self.pacing.as_ref() else {
            return;
        };
        let expected = pacing.expected_samples(now);
        if expected > self.samples + pacing.samples_for(tolerance) {
            self.pad_to(expected);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Clock {
    active: Duration,
    running_since: Option<Instant>,
}

impl Clock {
    fn started(now: Instant, paused: bool) -> Self {
        Self {
            active: Duration::ZERO,
            running_since: (!paused).then_some(now),
        }
    }

    fn observe(&mut self, paused: bool, now: Instant) {
        match (paused, self.running_since) {
            (true, Some(since)) => {
                self.active += now.saturating_duration_since(since);
                self.running_since = None;
            }
            (false, None) => self.running_since = Some(now),
            _ => {}
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        self.active
            + self
                .running_since
                .map(|since| now.saturating_duration_since(since))
                .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug)]
struct Pacing {
    clock: Clock,
    rate: u32,
    channels: u16,
}

impl Pacing {
    fn samples_for(&self, duration: Duration) -> u64 {
        (duration.as_secs_f64() * self.rate as f64) as u64 * self.channels as u64
    }

    fn expected_samples(&self, now: Instant) -> u64 {
        self.samples_for(self.clock.elapsed(now))
    }
}

/// WASAPI loopback delivers nothing while no sound is playing, so the system
/// track is padded with silence to stay level with the video.
const LOOPBACK_POLL: Duration = Duration::from_millis(50);
const LOOPBACK_TOLERANCE: Duration = Duration::from_millis(250);

/// cpal's `Stream` is `!Send`, so it is built, played and dropped entirely
/// inside one thread; the handle talks to it over channels.
pub struct MicRecording {
    path: PathBuf,
    stop: Sender<()>,
    finished: Receiver<Result<(), String>>,
}

impl MicRecording {
    /// Stop capturing and finalise the WAV header.
    ///
    /// Returns the path only if samples were actually written, so a mic that
    /// produced nothing does not add a silent track.
    pub fn finish(self) -> Option<PathBuf> {
        let _ = self.stop.send(());

        match self.finished.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!("microphone capture failed: {e}");
                return None;
            }
            Err(_) => {
                eprintln!("microphone thread did not stop in time");
                return None;
            }
        }

        match std::fs::metadata(&self.path) {
            // A bare WAV header is 44 bytes; anything at or below that is silence.
            Ok(meta) if meta.len() > 44 => Some(self.path),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Microphone,
    System,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Microphone => "Microphone",
            Source::System => "System",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Source::Microphone => "microphone",
            Source::System => "system sound",
        }
    }
}

/// macOS needs ScreenCaptureKit audio, which is not wired up yet.
pub const SYSTEM_AUDIO_SUPPORTED: bool = cfg!(any(target_os = "windows", target_os = "linux"));

#[tauri::command]
pub fn system_audio_supported() -> bool {
    SYSTEM_AUDIO_SUPPORTED
}

/// Begin capturing the default input device to `path` as 16-bit WAV.
///
/// Samples that arrive while `paused` is set are dropped, so the track stays
/// in step with the video, which also skips paused time.
pub fn start(path: PathBuf, paused: Arc<AtomicBool>) -> Result<MicRecording, String> {
    spawn_capture(path, paused, Source::Microphone)
}

pub fn start_system(path: PathBuf, paused: Arc<AtomicBool>) -> Result<MicRecording, String> {
    if !SYSTEM_AUDIO_SUPPORTED {
        return Err("System sound capture is not available on this platform yet".to_string());
    }
    spawn_capture(path, paused, Source::System)
}

fn spawn_capture(
    path: PathBuf,
    paused: Arc<AtomicBool>,
    source: Source,
) -> Result<MicRecording, String> {
    let (stop, stop_rx) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let (ready, ready_rx) = mpsc::channel();

    let target = path.clone();
    std::thread::spawn(move || {
        let result = match source {
            Source::System if cfg!(target_os = "linux") => {
                capture_monitor(target, paused, stop_rx, ready)
            }
            _ => capture(target, paused, stop_rx, ready, source),
        };
        let _ = done.send(result);
    });

    // Surface a missing or busy device now rather than after the take.
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(MicRecording {
            path,
            stop,
            finished,
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(format!("The {} did not start in time", source.noun())),
    }
}

fn capture(
    path: PathBuf,
    paused: Arc<AtomicBool>,
    stop: Receiver<()>,
    ready: Sender<Result<(), String>>,
    source: Source,
) -> Result<(), String> {
    let noun = source.noun();
    let host = cpal::default_host();
    // On the WASAPI host an input stream built on an output device is a
    // loopback capture of everything that device plays.
    let device = match source {
        Source::Microphone => host.default_input_device(),
        Source::System => host.default_output_device(),
    };
    let device = match device {
        Some(device) => device,
        None => {
            let missing = match source {
                Source::Microphone => "No microphone found",
                Source::System => "No audio output device found",
            };
            let _ = ready.send(Err(missing.to_string()));
            return Ok(());
        }
    };

    let config = match source {
        Source::Microphone => device.default_input_config(),
        Source::System => device.default_output_config(),
    };
    let config = match config {
        Ok(config) => config,
        Err(e) => {
            let _ = ready.send(Err(format!("{} unavailable: {e}", capitalise(noun))));
            return Ok(());
        }
    };

    let spec = hound::WavSpec {
        channels: config.channels(),
        sample_rate: config.sample_rate().0,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let writer: Writer = match hound::WavWriter::create(&path, spec) {
        Ok(w) => Arc::new(Mutex::new(Some(Track::new(w)))),
        Err(e) => {
            let _ = ready.send(Err(format!("Cannot write {noun} track: {e}")));
            return Ok(());
        }
    };

    let paced = source == Source::System;
    if paced {
        if let Ok(mut guard) = writer.lock() {
            if let Some(track) = guard.as_mut() {
                track.pacing = Some(Pacing {
                    clock: Clock::started(Instant::now(), paused.load(Ordering::SeqCst)),
                    rate: spec.sample_rate,
                    channels: spec.channels,
                });
            }
        }
    }

    let on_error = move |e| eprintln!("{noun} stream error: {e}");
    let stream_config = config.clone().into();
    let gate = paused.clone();

    // Everything is normalised to i16 so the WAV is uniform whatever the
    // device hands us.
    let sink = writer.clone();
    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &stream_config,
            move |data: &[f32], _: &_| {
                if !should_write(&paused) {
                    return;
                }
                write_samples(
                    &sink,
                    data.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
                )
            },
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &stream_config,
            move |data: &[i16], _: &_| {
                if should_write(&paused) {
                    write_samples(&sink, data.iter().copied())
                }
            },
            on_error,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            &stream_config,
            move |data: &[u16], _: &_| {
                if should_write(&paused) {
                    write_samples(&sink, data.iter().map(|s| (*s as i32 - 32768) as i16))
                }
            },
            on_error,
            None,
        ),
        other => {
            let _ = ready.send(Err(format!("Unsupported {noun} format: {other:?}")));
            return Ok(());
        }
    };

    let stream = match stream {
        Ok(stream) => stream,
        Err(e) => {
            let _ = ready.send(Err(format!("Could not open the {noun}: {e}")));
            return Ok(());
        }
    };

    if let Err(e) = stream.play() {
        let _ = ready.send(Err(format!("Could not start the {noun}: {e}")));
        return Ok(());
    }

    let _ = ready.send(Ok(()));
    if paced {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(LOOPBACK_POLL) {
            pace(&writer, &gate, LOOPBACK_TOLERANCE);
        }
    } else {
        let _ = stop.recv();
    }

    drop(stream);
    let mut guard = writer
        .lock()
        .map_err(|_| format!("{} writer poisoned", capitalise(noun)))?;
    if let Some(mut track) = guard.take() {
        // Silence at the end still counts, or the shorter track would cut
        // the take when it is merged.
        if track.pacing.is_some() {
            track.catch_up(Instant::now(), Duration::ZERO);
        }
        track.wav.finalize().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Fixed so the WAV header can be written before the first sample arrives.
const MONITOR_RATE: u32 = 48_000;
const MONITOR_CHANNELS: u16 = 2;

/// `parec` goes first because it starts delivering about 0.1s sooner than
/// ffmpeg's pulse input, so the track lines up more closely with the video.
fn monitor_commands() -> Vec<Command> {
    let rate = MONITOR_RATE.to_string();
    let channels = MONITOR_CHANNELS.to_string();

    let mut ffmpeg = Command::new(ffmpeg_sidecar::paths::ffmpeg_path());
    ffmpeg.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "pulse",
        "-i",
        "@DEFAULT_MONITOR@",
        "-f",
        "s16le",
        "-ac",
        &channels,
        "-ar",
        &rate,
        "pipe:1",
    ]);

    let mut parec = Command::new("parec");
    parec.args([
        "--raw",
        "-d",
        "@DEFAULT_MONITOR@",
        "--format=s16le",
        &format!("--rate={rate}"),
        &format!("--channels={channels}"),
    ]);

    vec![parec, ffmpeg]
}

/// A reader that exits within the grace period has no PulseAudio support or
/// no server, so the next one is tried.
fn spawn_monitor_reader() -> Option<Child> {
    for mut command in monitor_commands() {
        let Ok(mut child) = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        std::thread::sleep(Duration::from_millis(300));
        match child.try_wait() {
            Ok(None) => return Some(child),
            _ => {
                let _ = child.wait();
            }
        }
    }
    None
}

fn capture_monitor(
    path: PathBuf,
    paused: Arc<AtomicBool>,
    stop: Receiver<()>,
    ready: Sender<Result<(), String>>,
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: MONITOR_CHANNELS,
        sample_rate: MONITOR_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let writer: Writer = match hound::WavWriter::create(&path, spec) {
        Ok(w) => Arc::new(Mutex::new(Some(Track::new(w)))),
        Err(e) => {
            let _ = ready.send(Err(format!("Cannot write system sound track: {e}")));
            return Ok(());
        }
    };

    let Some(mut child) = spawn_monitor_reader() else {
        let _ = ready.send(Err(
            "System sound needs PulseAudio or PipeWire with its Pulse server".to_string(),
        ));
        return Ok(());
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = ready.send(Err("Could not read the system sound monitor".to_string()));
        return Ok(());
    };

    let sink = writer.clone();
    let reader = std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        let mut carry = Vec::new();
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Paused audio is still drained so the pipe never blocks the
                    // reader, but it is not written.
                    let samples = take_samples(&mut carry, &buffer[..n]);
                    if should_write(&paused) {
                        write_samples(&sink, samples.into_iter());
                    }
                }
            }
        }
    });

    let _ = ready.send(Ok(()));
    let _ = stop.recv();

    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();

    if let Some(track) = writer
        .lock()
        .map_err(|_| "System sound writer poisoned".to_string())?
        .take()
    {
        track.wav.finalize().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A pipe read can end mid-sample, so an odd trailing byte waits in `carry`.
fn take_samples(carry: &mut Vec<u8>, chunk: &[u8]) -> Vec<i16> {
    carry.extend_from_slice(chunk);
    let whole = carry.len() / 2 * 2;
    let samples = carry[..whole]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    carry.drain(..whole);
    samples
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn should_write(paused: &AtomicBool) -> bool {
    !paused.load(Ordering::SeqCst)
}

fn write_samples(writer: &Writer, samples: impl Iterator<Item = i16>) {
    let Ok(mut guard) = writer.lock() else {
        return;
    };
    let Some(track) = guard.as_mut() else {
        return;
    };
    if let Some(pacing) = track.pacing.as_mut() {
        // Arriving data means the take is running; fill any silent gap so
        // these samples land at the right moment.
        let now = Instant::now();
        pacing.clock.observe(false, now);
        let incoming = samples.size_hint().0 as u64;
        let target = pacing.expected_samples(now).saturating_sub(incoming);
        if target > track.samples + pacing.samples_for(LOOPBACK_POLL) {
            track.pad_to(target);
        }
    }
    for sample in samples {
        track.write(sample);
    }
}

fn pace(writer: &Writer, paused: &AtomicBool, tolerance: Duration) {
    let Ok(mut guard) = writer.lock() else {
        return;
    };
    let Some(track) = guard.as_mut() else {
        return;
    };
    let now = Instant::now();
    let is_paused = !should_write(paused);
    if let Some(pacing) = track.pacing.as_mut() {
        pacing.clock.observe(is_paused, now);
    }
    if !is_paused {
        track.catch_up(now, tolerance);
    }
}

/// Audio codec for a container. WebM takes Opus rather than AAC.
fn audio_codec_for(format: &str) -> &'static str {
    match format {
        "webm" => "libopus",
        _ => "aac",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioTrack {
    pub path: PathBuf,
    pub source: Source,
}

/// With several tracks the mix is the default stream, for players, and each
/// source also gets its own titled stream, for editors.
fn mux_args(video: &Path, tracks: &[AudioTrack], format: &str, merged: &Path) -> Vec<String> {
    let mut args = vec!["-y".to_string(), "-i".to_string(), path_arg(video)];
    for track in tracks {
        args.push("-i".to_string());
        args.push(path_arg(&track.path));
    }

    let mut titles: Vec<&str> = Vec::new();
    if tracks.len() > 1 {
        let inputs: String = (1..=tracks.len()).map(|i| format!("[{i}:a]")).collect();
        args.push("-filter_complex".to_string());
        args.push(format!(
            "{inputs}amix=inputs={}:duration=longest:normalize=0[mix]",
            tracks.len()
        ));
        args.extend(["-map", "0:v", "-map", "[mix]"].map(String::from));
        titles.push("Mix");
    } else {
        args.extend(["-map", "0:v"].map(String::from));
    }
    for (i, track) in tracks.iter().enumerate() {
        args.push("-map".to_string());
        args.push(format!("{}:a", i + 1));
        titles.push(track.source.label());
    }

    args.extend(
        [
            "-c:v",
            "copy",
            "-c:a",
            audio_codec_for(format),
            "-b:a",
            "160k",
        ]
        .map(String::from),
    );
    for (i, title) in titles.iter().enumerate() {
        args.push(format!("-metadata:s:a:{i}"));
        args.push(format!("title={title}"));
        args.push(format!("-metadata:s:a:{i}"));
        args.push(format!("handler_name={title}"));
        args.push(format!("-disposition:a:{i}"));
        args.push(if i == 0 { "default" } else { "0" }.to_string());
    }

    // The tracks start together; end with whichever finishes first so a
    // trailing partial buffer cannot extend the take.
    args.push("-shortest".to_string());
    args.push(path_arg(merged));
    args
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

/// Video is stream-copied so this costs no quality and little time; only the
/// audio is encoded.
pub fn mux_into_video(video: &Path, tracks: &[AudioTrack], format: &str) -> Result<(), String> {
    if tracks.is_empty() {
        return Ok(());
    }

    let extension = video
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_else(|| "mp4".to_string());
    let merged = video.with_extension(format!("muxed.{extension}"));

    let mut command = FfmpegCommand::new();
    command.args(mux_args(video, tracks, format, &merged));

    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        let _ = std::fs::remove_file(&merged);
        return Err("ffmpeg could not merge the audio tracks".to_string());
    }

    std::fs::rename(&merged, video).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webm_uses_opus_and_everything_else_aac() {
        assert_eq!(audio_codec_for("webm"), "libopus");
        assert_eq!(audio_codec_for("mp4"), "aac");
        assert_eq!(audio_codec_for("mkv"), "aac");
    }

    fn track(path: &str, source: Source) -> AudioTrack {
        AudioTrack {
            path: PathBuf::from(path),
            source,
        }
    }

    fn position(args: &[String], value: &str) -> usize {
        args.iter()
            .position(|a| a == value)
            .unwrap_or_else(|| panic!("{value} missing from {args:?}"))
    }

    #[test]
    fn a_single_track_is_mapped_without_a_mix() {
        let args = mux_args(
            Path::new("take.mp4"),
            &[track("take.mic.wav", Source::Microphone)],
            "mp4",
            Path::new("take.muxed.mp4"),
        );
        assert!(!args.iter().any(|a| a == "-filter_complex"), "{args:?}");
        assert!(args.iter().any(|a| a == "1:a"));
        assert!(args.iter().any(|a| a == "title=Microphone"));
        assert_eq!(args.last().map(String::as_str), Some("take.muxed.mp4"));
    }

    #[test]
    fn two_tracks_get_a_default_mix_then_each_source() {
        let args = mux_args(
            Path::new("take.webm"),
            &[
                track("take.mic.wav", Source::Microphone),
                track("take.system.wav", Source::System),
            ],
            "webm",
            Path::new("take.muxed.webm"),
        );

        let filter = &args[position(&args, "-filter_complex") + 1];
        assert!(filter.starts_with("[1:a][2:a]amix=inputs=2"), "{filter}");
        assert!(filter.ends_with("[mix]"), "{filter}");

        let mix = position(&args, "[mix]");
        let mic = position(&args, "1:a");
        let system = position(&args, "2:a");
        assert!(mix < mic && mic < system, "{args:?}");

        let titles: Vec<&String> = args.iter().filter(|a| a.starts_with("title=")).collect();
        assert_eq!(titles, ["title=Mix", "title=Microphone", "title=System"]);

        let default = position(&args, "-disposition:a:0");
        assert_eq!(args[default + 1], "default");
        assert_eq!(args[position(&args, "-disposition:a:1") + 1], "0");
        assert_eq!(args[position(&args, "-disposition:a:2") + 1], "0");
        assert_eq!(args[position(&args, "-c:a") + 1], "libopus");
    }

    #[test]
    fn no_tracks_leaves_the_video_untouched() {
        let missing = Path::new("does-not-exist.mp4");
        assert!(mux_into_video(missing, &[], "mp4").is_ok());
    }

    #[test]
    fn monitor_bytes_become_samples_across_chunk_boundaries() {
        let mut carry = Vec::new();
        assert_eq!(take_samples(&mut carry, &[0x01, 0x00, 0xff]), vec![1]);
        assert_eq!(carry, vec![0xff]);
        assert_eq!(take_samples(&mut carry, &[0x7f]), vec![i16::MAX]);
        assert!(carry.is_empty());
        assert_eq!(take_samples(&mut carry, &[0x00, 0x80]), vec![i16::MIN]);
    }

    #[test]
    fn sources_are_labelled_for_editors() {
        assert_eq!(Source::Microphone.label(), "Microphone");
        assert_eq!(Source::System.label(), "System");
        assert_eq!(capitalise(Source::System.noun()), "System sound");
    }

    #[test]
    fn system_audio_support_matches_the_platform() {
        assert_eq!(
            system_audio_supported(),
            cfg!(any(target_os = "windows", target_os = "linux"))
        );
    }

    #[test]
    #[ignore = "needs an audio output device"]
    fn system_audio_records_a_track_as_long_as_the_take() {
        let dir = std::env::temp_dir().join("screenr-test-system-live");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paused = Arc::new(AtomicBool::new(false));
        let recording = start_system(dir.join("system.wav"), paused).expect("start");
        std::thread::sleep(Duration::from_millis(1500));
        let path = recording.finish().expect("a track");
        let reader = hound::WavReader::open(path).unwrap();
        let seconds = reader.duration() as f64 / reader.spec().sample_rate as f64;
        assert!(seconds >= 1.3, "track is only {seconds}s");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_audio_refuses_to_start_on_macos() {
        let paused = Arc::new(AtomicBool::new(false));
        let path = std::env::temp_dir().join("screenr-test-system.wav");
        assert!(start_system(path, paused).is_err());
    }

    #[test]
    fn the_clock_leaves_out_paused_time() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = Clock::started(start, false);
        clock.observe(true, at(1000));
        assert_eq!(clock.elapsed(at(3000)), Duration::from_millis(1000));
        clock.observe(false, at(3000));
        assert_eq!(clock.elapsed(at(3500)), Duration::from_millis(1500));
    }

    #[test]
    fn a_clock_started_while_paused_waits_for_resume() {
        let start = Instant::now();
        let mut clock = Clock::started(start, true);
        assert_eq!(
            clock.elapsed(start + Duration::from_secs(2)),
            Duration::ZERO
        );
        clock.observe(false, start + Duration::from_secs(2));
        assert_eq!(
            clock.elapsed(start + Duration::from_secs(3)),
            Duration::from_secs(1)
        );
    }

    fn paced_track(name: &str, start: Instant) -> Track {
        let dir = std::env::temp_dir().join(format!("screenr-test-pacing-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 1000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut track = Track::new(hound::WavWriter::create(dir.join("t.wav"), spec).unwrap());
        track.pacing = Some(Pacing {
            clock: Clock::started(start, false),
            rate: 1000,
            channels: 2,
        });
        track
    }

    #[test]
    fn a_silent_loopback_is_padded_once_it_falls_behind() {
        let start = Instant::now();
        let mut track = paced_track("behind", start);

        track.catch_up(start + Duration::from_millis(200), LOOPBACK_TOLERANCE);
        assert_eq!(track.samples, 0, "within tolerance, nothing is padded");

        track.catch_up(start + Duration::from_millis(1000), LOOPBACK_TOLERANCE);
        assert_eq!(track.samples, 2000, "one second of stereo at 1 kHz");
    }

    #[test]
    fn padding_at_the_end_ignores_the_tolerance() {
        let start = Instant::now();
        let mut track = paced_track("end", start);
        track.catch_up(start + Duration::from_millis(100), Duration::ZERO);
        assert_eq!(track.samples, 200);
    }

    #[test]
    fn samples_are_written_only_while_not_paused() {
        let paused = AtomicBool::new(false);
        assert!(should_write(&paused));
        paused.store(true, Ordering::SeqCst);
        assert!(!should_write(&paused));
        paused.store(false, Ordering::SeqCst);
        assert!(should_write(&paused));
    }

    #[test]
    fn a_wav_with_only_a_header_counts_as_silence() {
        let dir = std::env::temp_dir().join("screenr-test-mic-empty");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mic.wav");
        std::fs::write(&path, vec![0u8; 44]).unwrap();

        let (stop, stop_rx) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        drop(stop_rx);
        done.send(Ok(())).unwrap();

        let recording = MicRecording {
            path: path.clone(),
            stop,
            finished,
        };
        assert!(recording.finish().is_none());
    }

    #[test]
    fn a_wav_with_samples_is_kept() {
        let dir = std::env::temp_dir().join("screenr-test-mic-samples");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mic.wav");
        std::fs::write(&path, vec![0u8; 4096]).unwrap();

        let (stop, stop_rx) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        drop(stop_rx);
        done.send(Ok(())).unwrap();

        let recording = MicRecording {
            path: path.clone(),
            stop,
            finished,
        };
        assert_eq!(recording.finish(), Some(path));
    }
}
