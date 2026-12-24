use crate::core::with;
use crate::{App, Page};
use slint::ComponentHandle;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::window::Window;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::Relaxed};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

const HEIGHT: f32 = 32.0;
const BUTTON: f32 = 46.0;
const EDGE: f32 = 6.0;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static BARE: AtomicBool = AtomicBool::new(false);
static OVER: AtomicBool = AtomicBool::new(false);
static SCALE: AtomicI32 = AtomicI32::new(100);
static HOLE: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];
static LAST: AtomicIsize = AtomicIsize::new(0);

fn window() -> HWND {
    HWND(WINDOW.load(Relaxed) as *mut _)
}

pub fn attach(ui: &App, w: &Window) {
    ui.set_zoomed(w.is_maximized());
    SCALE.store((w.scale_factor() * 100.0) as i32, Relaxed);
    let Ok(RawWindowHandle::Win32(h)) = w.window_handle().map(|h| h.as_raw()) else { return };
    if WINDOW.swap(h.hwnd.get(), Relaxed) != h.hwnd.get() {
        unsafe {
            let _ = SetWindowSubclass(window(), Some(frame), 1, 0);
        }
        reframe();
    }
}

pub fn connect(ui: &App) {
    ui.on_window_command(|what| {
        let zoomed = unsafe { IsZoomed(window()) }.as_bool();
        let (message, command) = match what.as_str() {
            "close" => (WM_CLOSE, 0),
            "minimize" => (WM_SYSCOMMAND, SC_MINIMIZE),
            _ if zoomed => (WM_SYSCOMMAND, SC_RESTORE),
            _ => (WM_SYSCOMMAND, SC_MAXIMIZE),
        };
        let _ = unsafe { PostMessageW(Some(window()), message, WPARAM(command as usize), LPARAM(0)) };
    });
    let weak = ui.as_weak();
    ui.on_caption_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        HOLE[0].store(ui.get_caption_from() as i32, Relaxed);
        HOLE[1].store(ui.get_caption_to() as i32, Relaxed);
    });
}

fn reframe() {
    let _ = unsafe { SetWindowPos(window(), None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

pub fn set_bare(on: bool) {
    BARE.store(on, Relaxed);
}

pub fn place() -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(window(), &mut r) };
    r
}

pub fn put(r: RECT) {
    let _ = unsafe { SetWindowPos(window(), None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE) };
}

fn hit(x: i32, y: i32, width: i32, scale: f32, zoomed: bool) -> u32 {
    let (x, y, width) = (x as f32 / scale, y as f32 / scale, width as f32 / scale);
    let from_right = width - x;
    if !zoomed && y < EDGE {
        return if x < EDGE * 2.0 { HTTOPLEFT } else if from_right < EDGE * 2.0 { HTTOPRIGHT } else { HTTOP };
    }
    if y >= HEIGHT {
        return HTCLIENT;
    }
    if from_right <= BUTTON * 3.0 {
        return if from_right > BUTTON && from_right <= BUTTON * 2.0 { HTMAXBUTTON } else { HTCLIENT };
    }
    let hole = HOLE[0].load(Relaxed) as f32..HOLE[1].load(Relaxed) as f32;
    if hole.contains(&x) { HTCLIENT } else { HTCAPTION }
}

fn over(on: bool) {
    if OVER.swap(on, Relaxed) != on {
        let _ = slint::invoke_from_event_loop(move || with(|c| c.ui.set_maximize_over(on)));
    }
}

fn stir() {
    let _ = slint::invoke_from_event_loop(|| {
        with(|c| {
            if c.ui.get_page() == Page::Player {
                c.ui.set_stirs(c.ui.get_stirs().wrapping_add(1));
            }
        })
    });
}

unsafe extern "system" fn frame(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        let pass = || DefSubclassProc(window, message, w, l);
        if BARE.load(Relaxed) || GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0 {
            return pass();
        }
        let zoomed = IsZoomed(window).as_bool();
        let on_button = w.0 as u32 == HTMAXBUTTON;
        match message {
            WM_NCCALCSIZE if w.0 != 0 => {
                let area = &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                let before = *area;
                let result = pass();
                area.top = before.top + if zoomed { area.left - before.left } else { 0 };
                result
            }
            WM_NCHITTEST => {
                let result = pass();
                if result.0 != HTCLIENT as isize {
                    return result;
                }
                let mut at = POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 };
                let _ = ScreenToClient(window, &mut at);
                let mut area = RECT::default();
                let _ = GetClientRect(window, &mut area);
                LRESULT(hit(at.x, at.y, area.right, SCALE.load(Relaxed) as f32 / 100.0, zoomed) as isize)
            }
            WM_NCMOUSEMOVE => {
                over(on_button);
                if LAST.swap(l.0, Relaxed) != l.0 {
                    stir();
                }
                let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: window, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut track);
                pass()
            }
            WM_NCMOUSELEAVE | WM_MOUSEMOVE | WM_MOUSELEAVE => {
                over(false);
                pass()
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => LRESULT(0),
            WM_NCLBUTTONUP if on_button => {
                let _ = PostMessageW(Some(window), WM_SYSCOMMAND, WPARAM(if zoomed { SC_RESTORE } else { SC_MAXIMIZE } as usize), LPARAM(0));
                LRESULT(0)
            }
            _ => pass(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_title_bar() {
        let at = |x, y, zoomed| hit(x, y, 2000, 2.0, zoomed);
        assert_eq!(at(200, 40, true), HTCAPTION);
        assert_eq!(at(200, 64, true), HTCLIENT);
        assert_eq!(at(1990, 40, true), HTCLIENT);
        assert_eq!(at(1860, 40, true), HTMAXBUTTON);
        assert_eq!(at(1740, 40, true), HTCLIENT);
        assert_eq!(at(1700, 40, true), HTCAPTION);
        assert_eq!(at(200, 2, true), HTCAPTION);
        assert_eq!(at(200, 2, false), HTTOP);
        assert_eq!(at(2, 2, false), HTTOPLEFT);
        assert_eq!(at(1998, 2, false), HTTOPRIGHT);
    }
}
