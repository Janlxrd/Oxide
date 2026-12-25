use anyhow::{Result, anyhow, bail};
use glow::HasContext;
use libloading::Library;
use serde_json::Value;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

type Raw = *mut c_void;

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlInit {
    get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ctx: *mut c_void,
}

#[repr(C)]
struct GlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct RawEvent {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

struct Api {
    _lib: Library,
    create: unsafe extern "C" fn() -> Raw,
    initialize: unsafe extern "C" fn(Raw) -> c_int,
    terminate: unsafe extern "C" fn(Raw),
    set_option: unsafe extern "C" fn(Raw, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Raw, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Raw, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    command: unsafe extern "C" fn(Raw, *mut *const c_char) -> c_int,
    command_async: unsafe extern "C" fn(Raw, u64, *mut *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(Raw, f64) -> *mut RawEvent,
    wakeup: unsafe extern "C" fn(Raw),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut Raw, Raw, *mut Param) -> c_int,
    render_callback: unsafe extern "C" fn(Raw, unsafe extern "C" fn(*mut c_void), *mut c_void),
    render: unsafe extern "C" fn(Raw, *mut Param) -> c_int,
    render_free: unsafe extern "C" fn(Raw),
}

pub struct Mpv {
    api: Api,
    raw: Raw,
}

unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub start_ms: i64,
    pub audio_lang: String,
    pub sub_lang: String,
}

#[derive(Debug)]
pub enum Command {
    Load(Media),
    Stop(u64),
    Pause(bool),
    Seek(f64),
    Volume(f64),
    Audio(i64),
    Subtitle(Option<i64>),
    AddSubtitle(String, String),
    SubtitleSize(i64),
    SubtitleTiming(f64, f64),
    AudioDelay(f64),
    Tune(Vec<(&'static str, String)>),
    SubtitlePosition(i64),
    Quit,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: i64,
    pub kind: String,
    pub lang: String,
    pub title: String,
    pub detail: String,
    pub selected: bool,
    pub external: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub run: u64,
    pub loaded: bool,
    pub paused: bool,
    pub buffering: bool,
    pub ended: bool,
    pub position: f64,
    pub duration: f64,
    pub cached_until: f64,
    pub size: f64,
    pub shape: f64,
    pub tracks: Vec<Track>,
    pub chapters: Vec<(f64, String)>,
    pub error: Option<String>,
}

pub fn parse_tracks(json: &str) -> Vec<Track> {
    let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let kind = crate::json::text(t, "type")?;
            let id = crate::json::int(t, "id")?;
            let mut parts: Vec<String> = crate::json::text(t, "codec").filter(|_| kind == "audio").into_iter().collect();
            if let Some(n) = crate::json::int(t, "demux-channel-count").filter(|_| kind == "audio") {
                parts.push(format!("{n} ch"));
            }
            if crate::json::flag(t, "forced") {
                parts.push("Forced".into());
            }
            let field = |k| crate::json::text(t, k).unwrap_or_default();
            Some(Track { id, kind, lang: field("lang"), title: field("title"), detail: parts.join(" · "), selected: crate::json::flag(t, "selected"), external: crate::json::flag(t, "external") })
        })
        .collect()
}

pub fn parse_chapters(json: &str) -> Vec<(f64, String)> {
    let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    let all = v.as_array().into_iter().flatten().enumerate();
    all.map(|(i, c)| (c["time"].as_f64().unwrap_or(0.0), crate::json::text(c, "title").unwrap_or_else(|| format!("Chapter {}", i + 1)))).collect()
}

impl Mpv {
    pub fn open(dll: &Path) -> Result<Arc<Self>> {
        Self::open_with(dll, &[("vo", "libmpv")])
    }

    pub fn open_with(dll: &Path, options: &[(&str, &str)]) -> Result<Arc<Self>> {
        unsafe {
            let lib = Library::new(dll).map_err(|_| anyhow!("The video player library is missing"))?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name)?
                };
            }
            let api = Api {
                create: sym!(b"mpv_create"),
                initialize: sym!(b"mpv_initialize"),
                terminate: sym!(b"mpv_terminate_destroy"),
                set_option: sym!(b"mpv_set_option_string"),
                set_property: sym!(b"mpv_set_property_string"),
                get_property: sym!(b"mpv_get_property_string"),
                free: sym!(b"mpv_free"),
                command: sym!(b"mpv_command"),
                command_async: sym!(b"mpv_command_async"),
                wait_event: sym!(b"mpv_wait_event"),
                wakeup: sym!(b"mpv_wakeup"),
                error_string: sym!(b"mpv_error_string"),
                render_create: sym!(b"mpv_render_context_create"),
                render_callback: sym!(b"mpv_render_context_set_update_callback"),
                render: sym!(b"mpv_render_context_render"),
                render_free: sym!(b"mpv_render_context_free"),
                _lib: lib,
            };
            let raw = (api.create)();
            if raw.is_null() {
                bail!("The video player didn't start");
            }
            let mpv = Self { api, raw };
            let defaults = [
                ("config", "no"),
                ("idle", "yes"),
                ("keep-open", "yes"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("ytdl", "no"),
                ("hwdec", "auto"),
                ("hwdec-codecs", "all"),
                ("volume-max", "200"),
                ("demuxer-max-bytes", "150MiB"),
                ("demuxer-max-back-bytes", "50MiB"),
                ("demuxer-seekable-cache", "yes"),
                ("sub-auto", "no"),
                ("sub-font-size", "44"),
                ("sub-ass-override", "scale"),
            ];
            for (k, v) in defaults.iter().chain(options) {
                let (name, value) = (CString::new(*k)?, CString::new(*v)?);
                (mpv.api.set_option)(raw, name.as_ptr(), value.as_ptr());
            }
            let status = (mpv.api.initialize)(raw);
            if status < 0 {
                bail!("The video player didn't start: {}", mpv.error(status));
            }
            Ok(Arc::new(mpv))
        }
    }

    fn error(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.api.error_string)(code)) }.to_string_lossy().into_owned()
    }

    fn set(&self, name: &str, value: &str) {
        if let (Ok(n), Ok(v)) = (CString::new(name), CString::new(value)) {
            unsafe { (self.api.set_property)(self.raw, n.as_ptr(), v.as_ptr()) };
        }
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        unsafe {
            let p = (self.api.get_property)(self.raw, name.as_ptr());
            if p.is_null() {
                return None;
            }
            let out = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p.cast());
            Some(out)
        }
    }

    fn number(&self, name: &str) -> f64 {
        self.get(name).and_then(|v| v.parse().ok()).unwrap_or(0.0)
    }

    fn run(&self, args: &[&str], wait: bool) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| CString::new(*a)).collect::<Result<_, _>>()?;
        let mut raw: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        let status = unsafe {
            if wait { (self.api.command)(self.raw, raw.as_mut_ptr()) } else { (self.api.command_async)(self.raw, 0, raw.as_mut_ptr()) }
        };
        if status < 0 { bail!("{}", self.error(status)) } else { Ok(()) }
    }

    fn load(&self, m: &Media) -> Result<()> {
        self.set("pause", "no");
        self.set("start", &format!("{:.3}", m.start_ms.max(0) as f64 / 1000.0));
        self.set("alang", &m.audio_lang);
        self.set("slang", &m.sub_lang);
        self.set("sid", "auto");
        self.set("aid", "auto");
        self.request(m)
    }

    pub fn play_through(&self, m: &Media, stop: &dyn Fn() -> bool) -> Result<()> {
        self.request(m)?;
        let mut end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end && !stop() {
            unsafe {
                let event = &*(self.api.wait_event)(self.raw, 0.1);
                if event.id == 21 {
                    self.set("vid", "no");
                    end = Instant::now() + Duration::from_secs(45);
                }
                if event.id == 7 {
                    let end = &*(event.data as *const EndFile);
                    if end.reason == 4 {
                        bail!("{}", self.error(end.error));
                    }
                    return Ok(());
                }
            }
        }
        bail!("Reading the sound took too long")
    }

    fn request(&self, m: &Media) -> Result<()> {
        self.set("user-agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36");
        self.set("referrer", "");
        self.run(&["change-list", "http-header-fields", "clr", ""], true)?;
        for (k, v) in &m.headers {
            match k.to_lowercase().as_str() {
                "user-agent" => self.set("user-agent", v),
                "referer" => self.set("referrer", v),
                _ if v.contains(['\r', '\n']) => {}
                _ => self.run(&["change-list", "http-header-fields", "append", &format!("{k}: {v}")], true)?,
            }
        }
        self.run(&["loadfile", &m.url, "replace"], true)
    }

    pub fn spawn(self: &Arc<Self>, report: impl Fn(Snapshot) + Send + 'static) -> Remote {
        let (tx, rx) = channel();
        let mpv = self.clone();
        let thread = std::thread::spawn(move || mpv.work(rx, report));
        Remote { tx, mpv: self.clone(), thread: Some(thread) }
    }

    fn work(&self, rx: Receiver<Command>, report: impl Fn(Snapshot)) {
        let mut last = Snapshot::default();
        let (mut run, mut loaded, mut error) = (0, false, None);
        loop {
            while let Ok(cmd) = rx.try_recv() {
                let result = match cmd {
                    Command::Load(m) => {
                        loaded = false;
                        error = None;
                        self.load(&m)
                    }
                    Command::Stop(next) => {
                        run = next;
                        loaded = false;
                        error = None;
                        self.run(&["stop"], true)
                    }
                    Command::Pause(p) => {
                        self.set("pause", if p { "yes" } else { "no" });
                        Ok(())
                    }
                    Command::Seek(to) => self.run(&["seek", &format!("{to:.3}"), "absolute"], false),
                    Command::Volume(v) => {
                        self.set("volume", &format!("{v:.0}"));
                        Ok(())
                    }
                    Command::Audio(id) => {
                        self.set("aid", &id.to_string());
                        Ok(())
                    }
                    Command::Subtitle(id) => {
                        self.set("sid", &id.map_or("no".into(), |i| i.to_string()));
                        Ok(())
                    }
                    Command::AddSubtitle(url, lang) => self.run(&["sub-add", &url, "select", &lang, &lang], false),
                    Command::SubtitleSize(size) => {
                        self.set("sub-scale", &format!("{:.3}", size as f64 / 44.0));
                        Ok(())
                    }
                    Command::SubtitleTiming(delay, speed) => {
                        self.set("sub-delay", &format!("{delay:.3}"));
                        self.set("sub-speed", &format!("{speed:.6}"));
                        Ok(())
                    }
                    Command::AudioDelay(delay) => {
                        self.set("audio-delay", &format!("{delay:.3}"));
                        Ok(())
                    }
                    Command::Tune(all) => {
                        all.iter().for_each(|(k, v)| self.set(k, v));
                        Ok(())
                    }
                    Command::SubtitlePosition(at) => {
                        self.set("sub-pos", &at.to_string());
                        Ok(())
                    }
                    Command::Quit => return,
                };
                if let Err(e) = result {
                    error = Some(e.to_string());
                }
            }
            unsafe {
                let mut timeout = 0.2;
                loop {
                    let event = &*(self.api.wait_event)(self.raw, timeout);
                    timeout = 0.0;
                    match event.id {
                        0 => break,
                        1 => return,
                        7 => {
                            let end = &*(event.data as *const EndFile);
                            loaded = false;
                            if end.reason == 4 {
                                error = Some(self.error(end.error));
                            }
                        }
                        8 => loaded = true,
                        _ => {}
                    }
                }
            }
            let yes = |name| self.get(name).as_deref() == Some("yes");
            let now = Snapshot {
                run,
                loaded,
                paused: yes("pause"),
                buffering: !loaded || yes("paused-for-cache") || yes("seeking"),
                ended: loaded && yes("eof-reached"),
                position: self.number("time-pos"),
                duration: self.number("duration"),
                cached_until: self.number("demuxer-cache-time"),
                size: self.number("file-size"),
                shape: self.number("video-params/aspect"),
                chapters: if loaded { parse_chapters(&self.get("chapter-list").unwrap_or_default()) } else { vec![] },
                tracks: if loaded { parse_tracks(&self.get("track-list").unwrap_or_default()) } else { vec![] },
                error: error.clone(),
            };
            if now != last {
                last = now.clone();
                report(now);
            }
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe { (self.api.terminate)(self.raw) };
    }
}

pub struct Remote {
    tx: Sender<Command>,
    mpv: Arc<Mpv>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Remote {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
        unsafe { (self.mpv.api.wakeup)(self.mpv.raw) };
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Redraw = Box<dyn Fn() + Send + Sync>;

pub struct Renderer {
    mpv: Arc<Mpv>,
    raw: Raw,
    redraw: *mut Redraw,
    gl: glow::Context,
}

unsafe extern "C" fn lookup(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe {
        let f = &*(ctx as *const &dyn Fn(&CStr) -> *const c_void);
        f(CStr::from_ptr(name)).cast_mut()
    }
}

unsafe extern "C" fn wake(ctx: *mut c_void) {
    unsafe { (*(ctx as *const Redraw))() }
}

const TEXTURE_UNITS: u32 = 16;
const TOGGLES: [u32; 6] = [glow::BLEND, glow::SCISSOR_TEST, glow::STENCIL_TEST, glow::DEPTH_TEST, glow::CULL_FACE, glow::FRAMEBUFFER_SRGB];
const PIXEL_STORE: [u32; 8] = [
    glow::UNPACK_ALIGNMENT,
    glow::UNPACK_ROW_LENGTH,
    glow::UNPACK_SKIP_ROWS,
    glow::UNPACK_SKIP_PIXELS,
    glow::PACK_ALIGNMENT,
    glow::PACK_ROW_LENGTH,
    glow::PACK_SKIP_ROWS,
    glow::PACK_SKIP_PIXELS,
];

struct GlState {
    program: Option<glow::Program>,
    vertex_array: Option<glow::VertexArray>,
    buffers: [(u32, Option<glow::Buffer>); 4],
    framebuffers: [(u32, Option<glow::Framebuffer>); 2],
    active_texture: u32,
    textures: Vec<(Option<glow::Texture>, Option<glow::Sampler>)>,
    toggles: [bool; 6],
    pixel_store: [i32; 8],
    blend: [u32; 6],
    viewport: [i32; 4],
    scissor: [i32; 4],
    clear: [f32; 4],
    mask: [bool; 4],
}

impl GlState {
    unsafe fn save(gl: &glow::Context) -> Self {
        unsafe {
            let buffer = |target, binding| (target, gl.get_parameter_buffer(binding));
            let int = |name| gl.get_parameter_i32(name) as u32;
            let four = |name| {
                let mut v = [0; 4];
                gl.get_parameter_i32_slice(name, &mut v);
                v
            };
            let active_texture = int(glow::ACTIVE_TEXTURE);
            let mut clear = [0.0; 4];
            gl.get_parameter_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear);
            let saved = Self {
                program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
                vertex_array: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
                buffers: [
                    buffer(glow::ARRAY_BUFFER, glow::ARRAY_BUFFER_BINDING),
                    buffer(glow::PIXEL_UNPACK_BUFFER, glow::PIXEL_UNPACK_BUFFER_BINDING),
                    buffer(glow::PIXEL_PACK_BUFFER, glow::PIXEL_PACK_BUFFER_BINDING),
                    buffer(glow::UNIFORM_BUFFER, glow::UNIFORM_BUFFER_BINDING),
                ],
                framebuffers: [
                    (glow::DRAW_FRAMEBUFFER, gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING)),
                    (glow::READ_FRAMEBUFFER, gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING)),
                ],
                active_texture,
                textures: (0..TEXTURE_UNITS)
                    .map(|unit| {
                        gl.active_texture(glow::TEXTURE0 + unit);
                        let bound = (gl.get_parameter_texture(glow::TEXTURE_BINDING_2D), gl.get_parameter_sampler(glow::SAMPLER_BINDING));
                        gl.bind_sampler(unit, None);
                        bound
                    })
                    .collect(),
                toggles: TOGGLES.map(|t| gl.is_enabled(t)),
                pixel_store: PIXEL_STORE.map(|p| gl.get_parameter_i32(p)),
                blend: [
                    glow::BLEND_SRC_RGB,
                    glow::BLEND_DST_RGB,
                    glow::BLEND_SRC_ALPHA,
                    glow::BLEND_DST_ALPHA,
                    glow::BLEND_EQUATION_RGB,
                    glow::BLEND_EQUATION_ALPHA,
                ]
                .map(int),
                viewport: four(glow::VIEWPORT),
                scissor: four(glow::SCISSOR_BOX),
                clear,
                mask: gl.get_parameter_bool_array::<4>(glow::COLOR_WRITEMASK),
            };
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(None);
            for (target, _) in saved.buffers {
                gl.bind_buffer(target, None);
            }
            for t in TOGGLES {
                gl.disable(t);
            }
            for p in PIXEL_STORE {
                gl.pixel_store_i32(p, if matches!(p, glow::UNPACK_ALIGNMENT | glow::PACK_ALIGNMENT) { 4 } else { 0 });
            }
            gl.color_mask(true, true, true, true);
            saved
        }
    }

    unsafe fn restore(self, gl: &glow::Context) {
        unsafe {
            gl.use_program(self.program);
            gl.bind_vertex_array(self.vertex_array);
            for (target, buffer) in self.buffers {
                gl.bind_buffer(target, buffer);
            }
            for (target, framebuffer) in self.framebuffers {
                gl.bind_framebuffer(target, framebuffer);
            }
            for (unit, (texture, sampler)) in self.textures.into_iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, texture);
                gl.bind_sampler(unit as u32, sampler);
            }
            gl.active_texture(self.active_texture);
            for (t, on) in TOGGLES.into_iter().zip(self.toggles) {
                if on { gl.enable(t) } else { gl.disable(t) }
            }
            for (p, v) in PIXEL_STORE.into_iter().zip(self.pixel_store) {
                gl.pixel_store_i32(p, v);
            }
            let [src, dst, src_alpha, dst_alpha, rgb, alpha] = self.blend;
            gl.blend_func_separate(src, dst, src_alpha, dst_alpha);
            gl.blend_equation_separate(rgb, alpha);
            let [x, y, w, h] = self.viewport;
            gl.viewport(x, y, w, h);
            let [x, y, w, h] = self.scissor;
            gl.scissor(x, y, w, h);
            let [r, g, b, a] = self.clear;
            gl.clear_color(r, g, b, a);
            let [r, g, b, a] = self.mask;
            gl.color_mask(r, g, b, a);
        }
    }
}

impl Renderer {
    pub fn new(mpv: Arc<Mpv>, get_proc_address: &dyn Fn(&CStr) -> *const c_void, redraw: Redraw) -> Result<Self> {
        let mut raw: Raw = std::ptr::null_mut();
        let mut init = GlInit { get_proc_address: lookup, ctx: (&raw const get_proc_address).cast_mut().cast() };
        let mut params = [
            Param { kind: 1, data: c"opengl".as_ptr().cast_mut().cast() },
            Param { kind: 2, data: (&raw mut init).cast() },
            Param { kind: 0, data: std::ptr::null_mut() },
        ];
        let gl = unsafe { glow::Context::from_loader_function_cstr(get_proc_address) };
        let status = unsafe {
            let saved = GlState::save(&gl);
            let status = (mpv.api.render_create)(&mut raw, mpv.raw, params.as_mut_ptr());
            saved.restore(&gl);
            status
        };
        if status < 0 {
            bail!("Can't draw video: {}", mpv.error(status));
        }
        let redraw = Box::into_raw(Box::new(redraw));
        unsafe { (mpv.api.render_callback)(raw, wake, redraw.cast()) };
        Ok(Self { mpv, raw, redraw, gl })
    }

    pub fn draw(&self, width: u32, height: u32) {
        let mut fbo = GlFbo { fbo: 0, w: width as c_int, h: height as c_int, internal_format: 0 };
        let (mut flip, mut block): (c_int, c_int) = (1, 0);
        let mut params = [
            Param { kind: 3, data: (&raw mut fbo).cast() },
            Param { kind: 4, data: (&raw mut flip).cast() },
            Param { kind: 12, data: (&raw mut block).cast() },
            Param { kind: 0, data: std::ptr::null_mut() },
        ];
        unsafe {
            let saved = GlState::save(&self.gl);
            (self.mpv.api.render)(self.raw, params.as_mut_ptr());
            saved.restore(&self.gl);
        }
    }
}

impl Renderer {
    pub fn mpv(&self) -> &Arc<Mpv> {
        &self.mpv
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let saved = GlState::save(&self.gl);
            (self.mpv.api.render_free)(self.raw);
            saved.restore(&self.gl);
            drop(Box::from_raw(self.redraw));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_tracks() {
        let t = parse_tracks(r#"[{"id":1,"type":"audio","lang":"en","codec":"aac","demux-channel-count":6,"selected":true},{"id":2,"type":"sub"},{"type":"x"}]"#);
        assert_eq!((t[0].lang.as_str(), t[0].detail.as_str(), t[0].selected), ("en", "aac · 6 ch", true));
        assert_eq!((t[1].lang.as_str(), t[1].title.as_str()), ("", ""));
        assert_eq!(t.len(), 2);
    }
}
