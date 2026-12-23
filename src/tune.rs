use serde_json::Value;
use std::collections::HashMap;

type Options = &'static [(&'static str, &'static [(&'static str, &'static str)])];

pub struct Tune {
    pub key: &'static str,
    pub panel: i32,
    pub title: &'static str,
    pub start: usize,
    pub options: Options,
}

const fn tune(key: &'static str, panel: i32, title: &'static str, start: usize, options: Options) -> Tune {
    Tune { key, panel, title, start, options }
}

pub const TUNES: &[Tune] = &[
    tune("sub-color", 1, "Color", 0, &[("White", &[("sub-color", "#FFFFFF")]), ("Gray", &[("sub-color", "#BFBFBF")]), ("Yellow", &[("sub-color", "#FFE14D")]), ("Cyan", &[("sub-color", "#6FE3FF")]), ("Green", &[("sub-color", "#7CF08A")])]),
    tune("sub-bold", 1, "Weight", 0, &[("Normal", &[("sub-bold", "no")]), ("Bold", &[("sub-bold", "yes")])]),
    tune("sub-outline", 1, "Outline", 1, &[("None", &[("sub-outline-size", "0")]), ("Thin", &[("sub-outline-size", "1.65")]), ("Thick", &[("sub-outline-size", "3.5")])]),
    tune("sub-outline-color", 1, "Outline color", 0, &[
        ("Black", &[("sub-outline-color", "#000000")]),
        ("Gray", &[("sub-outline-color", "#5A5A5A")]),
        ("White", &[("sub-outline-color", "#FFFFFF")]),
        ("Blue", &[("sub-outline-color", "#1B3A8A")]),
        ("Red", &[("sub-outline-color", "#8A1B1B")]),
    ]),
    tune("sub-back", 1, "Background", 0, &[
        ("None", &[("sub-border-style", "outline-and-shadow"), ("sub-back-color", "#00000000")]),
        ("Dim", &[("sub-border-style", "background-box"), ("sub-back-color", "#99000000")]),
        ("Black", &[("sub-border-style", "background-box"), ("sub-back-color", "#FF000000")]),
    ]),
    tune("sub-height", 1, "Height", 0, &[("Low", &[("sub-margin-y", "34")]), ("Middle", &[("sub-margin-y", "90")]), ("High", &[("sub-margin-y", "160")])]),
    tune("boost", 2, "Boost", 0, &[("Off", &[]), ("+3 dB", &[("af", "lavfi=[volume=3dB]")]), ("+6 dB", &[("af", "lavfi=[volume=6dB]")]), ("+10 dB", &[("af", "lavfi=[volume=10dB]")])]),
    tune("dialogue", 2, "Dialogue in surround sound", 0, &[
        ("Normal", &[("audio-swresample-o", "center_mix_level=0.7071")]),
        ("Louder", &[("audio-swresample-o", "center_mix_level=1.4")]),
        ("Loudest", &[("audio-swresample-o", "center_mix_level=2.0")]),
    ]),
    tune("night", 2, "Night mode", 0, &[("Off", &[]), ("On", &[("af", "lavfi=[acompressor=threshold=-26dB:ratio=5:attack=15:release=300:makeup=8dB]")])]),
    tune("speed", 4, "Speed", 2, &[("0.5x", &[("speed", "0.5")]), ("0.75x", &[("speed", "0.75")]), ("1x", &[("speed", "1")]), ("1.25x", &[("speed", "1.25")]), ("1.5x", &[("speed", "1.5")]), ("2x", &[("speed", "2")])]),
    tune("picture", 4, "Picture", 0, &[
        ("Fit", &[("keepaspect", "yes"), ("panscan", "0")]),
        ("Zoom", &[("keepaspect", "yes"), ("panscan", "1")]),
        ("Stretch", &[("keepaspect", "no"), ("panscan", "0")]),
    ]),
    tune("decoder", 4, "Decoding", 0, &[("Graphics card", &[("hwdec", "auto")]), ("Processor", &[("hwdec", "no")])]),
    tune("buffer", 4, "Load ahead", 1, &[
        ("50 MB", &[("demuxer-max-bytes", "52428800")]),
        ("150 MB", &[("demuxer-max-bytes", "157286400")]),
        ("500 MB", &[("demuxer-max-bytes", "524288000")]),
    ]),
];

pub fn chosen(tune: &Tune, picks: &HashMap<String, usize>) -> usize {
    picks.get(tune.key).copied().filter(|i| *i < tune.options.len()).unwrap_or(tune.start)
}

pub fn settings(picks: &HashMap<String, usize>) -> Vec<(&'static str, String)> {
    let all = || TUNES.iter().flat_map(|t| t.options[chosen(t, picks)].1);
    let filters: Vec<&str> = all().filter(|s| s.0 == "af").map(|s| s.1).collect();
    all().filter(|s| s.0 != "af").map(|s| (s.0, s.1.to_string())).chain([("af", filters.join(","))]).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub from: f64,
    pub to: f64,
    pub label: &'static str,
}

fn chapter_parts(chapters: &[(f64, String)], duration: f64) -> Vec<Part> {
    let ends = chapters.iter().skip(1).map(|c| c.0).chain([duration]);
    chapters.iter().zip(ends).filter_map(|(c, to)| Some(Part { from: c.0, to, label: part_to_skip(&c.1)? })).collect()
}

pub fn known_parts(v: &Value) -> Vec<Part> {
    [("recap", "Skip recap"), ("intro", "Skip intro"), ("outro", "Skip outro")]
        .into_iter()
        .filter_map(|(key, label)| Some(Part { from: v[key]["start_sec"].as_f64()?, to: v[key]["end_sec"].as_f64()?, label }))
        .filter(|p| p.from >= 0.0 && p.to > p.from)
        .collect()
}

pub fn parts(chapters: &[(f64, String)], known: &[Part], duration: f64) -> Vec<Part> {
    let named = chapter_parts(chapters, duration);
    if named.is_empty() { known.to_vec() } else { named }
}

pub fn part_at(parts: &[Part], at: f64) -> Option<Part> {
    parts.iter().find(|p| at >= p.from && at < p.to - 1.0).cloned()
}

pub fn next_card_from(parts: &[Part], duration: f64) -> f64 {
    let late = duration * 0.99;
    let credits = parts.iter().filter(|p| p.label == "Skip outro" && p.from > duration / 2.0 && p.from < duration);
    credits.last().filter(|p| p.to >= late).map_or(late, |p| p.from.min(late))
}

fn part_to_skip(chapter: &str) -> Option<&'static str> {
    let name = chapter.trim().to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |all: &[&str]| all.iter().any(|w| words.contains(w));
    if has(&["recap", "previously"]) {
        Some("Skip recap")
    } else if has(&["intro", "opening", "op"]) {
        Some("Skip intro")
    } else if has(&["credits", "ending", "outro", "ed"]) {
        Some("Skip outro")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_become_player_settings() {
        let of = |picks: &[(&str, usize)], key: &str| settings(&picks.iter().map(|(k, v)| (k.to_string(), *v)).collect()).into_iter().find(|s| s.0 == key).unwrap().1;
        assert_eq!(of(&[], "speed"), "1");
        assert_eq!(of(&[], "af"), "");
        assert_eq!(of(&[("speed", 4)], "speed"), "1.5");
        assert_eq!(of(&[("speed", 99)], "speed"), "1");
        assert_eq!(of(&[("boost", 2), ("night", 1)], "af").matches("lavfi").count(), 2);
    }

    #[test]
    fn finds_the_part_to_skip() {
        let v = serde_json::json!({"intro": {"start_sec": 314.5, "end_sec": 331}, "recap": null, "outro": {"start_sec": 90, "end_sec": 80}});
        let known = known_parts(&v);
        assert_eq!(known, [Part { from: 314.5, to: 331.0, label: "Skip intro" }]);
        let named = [(0.0, "Recap".to_string()), (30.0, "Part 1".to_string()), (90.0, "Credits".to_string())];
        let at = |chapters: &[(f64, String)], at: f64| part_at(&parts(chapters, &known, 100.0), at);
        assert_eq!(at(&[], 320.0).unwrap().to, 331.0);
        assert_eq!(at(&[], 330.5), None);
        assert_eq!(at(&named, 10.0).unwrap().to, 30.0);
        assert_eq!(at(&named, 92.0).unwrap().to, 100.0);
        assert_eq!(at(&named, 320.0), None);
        assert_eq!(at(&named[1..2], 320.0).unwrap().label, "Skip intro");
    }

    #[test]
    fn offers_the_next_episode_at_the_credits() {
        let credits = |from, to| [Part { from, to, label: "Skip outro" }];
        assert_eq!(next_card_from(&[], 1000.0), 990.0);
        assert_eq!(next_card_from(&credits(900.0, 1005.0), 1000.0), 900.0);
        assert_eq!(next_card_from(&credits(900.0, 950.0), 1000.0), 990.0);
        assert_eq!(next_card_from(&credits(10.0, 1000.0), 1000.0), 990.0);
    }

    #[test]
    fn knows_which_chapters_to_skip() {
        assert_eq!(part_to_skip("Opening"), Some("Skip intro"));
        assert_eq!(part_to_skip("Intro - Part 1"), Some("Skip intro"));
        assert_eq!(part_to_skip("End Credits"), Some("Skip outro"));
        assert_eq!(part_to_skip("Recap"), Some("Skip recap"));
        assert_eq!(part_to_skip("Chapter 3"), None);
        assert_eq!(part_to_skip("The Introduction"), None);
    }
}
