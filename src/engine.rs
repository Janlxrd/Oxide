use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const API_VERSION: u32 = 3;
const NO_EVENT: u32 = 7;
const ANY_FILE: u32 = u32::MAX;
const TRACKERS: &[&str] = &[
    "udp://zer0day.ch:1337/announce",
    "udp://tracker.publictracker.xyz:6969/announce",
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://tracker.theoks.net:6969/announce",
    "udp://tracker.qu.ax:6969/announce",
];

#[repr(C)]
struct Config {
    struct_size: u32,
    data_directory: *const c_char,
    cache_directory: *const c_char,
    memory_cache_capacity_bytes: u64,
    disk_cache_capacity_bytes: u64,
    listen_port: u16,
    reserved_0: u16,
    upload_mode: u32,
    upload_limit_bytes_per_second: u64,
    stream_inactivity_timeout_milliseconds: u32,
    reserved_1: u32,
    warm_torrent_timeout_milliseconds: u32,
    reserved_2: u32,
    tls_ca_bundle_path: *const c_char,
    torrent_profile: u32,
    storage_mode: u32,
    memory_storage_capacity_bytes: u64,
}

#[repr(C)]
struct TorrentRequest {
    struct_size: u32,
    magnet_uri: *const c_char,
    source_type: u32,
    reserved_0: u32,
    torrent_data: *const u8,
    torrent_data_size: usize,
}

#[repr(C)]
struct Event {
    struct_size: u32,
    kind: u32,
    sequence: u64,
    request_id: u64,
    dropped_events: u64,
    torrent_id: [c_char; 65],
    message: [c_char; 256],
    file_index: u32,
    reserved_0: u32,
    file_size: u64,
    stream_id: [c_char; 65],
    stream_url: [c_char; 512],
}

#[repr(C)]
struct StreamRequest {
    struct_size: u32,
    torrent_id: *const c_char,
    file_index: u32,
    flags: u32,
    filename_hint: *const c_char,
}

type Raw = *mut c_void;

struct Inner {
    raw: Raw,
    torrents: Vec<String>,
    stream: Option<String>,
}

unsafe impl Send for Inner {}

pub struct Engine {
    lib: Library,
    inner: Mutex<Inner>,
}

pub fn magnet(hash: &str, trackers: &[String]) -> Result<String> {
    let hash = hash.trim().to_lowercase();
    let topic = match hash.len() {
        40 => "btih:",
        64 => "btmh:1220",
        _ => bail!("This torrent has an invalid ID"),
    };
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("This torrent has an invalid ID");
    }
    let mut out = format!("magnet:?xt=urn:{topic}{hash}");
    let mut seen: Vec<&str> = Vec::new();
    for t in TRACKERS.iter().copied().chain(trackers.iter().map(String::as_str)) {
        if !t.is_empty() && !seen.contains(&t) {
            seen.push(t);
            out.push_str("&tr=");
            out.push_str(&crate::addon::encode_segment(t));
        }
    }
    Ok(out)
}

fn chars(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Engine {
    pub fn open(dll: &Path, data: &Path) -> Result<Self> {
        let (state, cache) = (data.join("engine"), data.join("engine-cache"));
        std::fs::create_dir_all(&state)?;
        std::fs::create_dir_all(&cache)?;
        let path = |p: &Path| CString::new(p.to_string_lossy().as_bytes()).context("bad data folder");
        let (state, cache) = (path(&state)?, path(&cache)?);
        unsafe {
            let lib = Library::new(dll).map_err(|_| anyhow!("The torrent engine is missing"))?;
            let version = lib.get::<unsafe extern "C" fn() -> u32>(b"nuvio_engine_api_version")?();
            if version != API_VERSION {
                bail!("The torrent engine is version {version}, expected {API_VERSION}");
            }
            let mut config: Config = std::mem::zeroed();
            lib.get::<unsafe extern "C" fn(*mut Config, u32)>(b"nuvio_engine_config_init_sized")?(&mut config, size_of::<Config>() as u32);
            config.data_directory = state.as_ptr();
            config.cache_directory = cache.as_ptr();
            config.disk_cache_capacity_bytes = 2 << 30;
            config.torrent_profile = 1;
            config.upload_mode = 1;
            config.stream_inactivity_timeout_milliseconds = 0;
            let mut raw: Raw = std::ptr::null_mut();
            let status = lib.get::<unsafe extern "C" fn(*const Config, *mut Raw) -> u32>(b"nuvio_engine_create")?(&config, &mut raw);
            if status != 0 || raw.is_null() {
                bail!("The torrent engine didn't start (code {status})");
            }
            Ok(Self { lib, inner: Mutex::new(Inner { raw, torrents: vec![], stream: None }) })
        }
    }

    fn check(&self, status: u32) -> Result<()> {
        if status == 0 {
            return Ok(());
        }
        let message = unsafe {
            let f = self.lib.get::<unsafe extern "C" fn(u32) -> *const c_char>(b"nuvio_engine_status_message")?;
            CStr::from_ptr(f(status)).to_string_lossy().into_owned()
        };
        bail!("Torrent engine: {message}")
    }

    fn wait(&self, raw: Raw, request: u64, kind: u32, cancelled: &dyn Fn() -> bool) -> Result<Event> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let poll = unsafe { self.lib.get::<unsafe extern "C" fn(Raw, *mut Event) -> u32>(b"nuvio_engine_poll_event")? };
        let init = unsafe { self.lib.get::<unsafe extern "C" fn(*mut Event, u32)>(b"nuvio_engine_event_init_sized")? };
        while Instant::now() < deadline {
            if cancelled() {
                bail!("Cancelled");
            }
            let mut event: Event = unsafe { std::mem::zeroed() };
            let status = unsafe {
                init(&mut event, size_of::<Event>() as u32);
                poll(raw, &mut event)
            };
            if status == NO_EVENT {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            self.check(status)?;
            if event.request_id != request {
                continue;
            }
            if event.kind == kind {
                return Ok(event);
            }
            if event.kind == 3 || event.kind == 6 {
                let message = chars(&event.message);
                bail!("{}", if message.is_empty() { "The torrent failed to start".into() } else { message });
            }
        }
        bail!("No peers answered within a minute")
    }

    pub fn start(&self, hash: &str, file_idx: Option<i64>, filename: Option<&str>, trackers: &[String], cancelled: &dyn Fn() -> bool) -> Result<String> {
        let magnet = CString::new(magnet(hash, trackers)?)?;
        let hash = hash.trim().to_lowercase();
        let mut inner = self.inner.lock().unwrap();
        self.stop_locked(&mut inner);
        let raw = inner.raw;
        if !inner.torrents.contains(&hash) {
            let mut id = 0u64;
            unsafe {
                let mut req: TorrentRequest = std::mem::zeroed();
                self.lib.get::<unsafe extern "C" fn(*mut TorrentRequest, u32)>(b"nuvio_engine_torrent_request_init_sized")?(&mut req, size_of::<TorrentRequest>() as u32);
                req.magnet_uri = magnet.as_ptr();
                let add = self.lib.get::<unsafe extern "C" fn(Raw, *const TorrentRequest, *mut u64) -> u32>(b"nuvio_engine_add_torrent")?;
                self.check(add(raw, &req, &mut id))?;
            }
            let added = self.wait(raw, id, 1, cancelled)?;
            inner.torrents.push(chars(&added.torrent_id));
        }
        let torrent = CString::new(hash)?;
        let hint = filename.map(CString::new).transpose()?;
        let mut id = 0u64;
        unsafe {
            let mut req: StreamRequest = std::mem::zeroed();
            self.lib.get::<unsafe extern "C" fn(*mut StreamRequest, u32)>(b"nuvio_engine_stream_request_init_sized")?(&mut req, size_of::<StreamRequest>() as u32);
            req.torrent_id = torrent.as_ptr();
            req.file_index = file_idx.and_then(|i| u32::try_from(i).ok()).unwrap_or(ANY_FILE);
            req.filename_hint = hint.as_ref().map_or(std::ptr::null(), |h| h.as_ptr());
            let prepare = self.lib.get::<unsafe extern "C" fn(Raw, *const StreamRequest, *mut u64) -> u32>(b"nuvio_engine_prepare_stream")?;
            self.check(prepare(raw, &req, &mut id))?;
        }
        let ready = self.wait(raw, id, 4, cancelled)?;
        inner.stream = Some(chars(&ready.stream_id));
        Ok(chars(&ready.stream_url))
    }

    fn stop_locked(&self, inner: &mut Inner) {
        let Some(stream) = inner.stream.take().and_then(|s| CString::new(s).ok()) else { return };
        let mut id = 0u64;
        unsafe {
            if let Ok(stop) = self.lib.get::<unsafe extern "C" fn(Raw, *const c_char, *mut u64) -> u32>(b"nuvio_engine_stop_stream") {
                stop(inner.raw, stream.as_ptr(), &mut id);
            }
        }
    }

    pub fn stop(&self) {
        self.stop_locked(&mut self.inner.lock().unwrap());
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        unsafe {
            if let Ok(destroy) = self.lib.get::<unsafe extern "C" fn(Raw)>(b"nuvio_engine_destroy") {
                destroy(inner.raw);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_magnets_like_nuvio() {
        let hash = "A".repeat(40);
        let m = magnet(&hash, &["udp://x:1/a".into(), TRACKERS[0].into()]).unwrap();
        assert!(m.starts_with(&format!("magnet:?xt=urn:btih:{}&tr=udp%3A%2F%2Fzer0day", "a".repeat(40))));
        assert!(m.ends_with("&tr=udp%3A%2F%2Fx%3A1%2Fa"));
        assert_eq!(m.matches("zer0day").count(), 1);
        assert!(magnet("nope", &[]).is_err());
        assert!(magnet(&"b".repeat(64), &[]).unwrap().contains("btmh:1220bb"));
    }

    #[test]
    fn struct_sizes_match_the_c_header() {
        assert_eq!((size_of::<Config>(), size_of::<TorrentRequest>(), size_of::<StreamRequest>()), (96, 40, 32));
        assert_eq!(size_of::<Event>(), 960);
    }
}
