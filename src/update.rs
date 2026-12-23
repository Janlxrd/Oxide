use crate::json::{list, text};
use anyhow::{Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const FEED: &str = "https://api.github.com/repositories/1507903879/releases/latest";

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub page: String,
    pub notes: String,
    pub size: u64,
    url: String,
    sha256: String,
}

fn number(version: &str) -> Option<Vec<u32>> {
    version.trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect()
}

fn feed() -> String {
    std::env::var("NUVIO_RS_UPDATES").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| FEED.into())
}

fn page(setup: &str, version: &str) -> Option<String> {
    let (owner, rest) = setup.strip_prefix("https://github.com/")?.split_once('/')?;
    rest.starts_with("Oxide/releases/download/").then(|| format!("https://github.com/{owner}/Oxide/releases/tag/v{version}"))
}

pub fn newer(release: &Value, current: &str) -> Option<Update> {
    let version = text(release, "tag_name")?.trim_start_matches('v').to_string();
    if number(&version)? <= number(current)? {
        return None;
    }
    let setup = list(release, "assets").iter().find(|a| text(a, "name").as_deref() == Some("Oxide-Setup.exe"))?;
    let url = text(setup, "browser_download_url")?;
    let page = page(&url, &version)?;
    let sha256 = text(setup, "digest")?.strip_prefix("sha256:")?.to_lowercase();
    let notes = text(release, "body").unwrap_or_default().lines().map(|l| l.trim_start_matches('#').trim_start()).collect::<Vec<_>>().join("\n").replace("**", "").replace('`', "");
    let size = setup["size"].as_u64().unwrap_or(0);
    Some(Update { notes, size, page, version, url, sha256 })
}

pub async fn check(http: &reqwest::Client, current: &str) -> Result<Option<Update>> {
    let release: Value = http.get(feed()).send().await?.error_for_status()?.json().await?;
    Ok(newer(&release, current))
}

pub async fn download(http: &reqwest::Client, update: &Update, dir: &Path, progress: impl Fn(f32)) -> Result<PathBuf> {
    let mut answer = http.get(&update.url).send().await?.error_for_status()?;
    let size = answer.content_length().unwrap_or(0).max(1);
    let mut data = Vec::new();
    while let Some(part) = answer.chunk().await? {
        data.extend_from_slice(&part);
        progress(data.len() as f32 / size as f32);
    }
    save(&data, &update.sha256, dir)
}

fn save(data: &[u8], sha256: &str, dir: &Path) -> Result<PathBuf> {
    let got: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
    if got != sha256 {
        bail!("The download is damaged");
    }
    std::fs::create_dir_all(dir)?;
    let file = dir.join("Oxide-Setup.exe");
    std::fs::write(&file, data)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, url: &str) -> Value {
        json!({"tag_name": tag, "assets": [{"name": "Oxide-Setup.exe", "browser_download_url": url, "digest": "sha256:AB"}]})
    }

    #[test]
    fn only_offers_newer_versions_from_our_page() {
        let ours = "https://github.com/renamed/Oxide/releases/download/v0.10.0/Oxide-Setup.exe".to_string();
        let found = newer(&release("v0.10.0", &ours), "0.9.1").unwrap();
        assert_eq!((found.version.as_str(), found.page.as_str()), ("0.10.0", "https://github.com/renamed/Oxide/releases/tag/v0.10.0"));
        assert_eq!(newer(&release("v0.10.0", "https://github.com/renamed/Other/releases/download/v0.10.0/Oxide-Setup.exe"), "0.9.0"), None);
        assert_eq!(newer(&release("v0.10.0", &ours), "0.10.0"), None);
        assert_eq!(newer(&release("v0.10.0", &ours), "1.0.0"), None);
        assert_eq!(newer(&release("v0.10.0", "https://example.com/Oxide-Setup.exe"), "0.9.0"), None);
        assert_eq!(newer(&release("nightly", &ours), "0.9.0"), None);
    }

    #[test]
    fn refuses_a_damaged_download() {
        let dir = std::env::temp_dir().join(format!("oxide-update-{}", std::process::id()));
        assert!(save(b"abc", "00", &dir).is_err());
        assert!(!dir.exists());
        assert!(save(b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", &dir).unwrap().is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
