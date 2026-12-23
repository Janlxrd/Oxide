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
    tune("sub-back", 1, "Background", 0, &[
        ("None", &[("sub-border-style", "outline-and-shadow"), ("sub-back-color", "#00000000")]),
        ("Dim", &[("sub-border-style", "background-box"), ("sub-back-color", "#99000000")]),
        ("Black", &[("sub-border-style", "background-box"), ("sub-back-color", "#FF000000")]),
    ]),
    tune("sub-height", 1, "Height", 0, &[("Low", &[("sub-margin-y", "34")]), ("Middle", &[("sub-margin-y", "90")]), ("High", &[("sub-margin-y", "160")])]),
    tune("boost", 2, "Boost", 0, &[("Off", &[]), ("+3 dB", &[("af", "lavfi=[volume=3dB]")]), ("+6 dB", &[("af", "lavfi=[volume=6dB]")]), ("+10 dB", &[("af", "lavfi=[volume=10dB]")])]),
    tune("night", 2, "Night mode", 0, &[("Off", &[]), ("On", &[("af", "lavfi=[acompressor=threshold=-26dB:ratio=5:attack=15:release=300:makeup=8dB]")])]),
    tune("speed", 4, "Speed", 2, &[("0.5x", &[("speed", "0.5")]), ("0.75x", &[("speed", "0.75")]), ("1x", &[("speed", "1")]), ("1.25x", &[("speed", "1.25")]), ("1.5x", &[("speed", "1.5")]), ("2x", &[("speed", "2")])]),
    tune("picture", 4, "Picture", 0, &[
        ("Fit", &[("keepaspect", "yes"), ("panscan", "0")]),
        ("Zoom", &[("keepaspect", "yes"), ("panscan", "1")]),
        ("Stretch", &[("keepaspect", "no"), ("panscan", "0")]),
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

pub fn part_to_skip(chapter: &str) -> Option<&'static str> {
    let name = chapter.trim().to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |all: &[&str]| all.iter().any(|w| words.contains(w));
    if has(&["recap", "previously"]) {
        Some("Skip recap")
    } else if has(&["intro", "opening", "op"]) {
        Some("Skip intro")
    } else if has(&["credits", "ending", "outro", "ed"]) {
        Some("Skip credits")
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
    fn knows_which_chapters_to_skip() {
        assert_eq!(part_to_skip("Opening"), Some("Skip intro"));
        assert_eq!(part_to_skip("Intro - Part 1"), Some("Skip intro"));
        assert_eq!(part_to_skip("End Credits"), Some("Skip credits"));
        assert_eq!(part_to_skip("Recap"), Some("Skip recap"));
        assert_eq!(part_to_skip("Chapter 3"), None);
        assert_eq!(part_to_skip("The Introduction"), None);
    }
}
