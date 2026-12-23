use anyhow::{Result, bail};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

const KNOWN: [(&str, &str, &str); 5] = [
    ("vlc.exe", "VLC", "VideoLAN\\VLC"),
    ("mpv.exe", "mpv", "mpv"),
    ("mpc-hc64.exe", "MPC-HC", "MPC-HC"),
    ("mpc-be64.exe", "MPC-BE", "MPC-BE x64"),
    ("PotPlayerMini64.exe", "PotPlayer", "DAUM\\PotPlayer"),
];

fn app_path(exe: &str) -> Option<PathBuf> {
    let key = HSTRING::from(format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}"));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| {
        let mut text = [0u16; 520];
        let mut size = size_of_val(&text) as u32;
        let read = unsafe { RegGetValueW(root, &key, None, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast::<c_void>()), Some(&mut size)) };
        let end = text.iter().position(|c| *c == 0)?;
        read.is_ok().then(|| PathBuf::from(String::from_utf16_lossy(&text[..end]).trim_matches('"')))
    })
}

pub fn installed() -> Vec<PathBuf> {
    let folders: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    KNOWN
        .iter()
        .filter_map(|(exe, _, folder)| {
            let usual = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(folder).join(exe));
            app_path(exe).into_iter().chain(usual).chain(folders.iter().map(|f| f.join(exe))).find(|p| p.is_file())
        })
        .collect()
}

pub fn name(player: &Path) -> String {
    let exe = player.file_name().unwrap_or_default().to_string_lossy();
    let known = KNOWN.iter().find(|k| k.0.eq_ignore_ascii_case(&exe)).map(|k| k.1.to_string());
    known.unwrap_or_else(|| player.file_stem().unwrap_or_default().to_string_lossy().into_owned())
}

pub fn arguments(player: &Path, url: &str, headers: &[(String, String)], start_ms: i64, title: &str) -> Result<Vec<String>> {
    if !url.starts_with("http://") && !url.starts_with("https://") && !Path::new(url).is_file() {
        bail!("this stream only plays in Oxide");
    }
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let (title, start) = (clean(title), start_ms / 1000);
    let mut out = vec![];
    match name(player).as_str() {
        "mpv" => {
            out.push(format!("--force-media-title={title}"));
            if start > 0 {
                out.push(format!("--start={start}"));
            }
            out.extend(headers.iter().map(|(k, v)| format!("--http-header-fields-append={}: {}", clean(k), clean(v))));
            out.extend(["--".into(), url.into()]);
        }
        "VLC" => {
            let (mut agent, mut tail) = (None, vec![]);
            for (k, v) in headers {
                match k.to_lowercase().as_str() {
                    "user-agent" => agent = Some(clean(v)),
                    "referer" | "referrer" => tail.push(format!("--http-referrer={}", clean(v))),
                    _ => bail!("VLC can't open this stream"),
                }
            }
            out.extend(["--no-one-instance".into(), "--play-and-exit".into(), format!("--meta-title={title}")]);
            if start > 0 {
                out.push(format!("--start-time={start}"));
            }
            out.extend(tail);
            out.extend(["--".into(), url.into()]);
            out.extend(agent.map(|a| format!(":http-user-agent={a}")));
        }
        _ if headers.is_empty() => out.push(url.into()),
        other => bail!("{other} can't open this stream"),
    }
    Ok(out)
}

pub fn open(player: &Path, arguments: &[String]) -> Result<Child> {
    Ok(Command::new(player).args(arguments).spawn()?)
}

pub fn choose() -> Option<PathBuf> {
    let mut file = [0u16; 1024];
    let mut ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: w!("Programs\0*.exe\0"),
        lpstrTitle: PCWSTR(w!("Choose a video player").as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let picked = unsafe { GetOpenFileNameW(&mut ask) }.as_bool();
    let end = file.iter().position(|c| *c == 0)?;
    let path = PathBuf::from(String::from_utf16_lossy(&file[..end]));
    (picked && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(all: &[(&str, &str)]) -> Vec<(String, String)> {
        all.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn players_get_the_right_options() {
        let url = "https://a/v.mkv";
        let vlc = arguments(Path::new("C:\\x\\VLC.exe"), url, &headers(&[("User-Agent", "a b"), ("Referer", "https://r")]), 65_000, "Show\nS1").unwrap();
        assert_eq!(vlc, ["--no-one-instance", "--play-and-exit", "--meta-title=ShowS1", "--start-time=65", "--http-referrer=https://r", "--", url, ":http-user-agent=a b"]);
        let mpv = arguments(Path::new("mpv.exe"), url, &headers(&[("Origin", "https://o")]), 0, "T").unwrap();
        assert_eq!(mpv, ["--force-media-title=T", "--http-header-fields-append=Origin: https://o", "--", url]);
        assert_eq!(arguments(Path::new("other.exe"), url, &[], 5000, "T").unwrap(), [url]);
    }

    #[test]
    fn streams_a_player_cannot_open_are_refused() {
        let (vlc, other) = (Path::new("vlc.exe"), Path::new("other.exe"));
        assert!(arguments(vlc, "https://a", &headers(&[("Cookie", "1")]), 0, "").is_err());
        assert!(arguments(other, "https://a", &headers(&[("Referer", "1")]), 0, "").is_err());
        for bad in ["--fullscreen", "javascript:1", "smb://x/y", ""] {
            assert!(arguments(vlc, bad, &[], 0, "").is_err(), "{bad}");
        }
    }

    #[test]
    fn names_are_short() {
        assert_eq!(name(Path::new("D:\\a\\MPC-HC64.exe")), "MPC-HC");
        assert_eq!(name(Path::new("D:\\a\\Movie Player.exe")), "Movie Player");
    }
}
