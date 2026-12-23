use std::path::Path;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::core::{HSTRING, Result, w};

const APP: &str = "janiqwa.Oxide";

fn register(icon: &Path) -> Result<()> {
    let key = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{APP}"));
    for (name, value) in [(w!("DisplayName"), "Oxide".to_string()), (w!("IconUri"), icon.display().to_string())] {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, name, REG_SZ.0, Some(text.as_ptr().cast()), text.len() as u32 * 2) }.ok()?;
    }
    Ok(())
}

fn body(title: &str, text: &str) -> String {
    let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>", safe(title), safe(text))
}

pub fn show(dir: &Path, title: &str, text: &str, clicked: impl Fn() + Send + 'static) -> Result<()> {
    let icon = dir.join("icon.png");
    if !icon.exists() {
        let _ = std::fs::write(&icon, include_bytes!("../ui/img/icon.png"));
    }
    register(&icon)?;
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(body(title, text)))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        clicked();
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP))?.Show(&toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_with_symbols_stay_valid() {
        let xml = XmlDocument::new().unwrap();
        xml.LoadXml(&HSTRING::from(body("Law & Order <SVU>", "S1 E2 • \"Pilot\""))).unwrap();
        assert_eq!(xml.InnerText().unwrap(), "Law & Order <SVU>S1 E2 • \"Pilot\"");
    }
}
