use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::Semaphore;

const MAX_IMAGE: usize = 12 * 1024 * 1024;
const MAX_CACHE: u64 = 400 * 1024 * 1024;

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct Images {
    http: reqwest::Client,
    dir: PathBuf,
    slots: Arc<Semaphore>,
}

pub fn cache_name(key: &str) -> String {
    let hash = |seed: u64| key.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    format!("{:016x}{:016x}", hash(0xcbf29ce484222325), hash(0x9e3779b97f4a7c15))
}

pub fn blurred(width: u32, height: u32, rgba: Vec<u8>) -> Option<Pixels> {
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let small = image::imageops::thumbnail(&img, (width / 8).max(1), (height / 8).max(1));
    let img = image::imageops::blur(&small, 3.5);
    Some(Pixels { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

fn decode(bytes: &[u8], width: u32, height: u32) -> Result<Pixels> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    reader.limits(limits);
    let img = reader.decode()?;
    let img = if img.width() > width || img.height() > height { img.thumbnail(width, height) } else { img };
    let img = img.into_rgba8();
    Ok(Pixels { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

impl Images {
    pub fn new(http: reqwest::Client, dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        Self { http, dir: dir.to_path_buf(), slots: Arc::new(Semaphore::new(16)) }
    }

    pub async fn get(&self, url: &str, width: u32, height: u32) -> Result<Pixels> {
        let _slot = self.slots.acquire().await?;
        let path = self.dir.join(cache_name(url));
        let bytes = match tokio::fs::read(&path).await {
            Ok(b) => b,
            Err(_) => {
                let mut res = self.http.get(url).timeout(Duration::from_secs(20)).send().await?.error_for_status()?;
                let mut body = Vec::new();
                while let Some(chunk) = res.chunk().await? {
                    if body.len() + chunk.len() > MAX_IMAGE {
                        bail!("image is too large");
                    }
                    body.extend_from_slice(&chunk);
                }
                let _ = tokio::fs::write(&path, &body).await;
                body
            }
        };
        let out = tokio::task::spawn_blocking(move || decode(&bytes, width, height)).await?;
        if out.is_err() {
            let _ = tokio::fs::remove_file(&path).await;
        }
        out
    }

    pub fn trim(&self) {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| {
                let m = f.metadata().ok()?;
                m.is_file().then_some((m.modified().ok()?, m.len(), f.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort();
        for (_, size, path) in files {
            if total <= MAX_CACHE {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }
}
