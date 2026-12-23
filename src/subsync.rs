use crate::player::{Media, Mpv};
use crate::voice::{CHUNK, RATE, Voice};
use anyhow::{Result, bail};
use std::path::Path;

const HOP: f64 = CHUNK as f64 / RATE as f64;
const REACH: f64 = 60.0;
const SPEEDS: [f64; 7] = [1.0, 24.0 / 23.976, 23.976 / 24.0, 25.0 / 23.976, 23.976 / 25.0, 25.0 / 24.0, 24.0 / 25.0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub delay: f64,
    pub speed: f64,
    pub score: f64,
    pub lead: f64,
}

impl Fit {
    pub fn sure(&self) -> bool {
        self.score >= 0.4 && self.lead >= 0.1
    }
}

pub struct Spot {
    pub start: f64,
    pub speech: Vec<f32>,
}

fn seconds(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut total = 0.0;
    for part in s.split(':') {
        total = total * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    Some(total)
}

pub fn lines(text: &str) -> Vec<(f64, String)> {
    let clean = |s: &str| {
        let (mut out, mut inside) = (String::new(), false);
        for c in s.replace("\\N", " ").replace("\\n", " ").chars() {
            match c {
                '<' | '{' => inside = true,
                '>' | '}' => inside = false,
                _ if !inside => out.push(c),
                _ => {}
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let mut out = vec![];
    let mut all = text.lines();
    while let Some(line) = all.next() {
        let found = if let Some((a, _)) = line.split_once("-->") {
            let said: Vec<&str> = all.by_ref().take_while(|l| !l.trim().is_empty()).collect();
            seconds(a).map(|a| (a, clean(&said.join(" "))))
        } else {
            let mut parts = line.strip_prefix("Dialogue:").unwrap_or_default().splitn(10, ',').skip(1);
            parts.next().and_then(seconds).zip(parts.nth(7).map(clean))
        };
        out.extend(found.filter(|f| !f.1.is_empty()));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

pub fn cues(text: &str) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = text
        .lines()
        .filter_map(|line| {
            let (a, b) = match line.split_once("-->") {
                Some((a, b)) => (a, b.split_whitespace().next()?),
                None => {
                    let mut parts = line.strip_prefix("Dialogue:")?.split(',').skip(1);
                    (parts.next()?, parts.next()?)
                }
            };
            Some((seconds(a)?, seconds(b)?)).filter(|(a, b)| b > a && b - a < 20.0)
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

pub fn spots(cues: &[(f64, f64)], duration: f64, count: usize, length: f64) -> Vec<f64> {
    let from = duration * 0.04;
    let share = (duration * 0.9 - from) / count as f64;
    if share < length {
        return (0..).map(|i| i as f64 * length).take_while(|t| t + length <= duration).take(count).collect();
    }
    (0..count)
        .map(|i| {
            let base = from + share * i as f64;
            let steps = ((share - length) / 5.0) as usize;
            let turns = |t: f64| cues.iter().filter(|c| c.0 > t && c.0 < t + length).count();
            (0..=steps).map(|n| base + n as f64 * 5.0).max_by_key(|t| turns(*t)).unwrap()
        })
        .collect()
}

pub fn speech(samples: &[f32]) -> Vec<f32> {
    let mut voice = Voice::new();
    samples.chunks_exact(CHUNK).map(|c| voice.hear(c)).collect()
}

fn score(cues: &[(f64, f64)], spots: &[Spot], delay: f64, speed: f64, step: usize) -> f64 {
    let (mut n, mut x, mut xx, mut y, mut xy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for spot in spots {
        let mut at = cues.partition_point(|c| c.1 * speed + delay < spot.start);
        for (i, v) in spot.speech.iter().enumerate().step_by(step) {
            let t = spot.start + i as f64 * HOP;
            while at < cues.len() && cues[at].1 * speed + delay < t {
                at += 1;
            }
            let on = at < cues.len() && cues[at].0 * speed + delay <= t;
            let v = *v as f64;
            n += 1.0;
            x += v;
            xx += v * v;
            if on {
                y += 1.0;
                xy += v;
            }
        }
    }
    let spread = (n * xx - x * x) * (n * y - y * y);
    if spread <= 0.0 { 0.0 } else { (n * xy - x * y) / spread.sqrt() }
}

pub fn align(cues: &[(f64, f64)], spots: &[Spot]) -> Option<Fit> {
    if cues.len() < 10 || spots.iter().map(|s| s.speech.len()).sum::<usize>() < 900 {
        return None;
    }
    let coarse = 0.1;
    let steps = (REACH / coarse) as i64;
    let mut best: Option<Fit> = None;
    for speed in SPEEDS {
        let all: Vec<(f64, f64)> = (-steps..=steps).map(|i| i as f64 * coarse).map(|d| (d, score(cues, spots, d, speed, 3))).collect();
        let top = *all.iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let other = all.iter().filter(|a| (a.0 - top.0).abs() > 2.5).map(|a| a.1).fold(0.0, f64::max);
        if best.is_none_or(|b| top.1 > b.score + 0.02) {
            best = Some(Fit { delay: top.0, speed, score: top.1, lead: top.1 - other });
        }
    }
    let mut fit = best?;
    let rise = |delay: f64| {
        let (mut sum, mut n) = (0.0, 0.0);
        for spot in spots {
            let last = spot.speech.len() as i64 - 16;
            for at in cues.iter().map(|c| ((c.0 * fit.speed + delay - spot.start) / HOP).round() as i64).filter(|at| (16..last).contains(at)) {
                let mean = |from: i64| spot.speech[from as usize..from as usize + 16].iter().sum::<f32>() as f64 / 16.0;
                sum += mean(at) - mean(at - 16);
                n += 1.0;
            }
        }
        if n < 8.0 { 0.0 } else { sum / n }
    };
    let near: Vec<(f64, f64)> = (-50..=50).map(|i| fit.delay + i as f64 * 0.02).map(|d| (d, rise(d))).collect();
    let top = near.iter().map(|a| a.1).fold(0.0, f64::max);
    if top > 0.2 {
        let (sum, n) = near.iter().filter(|a| a.1 > top * 0.95).fold((0.0, 0.0), |s, a| (s.0 + a.0, s.1 + 1.0));
        fit.delay = sum / n;
    }
    Some(fit)
}

pub fn wav(bytes: &[u8]) -> Option<Vec<f32>> {
    let channels = u16::from_le_bytes(bytes.get(22..24)?.try_into().ok()?) as usize;
    let data = bytes.windows(4).take(200).position(|w| w == b"data")? + 8;
    let values: Vec<f32> = bytes.get(data..)?.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    let mix = |f: &[f32]| if channels >= 6 { f[2] } else { f.iter().sum::<f32>() / channels as f32 };
    Some(values.chunks_exact(channels.max(1)).map(mix).collect())
}

pub fn listen(dll: &Path, media: &Media, track: Option<i64>, start: f64, length: f64, file: &Path, stop: &dyn Fn() -> bool) -> Result<Spot> {
    let (from, length, track, out) = (format!("{start:.3}"), format!("{length:.3}"), track.map_or("auto".into(), |t| t.to_string()), file.to_string_lossy());
    let options = [
        ("vo", "null"),
        ("sid", "no"),
        ("aid", track.as_str()),
        ("ao", "pcm"),
        ("ao-pcm-file", &out),
        ("audio-format", "s16"),
        ("audio-samplerate", "16000"),
        ("audio-channels", "stereo,5.1,7.1"),
        ("start", from.as_str()),
        ("length", length.as_str()),
        ("keep-open", "no"),
        ("demuxer-max-bytes", "8MiB"),
        ("demuxer-readahead-secs", "2"),
    ];
    let mpv = Mpv::open_with(dll, &options)?;
    let done = mpv.play_through(media, stop);
    drop(mpv);
    let bytes = std::fs::read(file);
    let _ = std::fs::remove_file(file);
    done?;
    let Some(samples) = wav(&bytes?) else { bail!("No sound in this video") };
    Ok(Spot { start, speech: speech(&samples) })
}
