pub const PAGES: [&str; 8] = ["Account", "Playback", "Addons", "Home", "Usenet", "Collections", "Streams", "General"];

const INDEX: &[(usize, &str, &str)] = &[
    (0, "Account", "sign in out login email password sync"),
    (0, "Profile", "switch user pin"),
    (0, "Send changes to Nuvio", "sync upload two way"),
    (0, "Backups on this PC", "restore save"),
    (0, "Import from Nuvio on this PC", "copy"),
    (7, "Theme", "color accent appearance dark look custom"),
    (7, "Navigation", "sidebar top bar menu"),
    (7, "Pure black background", "amoled oled dark theme"),
    (7, "Close to tray", "background minimize window exit quit"),
    (7, "Start with Windows", "startup autostart boot launch"),
    (1, "Play the next episode automatically", "autoplay binge"),
    (1, "Ask if you're still watching", "idle sleep pause"),
    (1, "Play torrents directly", "p2p magnet"),
    (1, "Audio language", "dub track"),
    (1, "Subtitle language", "captions track"),
    (1, "Subtitle size", "captions font text"),
    (1, "Sync addon subtitles to the audio", "captions delay timing"),
    (1, "Skip buttons for intros and credits", "introdb aniskip anime recap outro opening ending"),
    (0, "Copy from Stremio", "import transfer move account library addons"),
    (1, "Play videos in", "external player vlc mpv mpc potplayer"),
    (1, "Skip intros automatically", "opening"),
    (1, "Skip recaps automatically", "previously"),
    (1, "Skip outros automatically", "credits ending"),
    (6, "Pick a source automatically", "autoplay stream link quality"),
    (6, "Wait for addons", "timeout source"),
    (6, "Must have", "words filter regex automatic"),
    (6, "Must not have", "words filter exclude cam automatic"),
    (6, "Play torrents through a debrid account", "torbox real-debrid premiumize cached api key"),
    (6, "Show torrents that aren't ready", "uncached debrid"),
    (6, "Sort sources", "order quality size"),
    (6, "Smallest size", "minimum gb limit"),
    (6, "Largest size", "maximum gb limit"),
    (6, "Sources per quality", "limit 4k 1080p"),
    (6, "Sources in total", "limit maximum"),
    (6, "Streams", "hide resolution codec hdr dolby vision language filter 4k 1080p"),
    (2, "Addons", "stremio manifest install remove link"),
    (2, "TMDB API key", "movie database metadata"),
    (2, "MDBList API key", "ratings rotten tomatoes metacritic letterboxd trakt"),
    (3, "Banner at the top", "hero featured"),
    (3, "Preview when you rest on a poster", "hover card"),
    (3, "Movies or Series after row names", "catalog type"),
    (3, "Hide titles that aren't out yet", "unreleased upcoming"),
    (3, "Poster size", "card width big small"),
    (3, "Landscape posters", "wide backdrop card shape"),
    (3, "Poster source", "rpdb ratings custom posters link"),
    (3, "Poster corners", "card radius round"),
    (3, "Show Continue Watching", "resume"),
    (3, "Card style", "continue watching wide poster"),
    (3, "Title pages", "sections order hide cast trailers details similar"),
    (3, "Order", "continue watching sort upcoming"),
    (3, "When you click a title", "continue watching play details resume"),
    (3, "Episodes that haven't aired", "continue watching upcoming next"),
    (3, "Premieres of saved shows", "continue watching new season library"),
    (3, "Hide pictures of unwatched episodes", "spoilers blur thumbnail"),
    (3, "Tell me when an episode is out", "notifications alerts release calendar"),
    (3, "Home", "rows catalogs rename reorder hide move"),
    (5, "Collections", "folders lists create edit"),
    (4, "Usenet", "nzb newsgroups"),
    (4, "Max connections", "usenet limit"),
    (4, "Read-ahead segments", "usenet buffer cache"),
    (4, "Allow self-hosted servers", "usenet local network"),
    (4, "NNTP providers", "usenet server host account"),
];

pub fn find(query: &str) -> Vec<(usize, &'static str)> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return vec![];
    }
    let mut hits: Vec<_> = INDEX
        .iter()
        .filter_map(|(page, title, more)| {
            let name = title.to_lowercase();
            let all = format!("{name} {more} {}", PAGES[*page].to_lowercase());
            words.iter().all(|w| all.contains(w)).then(|| (!words.iter().all(|w| name.contains(w)), *page, *title))
        })
        .collect();
    hits.sort_by_key(|h| h.0);
    hits.into_iter().map(|(_, page, title)| (page, title)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_before_other_words() {
        assert_eq!(find("tray")[0], (7, "Close to tray"));
        assert_eq!(find("SUBTITLE size"), [(1, "Subtitle size")]);
        assert_eq!(find("spoilers"), [(3, "Hide pictures of unwatched episodes")]);
        assert!(find("  ").is_empty() && find("zzz").is_empty());
    }

    #[test]
    fn every_setting_can_be_found() {
        let ui = include_str!("../ui/app.slint");
        let rules = include_str!("sources.rs");
        let mut page = None;
        let mut seen = 0;
        for line in ui.lines() {
            if let Some((_, rest)) = line.split_once("if shown-category == ") {
                page = rest.chars().next().and_then(|c| c.to_digit(10)).map(|n| n as usize);
            }
            let title = line.split_once("Setting {").and_then(|(_, r)| r.split_once("title: \"")).and_then(|(_, r)| r.split_once('"'));
            let (Some(page), Some((title, _))) = (page, title) else { continue };
            if page != 5 && !title.contains('\\') {
                seen += 1;
                assert!(INDEX.iter().any(|(p, t, _)| *p == page && *t == title), "{title} on {} is missing", PAGES[page]);
            }
        }
        assert!(seen > 30);
        for (_, title, _) in INDEX {
            assert!(PAGES.contains(title) || ui.contains(&format!("title: \"{title}\"")) || ui.contains(&format!("Labeled {{ text: \"{title}\"")) || rules.contains(&format!("\"{title}\"")), "{title} is gone");
        }
    }
}
