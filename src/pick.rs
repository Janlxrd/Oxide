use crate::stream::{Source, Stream, any_way, words};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const SORTS: [&str; 4] = ["Addon order", "Best quality", "Largest first", "Smallest first"];
pub const AUTO: [&str; 3] = ["Off", "First source", "Matching words"];
pub const WAITS: [u64; 5] = [3, 5, 10, 20, 0];
pub const SIZES: [i64; 10] = [0, 1, 2, 5, 10, 15, 20, 30, 50, 80];
pub const LIMITS: [usize; 7] = [0, 1, 2, 3, 5, 10, 20];
pub const UNKNOWN: &str = "Unknown";

pub const KINDS: [(&str, &[&str]); 4] = [
    ("Hide by quality", &["4K", "1440p", "1080p", "720p", "480p", UNKNOWN]),
    ("Hide by release", &["Remux", "BluRay", "WebDL", "WebRip", "CAM"]),
    ("Hide by picture", &["Dolby Vision", "HDR"]),
    ("Hide by codec", &["AV1", "HEVC", "H.264"]),
];

const CODECS: [(&str, &str); 3] = [("AV1", "av1"), ("HEVC", "hevc|h265|x265|h 265"), ("H.264", "avc|h264|x264|h 264")];

pub const LANGUAGES: [(&str, &str, &[&str]); 14] = [
    ("English", "eng|english", &["🇬🇧", "🇺🇸"]),
    ("Spanish", "spa|esp|spanish|espanol|español|castellano", &["🇪🇸"]),
    ("Latino", "latino", &["🇲🇽"]),
    ("French", "fre|french|truefrench|vff|vostfr", &["🇫🇷"]),
    ("German", "ger|deu|german|deutsch", &["🇩🇪"]),
    ("Italian", "ita|italian|italiano", &["🇮🇹"]),
    ("Portuguese", "portuguese|portugues|português|dublado", &["🇵🇹", "🇧🇷"]),
    ("Polish", "pol|polish", &["🇵🇱"]),
    ("Czech", "cze|czech", &["🇨🇿"]),
    ("Russian", "rus|russian", &["🇷🇺"]),
    ("Hindi", "hin|hindi", &["🇮🇳"]),
    ("Japanese", "jpn|japanese", &["🇯🇵"]),
    ("Korean", "kor|korean", &["🇰🇷"]),
    ("Chinese", "chinese|mandarin|cantonese", &["🇨🇳"]),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub sort: usize,
    pub hidden: Vec<String>,
    pub languages: Vec<String>,
    pub min_gb: i64,
    pub max_gb: i64,
    pub per_quality: usize,
    pub most: usize,
    pub show_unready: bool,
    pub auto: usize,
    pub wait: usize,
    pub want: String,
    pub avoid: String,
}

struct Facts {
    labels: Vec<String>,
    languages: Vec<&'static str>,
    multi: bool,
}

fn source_text(s: &Stream) -> String {
    format!("{}\n{}\n{}", s.filename.as_deref().unwrap_or_default(), s.name, s.description)
}

fn without(mut from: Vec<String>, title: &[String]) -> Vec<String> {
    while let Some(i) = (!title.is_empty()).then(|| from.windows(title.len()).position(|w| w == title)).flatten() {
        from.drain(i..i + title.len());
    }
    from
}

fn facts(s: &Stream, title: &str) -> Facts {
    let src = source_text(s);
    let words = without(words(&src), &words(title));
    let mut labels: Vec<String> = s.tags().into_iter().map(|t| t.label).collect();
    if !labels.iter().any(|l| KINDS[0].1.contains(&l.as_str())) {
        labels.push(UNKNOWN.into());
    }
    if labels.iter().any(|l| l == "Remux") {
        labels.retain(|l| l != "BluRay");
    }
    if labels.iter().any(|l| l == "HDR10+") {
        labels.push("HDR".into());
    }
    labels.extend(CODECS.iter().find(|(_, ways)| any_way(&words, ways)).map(|(l, _)| l.to_string()));
    let languages = LANGUAGES.iter().filter(|(_, ways, flags)| any_way(&words, ways) || flags.iter().any(|f| src.contains(f))).map(|l| l.0).collect();
    Facts { labels, languages, multi: any_way(&words, "multi|dual") }
}

impl Facts {
    fn place(&self, kind: usize) -> usize {
        let all = KINDS[kind].1;
        all.iter().position(|l| self.labels.iter().any(|x| x == l)).unwrap_or(all.len())
    }
}

fn parts(list: &str) -> Vec<String> {
    list.split(',').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect()
}

fn mentions(text: &str, part: &str) -> bool {
    let edge = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
    text.match_indices(part).any(|(i, _)| edge(text[..i].chars().next_back()) && edge(text[i + part.len()..].chars().next()))
}

impl Rules {
    fn allows(&self, s: &Stream, f: &Facts) -> bool {
        let gb = s.size.filter(|b| *b > 0).map(|b| b as f64 / 1e9);
        !f.labels.iter().any(|l| self.hidden.contains(l))
            && (self.languages.is_empty() || f.multi || f.languages.is_empty() || f.languages.iter().any(|l| self.languages.iter().any(|x| x == l)))
            && gb.is_none_or(|gb| gb >= self.min_gb as f64 && (self.max_gb == 0 || gb <= self.max_gb as f64))
    }

    pub fn apply(&self, streams: Vec<Stream>, title: &str, ready: &HashMap<String, bool>) -> Vec<Stream> {
        let unready = |s: &Stream| !self.show_unready && matches!(&s.source, Source::Torrent { hash, .. } if ready.get(hash) == Some(&false));
        let mut kept: Vec<(Stream, Facts)> = streams.into_iter().filter(|s| !unready(s)).map(|s| { let f = facts(&s, title); (s, f) }).filter(|(s, f)| self.allows(s, f)).collect();
        let size = |s: &Stream| s.size.unwrap_or(0);
        match self.sort {
            1 => kept.sort_by_key(|(s, f)| (f.labels.iter().any(|l| l == "CAM"), f.place(0), f.place(1), f.place(2), -size(s))),
            2 => kept.sort_by_key(|(s, _)| -size(s)),
            3 => kept.sort_by_key(|(s, _)| s.size.filter(|b| *b > 0).unwrap_or(i64::MAX)),
            _ => {}
        }
        let mut counts: HashMap<usize, usize> = HashMap::new();
        let mut out = vec![];
        for (s, f) in kept {
            let n = counts.entry(f.place(0)).or_default();
            if (self.per_quality > 0 && *n >= self.per_quality) || (self.most > 0 && out.len() >= self.most) {
                continue;
            }
            *n += 1;
            out.push(s);
        }
        out
    }

    pub fn picks(&self) -> bool {
        self.auto == 1 || (self.auto == 2 && (!parts(&self.want).is_empty() || !parts(&self.avoid).is_empty()))
    }

    pub fn seconds(&self) -> u64 {
        WAITS.get(self.wait).copied().unwrap_or(WAITS[0])
    }

    pub fn candidates(&self, shown: &[Stream], playable: impl Fn(&Stream) -> bool) -> Vec<Stream> {
        let (want, avoid) = if self.auto == 2 { (parts(&self.want), parts(&self.avoid)) } else { (vec![], vec![]) };
        let fits = |s: &&Stream| {
            let text = format!("{}\n{}", s.addon, source_text(s)).to_lowercase();
            want.iter().all(|p| p.split('|').any(|p| mentions(&text, p.trim()))) && !avoid.iter().any(|p| mentions(&text, p))
        };
        if !self.picks() {
            return vec![];
        }
        shown.iter().filter(|s| playable(s)).filter(fits).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn s(name: &str, gb: f64) -> Stream {
        Stream::parse(&json!({"name": name, "url": "https://x/a", "behaviorHints": {"videoSize": (gb * 1e9) as i64}}), "A").unwrap()
    }

    fn names(list: &[Stream]) -> Vec<&str> {
        list.iter().map(|s| s.name.as_str()).collect()
    }

    fn run(r: &Rules, list: &[Stream], title: &str) -> Vec<String> {
        r.apply(list.to_vec(), title, &HashMap::new()).iter().map(|s| s.name.clone()).collect()
    }

    #[test]
    fn no_rules_change_nothing() {
        let all = [s("X 720p", 1.0), s("X 2160p", 60.0), s("X", 0.0)];
        assert_eq!(run(&Rules::default(), &all, "X"), names(&all));
    }

    #[test]
    fn hides_by_label_and_size() {
        let all = [s("X 2160p DV HEVC", 60.0), s("X 1080p BluRay REMUX", 25.0), s("X 1080p BluRay x264", 9.0), s("X 1080p HDCAM", 2.0), s("X", 0.0)];
        let r = |hidden: &[&str]| Rules { hidden: hidden.iter().map(|h| h.to_string()).collect(), ..Rules::default() };
        assert_eq!(run(&r(&["CAM", "HEVC"]), &all, "X").len(), 3);
        assert_eq!(run(&r(&["BluRay"]), &all, "X")[1], "X 1080p BluRay REMUX");
        assert_eq!(run(&r(&["Unknown"]), &all, "X").len(), 4);
        assert_eq!(run(&Rules { min_gb: 5, max_gb: 30, ..Rules::default() }, &all, "X"), ["X 1080p BluRay REMUX", "X 1080p BluRay x264", "X"]);
    }

    #[test]
    fn languages_ignore_the_title() {
        let all = [s("The Italian Job 1080p", 1.0), s("The.Italian.Job.ITA.1080p", 1.0), s("The Italian Job 🇬🇧 🇮🇹", 1.0), s("The.Italian.Job.MULTi.FRENCH", 1.0)];
        let r = Rules { languages: vec!["English".into()], ..Rules::default() };
        assert_eq!(run(&r, &all, "The Italian Job"), ["The Italian Job 1080p", "The Italian Job 🇬🇧 🇮🇹", "The.Italian.Job.MULTi.FRENCH"]);
    }

    #[test]
    fn sorts_and_limits() {
        let all = [s("a 720p", 3.0), s("b 1080p WEB-DL", 5.0), s("c 2160p CAM", 9.0), s("d 1080p Remux", 30.0), s("e 1080p WEB-DL", 8.0), s("f", 0.0)];
        let by = |sort| Rules { sort, ..Rules::default() };
        assert_eq!(run(&by(1), &all, ""), ["d 1080p Remux", "e 1080p WEB-DL", "b 1080p WEB-DL", "a 720p", "f", "c 2160p CAM"]);
        assert_eq!(run(&by(3), &all, "")[..2], ["a 720p", "b 1080p WEB-DL"]);
        assert_eq!(run(&by(3), &all, "")[5], "f");
        assert_eq!(run(&Rules { per_quality: 1, ..by(1) }, &all, ""), ["d 1080p Remux", "a 720p", "f", "c 2160p CAM"]);
        assert_eq!(run(&Rules { most: 2, ..by(2) }, &all, ""), ["d 1080p Remux", "c 2160p CAM"]);
    }

    #[test]
    fn hides_torrents_that_are_not_ready() {
        let t = |h: &str| Stream::parse(&json!({"name": h, "infoHash": h}), "A").unwrap();
        let ready = HashMap::from([("a".to_string(), true), ("b".to_string(), false)]);
        let all = vec![t("a"), t("b"), t("c")];
        assert_eq!(names(&Rules::default().apply(all.clone(), "", &ready)), ["a", "c"]);
        assert_eq!(Rules { show_unready: true, ..Rules::default() }.apply(all, "", &ready).len(), 3);
    }

    #[test]
    fn picks_by_words() {
        let all = [s("X 720p", 1.0), s("X.1080p.WEB-DL.HEVC", 1.0), s("X.1080p.WEB-DL.H264", 1.0)];
        let r = Rules { auto: 2, want: "1080p, web-dl|bluray".into(), avoid: "hevc".into(), ..Rules::default() };
        assert_eq!(names(&r.candidates(&all, |_| true)), ["X.1080p.WEB-DL.H264"]);
        assert_eq!(r.candidates(&all, |_| false).len(), 0);
        assert_eq!(Rules { auto: 1, ..r.clone() }.candidates(&all, |_| true).len(), 3);
        assert!(!Rules { auto: 2, want: " , ".into(), ..Rules::default() }.picks());
        assert!(!mentions("camera 1080p", "cam") && mentions("x.cam.1080p", "cam"));
    }
}
