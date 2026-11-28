//! Native WinRT message notifications for the unpackaged Windows client.

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};

use tauri_winrt_notification::{IconCrop, Toast};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegCloseKey, RegCreateKeyW, RegSetValueExW};

const APP_ID: &str = "KurumiGram.Desktop";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn register() -> Option<PathBuf> {
    let dir = super::data_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("notification-icon.png");
    if !path.is_file() {
        crate::logo::render(128, false).save(&path).ok()?;
    }
    let icon_uri = path.to_str()?;
    let key_name = wide(&format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
    let mut key = std::ptr::null_mut();
    // Only register this application's per-user notification identity.
    unsafe {
        if RegCreateKeyW(HKEY_CURRENT_USER, key_name.as_ptr(), &mut key) != 0 {
            return None;
        }
        for (name, value) in [("DisplayName", crate::APP_NAME), ("IconUri", icon_uri)] {
            let name = wide(name);
            let value = wide(value);
            let _ = RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
        }
        let _ = RegCloseKey(key);
    }
    Some(path)
}

pub(super) fn toast(title: &str, sender: &str, body: &str, avatar: Option<&Path>) -> Toast {
    static ICON: OnceLock<Option<PathBuf>> = OnceLock::new();
    let icon = ICON.get_or_init(register);
    let mut toast = Toast::new(APP_ID).title(title).text1(&message_preview(sender, body)).sound(None);
    if let Some(path) = avatar.filter(|p| p.is_file()).or(icon.as_deref()) {
        toast = toast.icon(path, IconCrop::Circular, "");
    }
    toast
}

fn message_preview(sender: &str, body: &str) -> String {
    let sender = sender.trim();
    let body = body.trim();
    if sender.is_empty() || body.is_empty() {
        return if sender.is_empty() { body } else { sender }.to_owned();
    }
    format!("{sender}: {body}")
}

pub(super) fn message(
    title: &str,
    sender: &str,
    body: &str,
    avatar: Option<&Path>,
    actions: Vec<(&'static str, String)>,
    shown: impl FnOnce(u32),
    action: impl FnOnce(&str),
) {
    let mut toast = toast(title, sender, body, avatar);
    for (key, label) in actions {
        toast = toast.add_button(&label, key);
    }
    let (tx, rx) = mpsc::channel();
    let activated = tx.clone();
    let toast = toast.on_activated(move |key| {
        let _ = activated.send(Some(key.unwrap_or_else(|| "default".to_owned())));
        Ok(())
    }).on_dismissed(move |_| {
        let _ = tx.send(None);
        Ok(())
    });
    if let Err(error) = toast.show() {
        crate::errlog::record(&format!("Windows message notification: {error}"));
        return;
    }
    shown(0);
    if let Ok(Some(key)) = rx.recv() {
        action(&key);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sender_and_message_share_a_preview_line() {
        assert_eq!(super::message_preview(" Rintaro ", " 消息\n😂 "), "Rintaro: 消息\n😂");
        assert_eq!(super::message_preview("", "照片"), "照片");
        assert_eq!(super::message_preview("Rintaro", ""), "Rintaro");
    }

    #[test]
    #[ignore = "shows a Windows notification"]
    fn native_message_preview() {
        super::toast("通知预览", "测试发送者", "这是一条 KurumiGram 消息预览。", None)
            .add_button("回复", "reply")
            .add_button("标为已读", "read")
            .show()
            .expect("Windows accepted the KurumiGram notification");
    }
}
