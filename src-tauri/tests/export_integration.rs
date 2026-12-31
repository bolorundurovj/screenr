//! Integration tests that drive a real ffmpeg.
//!
//! Marked `#[ignore]` so a plain `cargo test` stays fast and works without the
//! binary present. Run them with:
//!
//! ```text
//! cargo test --test export_integration -- --ignored
//! ```

use ffmpeg_sidecar::command::FfmpegCommand;
use screenr_lib::audio::{AudioTrack, Source};
use screenr_lib::export;
use std::path::{Path, PathBuf};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("screenr-it-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// Synthesise a clip so the tests do not depend on a real recording.
fn make_clip(path: &Path, seconds: u32) -> bool {
    let ok = FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args([
            "-i",
            &format!("testsrc=size=320x240:rate=30:duration={seconds}"),
        ])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
        // Frequent keyframes keep the stream-copy trim close to the ask.
        .args(["-g", "15"])
        .arg(path.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|status| status.success())
        .unwrap_or(false);

    ok && path.exists()
}

/// Container duration in seconds, via ffprobe.
fn duration_of(path: &Path) -> f64 {
    let output = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration"])
        .args(["-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(path)
        .output()
        .expect("ffprobe should be available alongside ffmpeg");

    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0.0)
}

#[test]
#[ignore = "needs ffmpeg"]
fn trimming_produces_a_shorter_clip_beside_the_source() {
    let dir = scratch("trim");
    let source = dir.join("take.mp4");
    assert!(make_clip(&source, 6), "could not synthesise a clip");

    let out = export::trim_to_mp4(&source, 1.0, 4.0, Some(export::TrimMode::Fast))
        .expect("trim should succeed");

    assert!(out.exists(), "trimmed file was not written");
    assert_eq!(
        out.parent().unwrap(),
        dir,
        "export should sit beside the take"
    );

    let trimmed = duration_of(&out);
    assert!(
        (trimmed - 3.0).abs() < 1.0,
        "expected roughly 3s, got {trimmed}s"
    );
    assert!(trimmed < duration_of(&source));
}

#[test]
#[ignore = "needs ffmpeg"]
fn trimming_twice_does_not_overwrite_the_first_export() {
    let dir = scratch("trim-twice");
    let source = dir.join("take.mp4");
    assert!(make_clip(&source, 4), "could not synthesise a clip");

    let first = export::trim_to_mp4(&source, 0.0, 2.0, None).expect("first trim");
    let second = export::trim_to_mp4(&source, 0.0, 2.0, None).expect("second trim");

    assert_ne!(first, second);
    assert!(first.exists() && second.exists());
}

#[test]
#[ignore = "needs ffmpeg"]
fn gif_export_writes_a_real_gif() {
    let dir = scratch("gif");
    let source = dir.join("take.mp4");
    assert!(make_clip(&source, 3), "could not synthesise a clip");

    let out = export::render_gif(&source, 0.0, 2.0, Some(10), Some(160))
        .expect("gif export should succeed");

    assert_eq!(out.extension().unwrap(), "gif");
    let bytes = std::fs::read(&out).expect("gif should be readable");
    assert!(
        bytes.len() > 128,
        "gif looks empty at {} bytes",
        bytes.len()
    );
    assert_eq!(&bytes[..6], b"GIF89a", "missing GIF magic number");
}

#[test]
#[ignore = "needs ffmpeg"]
fn an_out_of_range_trim_fails_before_touching_ffmpeg() {
    let dir = scratch("trim-invalid");
    let source = dir.join("take.mp4");
    assert!(make_clip(&source, 2), "could not synthesise a clip");

    assert!(export::trim_to_mp4(&source, 5.0, 1.0, None).is_err());
    assert!(export::trim_to_mp4(&source, 1.0, 1.0, None).is_err());
}

#[test]
#[ignore = "needs ffmpeg"]
fn a_muxed_take_carries_an_audio_stream() {
    let dir = scratch("mux");
    let video = dir.join("take.mp4");
    let audio = dir.join("take.mic.wav");
    assert!(make_clip(&video, 3), "could not synthesise a clip");

    // A silent tone stands in for a microphone capture.
    let made_audio = FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args(["-i", "sine=frequency=440:duration=3"])
        .arg(audio.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(made_audio, "could not synthesise audio");

    let tracks = [AudioTrack {
        path: audio.clone(),
        source: Source::Microphone,
    }];
    screenr_lib::audio::mux_into_video(&video, &tracks, "mp4").expect("mux should succeed");

    let probe = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_type",
        ])
        .args(["-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(&video)
        .output()
        .expect("ffprobe");

    assert!(
        String::from_utf8_lossy(&probe.stdout).contains("audio"),
        "muxed file has no audio stream"
    );
}

fn make_tone(path: &Path, frequency: u32) -> bool {
    FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args(["-i", &format!("sine=frequency={frequency}:duration=3")])
        .arg(path.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
#[ignore = "needs ffmpeg"]
fn mic_and_system_sound_become_a_mix_and_two_labelled_tracks() {
    for format in ["mp4", "webm"] {
        let dir = scratch(&format!("mux-two-{format}"));
        let video = dir.join(format!("take.{format}"));
        let mic = dir.join("take.mic.wav");
        let system = dir.join("take.system.wav");
        let clip = dir.join("clip.mp4");
        assert!(make_clip(&clip, 3), "could not synthesise a clip");
        if format == "webm" {
            let converted = FfmpegCommand::new()
                .args(["-y", "-i"])
                .arg(clip.to_string_lossy().to_string())
                .args(["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "40"])
                .arg(video.to_string_lossy().to_string())
                .spawn()
                .and_then(|mut child| child.wait())
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(converted, "could not make a webm clip");
        } else {
            std::fs::copy(&clip, &video).expect("copy clip");
        }
        assert!(make_tone(&mic, 440), "could not synthesise mic audio");
        assert!(make_tone(&system, 880), "could not synthesise system audio");

        let tracks = [
            AudioTrack {
                path: mic,
                source: Source::Microphone,
            },
            AudioTrack {
                path: system,
                source: Source::System,
            },
        ];
        screenr_lib::audio::mux_into_video(&video, &tracks, format).expect("mux should succeed");

        // MP4 keeps a stream's title as its handler name.
        let tag = if format == "mp4" {
            "handler_name"
        } else {
            "title"
        };
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "a"])
            .args(["-show_entries", &format!("stream=index:stream_tags={tag}")])
            .args(["-of", "csv=p=0"])
            .arg(&video)
            .output()
            .expect("ffprobe");
        let listing = String::from_utf8_lossy(&probe.stdout);
        let titles: Vec<&str> = listing
            .lines()
            .filter_map(|line| line.split(',').nth(1))
            .collect();
        assert_eq!(
            titles,
            ["Mix", "Microphone", "System"],
            "{format}: {listing}"
        );
    }
}

#[test]
#[ignore = "needs ffmpeg"]
fn retiming_stretches_a_take_to_real_time() {
    use screenr_lib::capture;

    let dir = scratch("retime");
    let source = dir.join("take.mp4");
    // 60 frames written at 30fps: the container claims 2 seconds.
    assert!(make_clip(&source, 2), "could not synthesise a clip");
    let claimed = duration_of(&source);
    assert!((claimed - 2.0).abs() < 0.3, "fixture is {claimed}s");

    // The capture really took 6 seconds, so it must be stretched 3x.
    let scale = capture::retime_scale(60, 30, 6.0).expect("should need retiming");
    capture::retime_to_real_duration(&source.to_string_lossy(), scale).expect("retime");

    let corrected = duration_of(&source);
    assert!(
        (corrected - 6.0).abs() < 0.5,
        "expected about 6s after retiming, got {corrected}s"
    );
}

#[test]
#[ignore = "needs ffmpeg"]
fn retiming_a_webm_keeps_it_webm() {
    use screenr_lib::capture;

    let dir = scratch("retime-webm");
    let source = dir.join("take.webm");
    let made = FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args(["-i", "testsrc=size=320x240:rate=30:duration=2"])
        .args([
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(source.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|status| status.success())
        .unwrap_or(false);
    assert!(made && source.exists(), "could not synthesise a webm");
    let before = duration_of(&source);

    capture::retime_to_real_duration(&source.to_string_lossy(), 2.0).expect("retime");

    let format = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=format_name"])
        .args(["-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(&source)
        .output()
        .expect("ffprobe");
    assert_eq!(
        String::from_utf8_lossy(&format.stdout).trim(),
        "matroska,webm"
    );

    let after = duration_of(&source);
    assert!(
        (after - before * 2.0).abs() < 0.5,
        "expected roughly {}s, got {after}s",
        before * 2.0
    );
    assert!(!dir.join("take.retimed.webm").exists());
}

fn probe(path: &Path, select: Option<&str>, entry: &str) -> String {
    let mut command = std::process::Command::new("ffprobe");
    command.args(["-v", "error"]);
    if let Some(select) = select {
        command.args(["-select_streams", select]);
    }
    let output = command
        .args(["-show_entries", entry])
        .args(["-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(path)
        .output()
        .expect("ffprobe");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn make_clip_with_audio(path: &Path, seconds: u32, video: &[&str], audio: &str) -> bool {
    let ok = FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args([
            "-i",
            &format!("testsrc=size=320x240:rate=30:duration={seconds}"),
        ])
        .args(["-f", "lavfi"])
        .args(["-i", &format!("sine=frequency=440:duration={seconds}")])
        .args(video)
        .args(["-pix_fmt", "yuv420p", "-g", "15", "-c:a", audio])
        .arg(path.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|status| status.success())
        .unwrap_or(false);

    ok && path.exists()
}

fn assert_playable_mp4(out: &Path) {
    assert_eq!(out.extension().unwrap(), "mp4");
    assert!(
        probe(out, None, "format=format_name").contains("mp4"),
        "{} is not an MP4 container",
        out.display()
    );
    assert_eq!(probe(out, Some("v:0"), "stream=codec_name"), "h264");
    assert_eq!(probe(out, Some("a:0"), "stream=codec_name"), "aac");
}

#[test]
#[ignore = "needs ffmpeg"]
fn precise_trim_cuts_on_the_exact_frame() {
    let dir = scratch("trim-precise");
    let source = dir.join("take.mp4");
    // One keyframe for the whole clip, so a stream copy could not land on 1.3s.
    let made = FfmpegCommand::new()
        .args(["-y", "-f", "lavfi"])
        .args(["-i", "testsrc=size=320x240:rate=30:duration=6"])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "300"])
        .arg(source.to_string_lossy().to_string())
        .spawn()
        .and_then(|mut child| child.wait())
        .map(|status| status.success())
        .unwrap_or(false);
    assert!(made, "could not synthesise a clip");

    let out = export::trim_to_mp4(&source, 1.3, 2.8, Some(export::TrimMode::Precise))
        .expect("precise trim");

    let trimmed = duration_of(&out);
    assert!(
        (trimmed - 1.5).abs() < 0.15,
        "expected about 1.5s, got {trimmed}s"
    );
}

#[test]
#[ignore = "needs ffmpeg"]
fn trimming_an_mp4_writes_an_mp4() {
    let dir = scratch("trim-mp4-format");
    let source = dir.join("take.mp4");
    assert!(
        make_clip_with_audio(&source, 3, &["-c:v", "libx264"], "aac"),
        "could not synthesise an mp4"
    );

    let out = export::trim_to_mp4(&source, 0.5, 2.5, Some(export::TrimMode::Fast)).expect("trim");

    assert_eq!(out.file_name().unwrap(), "take-trimmed.mp4");
    assert_playable_mp4(&out);
}

#[test]
#[ignore = "needs ffmpeg"]
fn trimming_an_mkv_writes_an_mp4() {
    let dir = scratch("trim-mkv-format");
    let source = dir.join("take.mkv");
    assert!(
        make_clip_with_audio(&source, 3, &["-c:v", "libx264"], "aac"),
        "could not synthesise an mkv"
    );

    let out = export::trim_to_mp4(&source, 0.5, 2.5, Some(export::TrimMode::Fast)).expect("trim");

    assert_playable_mp4(&out);
}

#[test]
#[ignore = "needs ffmpeg"]
fn trimming_a_webm_reencodes_to_an_mp4() {
    let dir = scratch("trim-webm-format");
    let source = dir.join("take.webm");
    assert!(
        make_clip_with_audio(
            &source,
            3,
            &[
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8"
            ],
            "libopus",
        ),
        "could not synthesise a webm"
    );

    let out = export::trim_to_mp4(&source, 0.5, 2.5, Some(export::TrimMode::Fast)).expect("trim");

    assert_playable_mp4(&out);
    let trimmed = duration_of(&out);
    assert!(
        (trimmed - 2.0).abs() < 0.3,
        "expected about 2s, got {trimmed}s"
    );
}

#[test]
#[ignore = "needs ffmpeg"]
fn converting_an_mkv_keeps_the_whole_take() {
    let dir = scratch("convert-mkv");
    let source = dir.join("take.mkv");
    assert!(
        make_clip_with_audio(&source, 3, &["-c:v", "libx264"], "aac"),
        "could not synthesise an mkv"
    );

    let out = export::convert_file_to_mp4(&source).expect("convert");

    assert_eq!(out.file_name().unwrap(), "take.mp4");
    assert_playable_mp4(&out);
    assert!((duration_of(&out) - duration_of(&source)).abs() < 0.2);
    assert!(source.exists(), "the original take should be kept");
}
