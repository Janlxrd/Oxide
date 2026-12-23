use crate::addon::{Meta, Video};
use crate::store::State;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

pub const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;
const TO_1601: i64 = 11_644_473_600_000;
const FOLLOWED: usize = 150;
const EPISODES: usize = 60;
pub const RETRY: i64 = HOUR / 2;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Show {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub episodes: Vec<Video>,
    pub next_check: i64,
}

pub fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

pub fn date(day: i64) -> (i64, i64, i64) {
    let days = day + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

pub fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

pub fn first_weekday() -> i64 {
    let mut text = [0u16; 4];
    unsafe { GetLocaleInfoEx(None, LOCALE_IFIRSTDAYOFWEEK, Some(&mut text)) };
    (i64::from(text[0]) - 48).clamp(0, 6)
}

pub fn month_start(month: i64) -> i64 {
    day_number(&format!("{:04}-{:02}-01", month.div_euclid(12), month.rem_euclid(12) + 1)).unwrap_or(0)
}

pub fn month_of(day: i64) -> i64 {
    let (y, m, _) = date(day);
    y * 12 + m - 1
}

pub fn month_days(month: i64, first: i64) -> std::ops::Range<i64> {
    let start = month_start(month);
    let from = start - (weekday(start) - first).rem_euclid(7);
    let cells = month_start(month + 1) - from;
    from..from + (cells + 6) / 7 * 7
}

pub fn local(ms: i64) -> i64 {
    let shifted = || -> windows::core::Result<i64> {
        let ticks = ((ms + TO_1601) * 10_000) as u64;
        let (mut utc, mut here, mut out) = (SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default());
        unsafe {
            FileTimeToSystemTime(&FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }, &mut utc)?;
            SystemTimeToTzSpecificLocalTime(None, &utc, &mut here)?;
            SystemTimeToFileTime(&here, &mut out)?;
        }
        Ok(((u64::from(out.dwHighDateTime) << 32 | u64::from(out.dwLowDateTime)) / 10_000) as i64 - TO_1601)
    };
    shifted().unwrap_or(ms)
}

fn air_in(text: &str, local: impl Fn(i64) -> i64) -> Option<(i64, i64)> {
    let text = text.trim();
    let day = day_number(text)?;
    let number = |at: std::ops::Range<usize>| text.get(at).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0);
    let clock = number(11..13) * HOUR + number(14..16) * 60_000 + number(17..19) * 1000;
    if clock == 0 {
        let guess = day * DAY;
        return Some((day, guess - (local(guess) - guess)));
    }
    let zone = text.get(19..).and_then(|rest| rest.rfind(['+', '-']).map(|at| &rest[at..])).map_or(0, |z| {
        let part = |at: std::ops::Range<usize>| z.get(at).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0);
        (part(1..3) * HOUR + part(z.len().saturating_sub(2).max(3)..z.len()) * 60_000) * if z.starts_with('-') { -1 } else { 1 }
    });
    let ms = day * DAY + clock - zone;
    Some((local(ms).div_euclid(DAY), ms))
}

pub fn air(text: &str) -> Option<(i64, i64)> {
    air_in(text, local)
}

pub fn unreleased(meta: &Meta, now: i64) -> bool {
    let dates = [&meta.released, &meta.release_info];
    if let Some((_, ms)) = dates.into_iter().flatten().find_map(|d| air(d)) {
        return ms > now;
    }
    let info = meta.release_info.as_deref().unwrap_or_default();
    let year = info.split(|c: char| !c.is_ascii_digit()).filter(|p| p.len() == 4).find_map(|p| p.parse::<i64>().ok());
    year.is_some_and(|y| y > date(local(now).div_euclid(DAY)).0)
}

pub fn followed(state: &State, now: i64) -> Vec<(String, String)> {
    let series = |kind: &str| matches!(kind, "series" | "tv" | "show");
    let mut recent: Vec<_> = state.progress.values().filter(|p| series(&p.kind) && p.updated_ms > now - 90 * DAY).collect();
    recent.sort_by_key(|p| std::cmp::Reverse(p.updated_ms));
    let saved = state.library.iter().filter(|m| series(&m.kind)).map(|m| (&m.kind, &m.id));
    let mut seen = HashSet::new();
    recent.iter().map(|p| (&p.kind, &p.content_id)).chain(saved).filter(|s| seen.insert(s.1)).take(FOLLOWED).map(|(k, i)| (k.clone(), i.clone())).collect()
}

pub fn show(meta: &Meta, now: i64) -> Show {
    let mut seen = HashSet::new();
    let mut dated: Vec<(i64, &Video)> = meta
        .videos
        .iter()
        .filter_map(|v| Some((air(v.released.as_deref()?)?.1, v)))
        .filter(|(at, v)| *at > now - 62 * DAY && seen.insert((v.season, v.episode)))
        .collect();
    dated.sort_by_key(|d| d.0);
    let split = dated.partition_point(|d| d.0 <= now);
    let ahead = (dated.len() - split).min((EPISODES / 2).max(EPISODES.saturating_sub(split)));
    let past = split.min(EPISODES - ahead);
    let kept = &dated[split - past..split + ahead];
    let next = dated.get(split).map(|d| d.0);
    let last = split.checked_sub(1).map(|i| dated[i].0);
    let wait = match (next, last) {
        (Some(at), _) => (at + 3 * HOUR - now).min(7 * DAY),
        (_, Some(at)) if at > now - 14 * DAY => 2 * DAY,
        (_, Some(_)) => 7 * DAY,
        _ if meta.videos.is_empty() => 14 * DAY,
        _ => 30 * DAY,
    };
    Show {
        id: meta.id.clone(),
        kind: meta.kind.clone(),
        name: meta.name.clone(),
        poster: meta.poster.clone(),
        background: meta.background.clone(),
        episodes: kept.iter().map(|d| Video { overview: None, ..d.1.clone() }).collect(),
        next_check: now + wait,
    }
}

impl Show {
    pub fn premiere(&self, now: i64) -> Option<(&Video, i64)> {
        let v = self.episodes.iter().find(|v| v.season == 1 && v.episode == 1)?;
        let at = air(v.released.as_deref()?)?.1;
        ((at - now).abs() <= 7 * DAY).then_some((v, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Progress;

    fn video(season: i64, episode: i64, released: &str) -> Video {
        Video { id: format!("s:{season}:{episode}"), season, episode, released: Some(released.into()), ..Default::default() }
    }

    fn at(date: &str) -> i64 {
        day_number(date).unwrap() * DAY + 12 * HOUR
    }

    #[test]
    fn dates_go_both_ways() {
        for d in ["1970-01-01", "2000-02-29", "2026-12-31", "2027-01-01"] {
            let (y, m, n) = date(day_number(d).unwrap());
            assert_eq!(format!("{y:04}-{m:02}-{n:02}"), d);
        }
        assert_eq!(weekday(day_number("2026-12-23").unwrap()), 2);
        assert_eq!(day_number("2026-13-01"), None);
        assert_eq!(day_number("soon"), None);
    }

    #[test]
    fn a_month_fills_whole_weeks() {
        let december = month_of(day_number("2026-12-23").unwrap());
        let days = month_days(december, 0);
        assert_eq!((date(days.start), date(days.end - 1)), ((2026, 11, 30), (2027, 1, 3)));
        let days = month_days(december, 6);
        assert_eq!((date(days.start), date(days.end - 1)), ((2026, 11, 29), (2027, 1, 2)));
        assert_eq!(date(month_start(december + 1)), (2027, 1, 1));
        let february = month_of(day_number("2027-02-10").unwrap());
        assert_eq!(month_days(february, 0).count(), 28);
    }

    #[test]
    fn air_times_use_the_day_where_you_are() {
        let (west, east) = (|ms| ms - 5 * HOUR, |ms| ms + HOUR);
        let fifth = day_number("2026-01-05").unwrap();
        assert_eq!(air_in("2026-01-05T02:00:00.000Z", west), Some((fifth - 1, fifth * DAY + 2 * HOUR)));
        assert_eq!(air_in("2026-01-05T02:00:00.000Z", east).unwrap().0, fifth);
        assert_eq!(air_in("2026-01-05T21:00:00-05:00", east), Some((fifth + 1, fifth * DAY + 26 * HOUR)));
        assert_eq!(air_in("2026-01-05T00:00:00.000Z", west), Some((fifth, fifth * DAY + 5 * HOUR)));
        assert_eq!(air_in("2026-01-05", east), Some((fifth, fifth * DAY - HOUR)));
        assert_eq!(air_in("TBA", east), None);
    }

    #[test]
    fn unreleased_titles_are_found_by_date_or_year() {
        let now = at("2026-12-23");
        let meta = |released: Option<&str>, info: Option<&str>| Meta { released: released.map(Into::into), release_info: info.map(Into::into), ..Default::default() };
        assert!(unreleased(&meta(Some("2027-03-01T00:00:00.000Z"), Some("2026")), now));
        assert!(!unreleased(&meta(Some("2026-03-01"), Some("2027")), now));
        assert!(unreleased(&meta(None, Some("2027")), now));
        assert!(!unreleased(&meta(None, Some("2019-2027")), now));
        assert!(!unreleased(&meta(None, None), now));
    }

    #[test]
    fn a_show_keeps_what_is_near_and_checks_again_after_it_airs() {
        let now = at("2026-12-23");
        let mut meta = Meta { id: "s".into(), videos: vec![video(1, 1, "2020-01-01"), video(2, 1, "2026-12-20"), video(2, 2, "2026-12-27")], ..Default::default() };
        let got = show(&meta, now);
        assert_eq!(got.episodes.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["s:2:1", "s:2:2"]);
        assert!(got.next_check > at("2026-12-26") && got.next_check < at("2026-12-28"));
        assert_eq!(got.premiere(now), None);

        meta.videos = (1..=200).map(|n| video(1, n, if n <= 100 { "2026-12-01" } else { "2027-01-05" })).collect();
        let got = show(&meta, now);
        assert_eq!((got.episodes.len(), got.episodes[0].episode, got.episodes[59].episode), (60, 71, 130));

        meta.videos = vec![video(1, 1, "2026-12-28")];
        assert_eq!(show(&meta, now).premiere(now).unwrap().0.id, "s:1:1");
        assert_eq!(show(&meta, now).premiere(at("2027-01-20")), None);
    }

    #[test]
    fn follows_recent_shows_then_saved_ones() {
        let now = at("2026-12-23");
        let mut state = State::default();
        for (id, kind, days) in [("a", "series", 5), ("b", "series", 1), ("old", "series", 200), ("film", "movie", 1)] {
            state.progress.insert(id.into(), Progress { content_id: id.into(), kind: kind.into(), updated_ms: now - days * DAY, ..Default::default() });
        }
        for (id, kind) in [("a", "series"), ("saved", "series"), ("m", "movie")] {
            state.library.push(Meta { id: id.into(), kind: kind.into(), ..Default::default() });
        }
        assert_eq!(followed(&state, now).into_iter().map(|f| f.1).collect::<Vec<_>>(), ["b", "a", "saved"]);
    }
}
