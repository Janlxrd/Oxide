use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HSTRING, PCWSTR, Result, w};

pub const HIDDEN: &str = "--hidden";
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = if cfg!(debug_assertions) { w!("Oxide-dev") } else { w!("Oxide") };

pub struct First(HANDLE);

unsafe impl Send for First {}

impl First {
    pub fn claim(dir: &Path, hidden: bool) -> Option<Self> {
        let mut hash = DefaultHasher::new();
        dir.to_string_lossy().to_lowercase().hash(&mut hash);
        let name = HSTRING::from(format!("Oxide-{:x}", hash.finish()));
        unsafe {
            let Ok(event) = CreateEventW(None, false, false, &name) else { return Some(Self(HANDLE::default())) };
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return Some(Self(event));
            }
            if !hidden {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(event);
            }
        }
        None
    }

    pub fn watch(self, opened: impl Fn() + Send + 'static) {
        std::thread::spawn(move || {
            let me = self;
            while !me.0.is_invalid() && unsafe { WaitForSingleObject(me.0, INFINITE) }.0 == 0 {
                opened();
            }
        });
    }
}

fn command() -> Option<String> {
    Some(format!("\"{}\" {HIDDEN}", std::env::current_exe().ok()?.display()))
}

pub fn with_windows() -> bool {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
    read.is_ok() && command().is_some_and(|c| c.encode_utf16().eq(text.iter().copied().take_while(|c| *c != 0)))
}

pub fn set_with_windows(on: bool) -> Result<()> {
    let Some(command) = command().filter(|_| on) else {
        return unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) }.ok();
    };
    let text: Vec<u16> = command.encode_utf16().chain([0]).collect();
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(text.as_ptr().cast()), text.len() as u32 * 2) }.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_wakes_the_first() {
        let dir = std::env::temp_dir().join(format!("oxide-first-{}", std::process::id()));
        let (tell, told) = std::sync::mpsc::channel();
        First::claim(&dir, false).unwrap().watch(move || tell.send(()).unwrap());
        assert!(First::claim(&dir, true).is_none());
        assert!(told.recv_timeout(std::time::Duration::from_millis(200)).is_err());
        assert!(First::claim(&dir, false).is_none());
        told.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(First::claim(&dir.join("other"), false).is_some());
    }
}
