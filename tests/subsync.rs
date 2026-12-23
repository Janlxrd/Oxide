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

#[test]
fn only_downloads_the_part_it_listens_to() {
    use std::io::{Read, Write};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let dir = std::env::temp_dir().join(format!("oxide-part-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let video = dir.join("v.mkv");
    let inputs = ["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=128x128:r=25:d=60", "-f", "lavfi", "-i", "sine=440:d=60"];
    let ok = std::process::Command::new("ffmpeg").args(inputs).args(["-c:v", "rawvideo", "-pix_fmt", "yuv420p", "-c:a", "aac"]).arg(&video).status().unwrap();
    assert!(ok.success());
    let film = Arc::new(std::fs::read(&video).unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v.mkv", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let (data, count) = (film.clone(), sent.clone());
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (data, count) = (data.clone(), count.clone());
            std::thread::spawn(move || {
                let mut head = [0; 4096];
                let n = socket.read(&mut head).unwrap_or(0);
                let head = String::from_utf8_lossy(&head[..n]).to_lowercase();
                let from: usize = head.split("range: bytes=").nth(1).and_then(|r| r.split('-').next()).and_then(|r| r.parse().ok()).unwrap_or(0);
                let (all, last) = (data.len(), data.len() - 1);
                let _ = write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{last}/{all}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", all - from);
                for part in data[from..].chunks(65536) {
                    if socket.write_all(part).is_err() {
                        break;
                    }
                    count.fetch_add(part.len(), Ordering::Relaxed);
                }
            });
        }
    });
    let dll = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime/libmpv-2.dll");
    let media = Media { url, ..Media::default() };
    let began = std::time::Instant::now();
    let spot = listen(&dll, &media, None, 50.0, 6.0, &dir.join("a.wav"), &|| false).unwrap();
    let (took, sent) = (began.elapsed().as_secs_f64(), sent.load(Ordering::Relaxed));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!((spot.speech.len() as i64 - 187).abs() <= 2, "{}", spot.speech.len());
    assert!(sent < film.len() / 2, "read {sent} of {} in {took}", film.len());
}

#[test]
fn lines_are_read_without_tags() {
    let srt = "1\r\n00:00:05,500 --> 00:00:07,000\r\n<i>Hello</i>\r\nthere\r\n\r\n2\r\n00:00:01,000 --> 00:00:02,000\r\n<b></b>\r\n";
    assert_eq!(nuvio::subsync::lines(srt), [(5.5, "Hello there".to_string())]);
    let ass = "Dialogue: 0,0:01:02.50,0:01:04.00,Default,,0,0,0,,{\\an8}Wait, what?\\NNo.";
    assert_eq!(nuvio::subsync::lines(ass), [(62.5, "Wait, what? No.".to_string())]);
    assert!(nuvio::subsync::lines("Dialogue: 0").is_empty());
}
