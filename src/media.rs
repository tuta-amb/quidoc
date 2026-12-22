//! Opt-in local image decoding, never network access.

use image::{ImageReader, Limits, RgbaImage};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
};

const MAX_FILE: u64 = 12 * 1024 * 1024;

pub fn local_relative(source: &str) -> Option<PathBuf> {
    let file = source.split(['?', '#']).next()?;
    let file = percent_encoding::percent_decode_str(file)
        .decode_utf8()
        .ok()?;
    if file.is_empty() || file.contains([':', '\\']) || file.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(file.as_ref());
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(path.to_path_buf())
}

pub fn load(root: &Path, source: &str) -> Option<RgbaImage> {
    let path = root.join(local_relative(source)?).canonicalize().ok()?;
    if !path.starts_with(root) {
        return None;
    }
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    decode(io::Cursor::new(bytes))
}

fn decode(bytes: Cursor<Vec<u8>>) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(bytes).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(if image.width() > 960 || image.height() > 960 {
        image.thumbnail(960, 960).into_rgba8()
    } else {
        image.into_rgba8()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relative_image_paths() {
        for rejected in [
            "https://example.org/a.png",
            "//example.org/a.png",
            "../a.png",
            "/a.png",
            "foo/%2e%2e/a.png",
            "foo%5c..%5ca.png",
            "C%3A/a.png",
            "x%00.png",
        ] {
            assert!(local_relative(rejected).is_none(), "accepted {rejected}");
        }
        assert_eq!(
            local_relative("images/a%20b.png?size=1"),
            Some(PathBuf::from("images").join("a b.png"))
        );
    }
}
