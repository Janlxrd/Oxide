use nuvio::player::Media;
use nuvio::subsync::{Spot, align, cues, listen, spots};
use std::path::Path;

fn film() -> Vec<(f64, f64)> {
    let mut at = 60.0;
    (0..400)
        .map(|i| {
            at += 3.0 + (i * 37 % 11) as f64 * 0.9;
            (at, at + 0.8 + (i * 13 % 7) as f64 * 0.3)
        })
        .collect()
}

fn hear(lines: &[(f64, f64)]) -> Vec<Spot> {
    let said = |t: f64| lines.iter().any(|c| t >= c.0 && t < c.1);
    let speech = |start: f64| (0..1200).map(|i| if said(start + i as f64 * 0.032) { 0.95 } else { 0.03 }).collect();
    spots(lines, 3300.0, 5, 40.0).into_iter().map(|start| Spot { start, speech: speech(start) }).collect()
}

#[test]
fn finds_a_shift_and_a_wrong_frame_rate() {
    let lines = film();
    let heard = hear(&lines);
    for (delay, speed) in [(0.0, 1.0), (2.3, 1.0), (-41.0, 1.0), (3.0, 25.0 / 23.976)] {
        let moved: Vec<_> = lines.iter().map(|c| ((c.0 - delay) / speed, (c.1 - delay) / speed)).collect();
        let fit = align(&moved, &heard).unwrap();
        assert!(fit.sure() && (fit.delay - delay).abs() < 0.1 && (fit.speed - speed).abs() < 1e-6, "{delay} {speed}: {fit:?}");
    }
}

#[test]
fn is_not_sure_about_other_subtitles() {
    let lines = film();
    let other: Vec<_> = lines.iter().rev().map(|c| (3400.0 - c.1, 3400.0 - c.0)).collect();
    assert!(!align(&other, &hear(&lines)).unwrap().sure());
    assert!(align(&[], &hear(&lines)).is_none());
}

#[test]
fn reads_subtitle_times() {
    assert_eq!(cues("1\r\n00:01:02,500 --> 00:01:04,000\r\nHi\r\n"), [(62.5, 64.0)]);
    assert_eq!(cues("WEBVTT\n\n01:02.500 --> 01:04.000 line:80%\nHi\n"), [(62.5, 64.0)]);
    assert_eq!(cues("Dialogue: 0,0:01:02.50,0:01:04.00,Default,,0,0,0,,Hi, you\n"), [(62.5, 64.0)]);
    assert!(cues("<html>not subtitles</html>").is_empty());
}

#[test]
fn listens_to_a_part_of_a_video() {
    let dir = std::env::temp_dir().join(format!("oxide-listen-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let video = dir.join("v.mkv");
    let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=440:d=20", "-ac", "6", "-c:a", "ac3"]).arg(&video).status().unwrap();
    assert!(ok.success());
    let dll = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime/libmpv-2.dll");
    let media = Media { url: video.to_string_lossy().into(), ..Media::default() };
    let spot = listen(&dll, &media, None, 10.0, 4.0, &dir.join("a.wav"), &|| false).unwrap();
    assert!((spot.speech.len() as i64 - 125).abs() <= 2, "{}", spot.speech.len());
    assert!(listen(&dll, &media, None, 10.0, 4.0, &dir.join("a.wav"), &|| true).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
