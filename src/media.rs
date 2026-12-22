//! Opt-in image loading and bounded decoding.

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

pub fn web_url(source: &str) -> bool {
    let Some((scheme, rest)) = source.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https")
        || source.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.contains(['@', '\\'])
}

pub fn web_client() -> ureq::Agent {
    use std::time::Duration;
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(3)
        .timeout_global(Some(Duration::from_secs(6)))
        .max_response_header_size(24 * 1024)
        .user_agent("quidoc/0.1")
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

pub fn load_web(client: &ureq::Agent, source: &str) -> Option<RgbaImage> {
    if !web_url(source) {
        return None;
    }
    let mut response = client
        .get(source)
        .header("Accept", "image/png,image/jpeg,image/gif,image/webp")
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    decode(Cursor::new(bytes))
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
    #[test]
    fn only_credential_free_https_image_urls() {
        assert!(web_url("HTTPS://example.org/pic.png"));
        assert!(!web_url("http://example.org/pic.png"));
        assert!(!web_url("https://a:b@example.org/pic.png"));
        assert!(!web_url("https:///foo.png"));
    }
}
