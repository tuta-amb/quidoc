#[cfg(target_os = "linux")]
pub fn copy(text: String) -> Result<(), String> {
    use wl_clipboard_rs::copy::{MimeType, Options, Source};
    Options::new()
        .copy(
            Source::Bytes(text.into_bytes().into_boxed_slice()),
            MimeType::Text,
        )
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
pub fn copy(text: String) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text))
        .map_err(|e| e.to_string())
}
