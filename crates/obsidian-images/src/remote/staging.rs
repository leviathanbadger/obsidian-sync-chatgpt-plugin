//! One uncached transfer. Never forward signed URLs to a review provider.
use super::{Failure, Picture, Url, fetch, policy};
use std::io::Cursor;

fn parse(raw: &str) -> Option<Url> {
    if raw.len() > 16_384
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let authority = raw.split_once("://")?.1.split(['/', '?', '#']).next()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.port().is_some()
        || authority.is_empty()
        || authority.contains('@')
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url
            .domain()
            .is_some_and(|host| !policy::valid_name(host, false))
    {
        return None;
    }
    Some(url)
}

/// Call on a blocking worker with a Tokio handle. All DNS answers and the
/// actual peer must be public. Private vault pins never apply to this input.
pub fn fetch_attachment(raw: &str) -> Result<Picture, &'static str> {
    let url = parse(raw).ok_or(
        "Expected a public HTTP(S) image URL on its default port, without credentials or fragment",
    )?;
    let picture = fetch(url, None, true).map_err(|e| match e {
        Failure::Denied => "Image destination is not public",
        Failure::Invalid => "Invalid or oversized raster image or unsupported content type",
        Failure::TooLarge => "Image exceeds 8 MiB",
        Failure::Busy => "Image decoder busy. Retry shortly",
        Failure::Status(_) => "Image server did not return HTTP 200. Redirects are disabled",
        _ => "Image download failed",
    })?;
    static_image(&picture)?;
    Ok(picture)
}

// The common decoder validates only the first frame. Never report a clean
// review for an animation on the strength of that frame.
fn static_image(picture: &Picture) -> Result<(), &'static str> {
    use image::codecs::{png::PngDecoder, webp::WebPDecoder};
    let bytes = Cursor::new(&picture.bytes);
    let still = match picture.mime {
        "image/png" => {
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(128 * 1024 * 1024);
            picture.bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
                && PngDecoder::with_limits(bytes, limits)
                    .and_then(|d| d.is_apng())
                    .is_ok_and(|animated| !animated)
        }
        "image/webp" => {
            picture.bytes.get(4..8).is_some_and(|size| {
                u32::from_le_bytes(size.try_into().unwrap()) as usize == picture.bytes.len() - 8
            }) && WebPDecoder::new(bytes).is_ok_and(|d| !d.has_animation())
        }
        "image/jpeg" => picture.bytes.ends_with(&[0xff, 0xd9]),
        _ => false,
    };
    still
        .then_some(())
        .ok_or("Stage a still PNG, JPEG or WebP image")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn staging_accepts_binary_content_only_after_validation() {
        use base64::prelude::*;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::{Duration, timeout};
        let fixture = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC";
        let png = BASE64_STANDARD.decode(fixture).unwrap();
        for (mime, content, staging, valid) in [
            ("application/octet-stream", png.as_slice(), true, true),
            ("image/png", png.as_slice(), true, true),
            ("application/octet-stream", png.as_slice(), false, false),
            ("image/jpeg", png.as_slice(), true, false),
            ("image/png", &png[..12], true, false),
            ("application/octet-stream", b"<svg/>", true, false),
        ] {
            // Inject a loopback pin below URL policy for this transport fixture only.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let url = Url::parse(&format!("http://fixture.test:{}/image", addr.port())).unwrap();
            let request = tokio::task::spawn_blocking(move || fetch(url, Some(addr.ip()), staging));
            timeout(Duration::from_secs(5), async {
                let (mut socket,_) = listener.accept().await.unwrap();
                let mut buf = [0;2048];
                assert!(socket.read(&mut buf).await.unwrap()>0);
                let headers=format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",content.len());
                socket.write_all(headers.as_bytes()).await.unwrap();
                socket.write_all(content).await.unwrap();
            }).await.unwrap();
            let result = request.await.unwrap();
            if valid {
                let mut image = result.unwrap();
                static_image(&image).unwrap();
                assert_eq!(image.bytes, png);
                image.bytes.extend_from_slice(b"unexpected trailer");
                assert!(static_image(&image).is_err());
            } else {
                assert!(matches!(result, Err(Failure::Invalid)));
            }
        }
    }

    #[test]
    fn public_urls_need_no_signature_but_cannot_override_authority() {
        for url in [
            "https://example.org/a.png",
            "https://files.example.org/a?sig=a%2Bb%3D",
            "http://example.org/img",
        ] {
            assert_eq!(parse(url).unwrap().as_str(), url);
        }
        for url in [
            "file:///etc/passwd",
            "data:image/jpeg,xx",
            "https://example.org:8443/a",
            "https://u@example.org/a",
            "http://x.svc/a",
            "https://localhost",
            "http://a.local",
            "http://svc",
            "http:///example.org",
            "https://example.org/#x",
            "https://example.org\\@x",
            "https://example.org/\na",
        ] {
            assert!(parse(url).is_none());
        }
    }
    #[tokio::test]
    async fn no_local_address_even_in_alternate_numeric_forms() {
        for raw in [
            "http://127.1",
            "http://0x7f000001",
            "http://169.254.169.254",
            "https://[::1]",
            "http://[::ffff:192.168.0.1]",
        ] {
            assert_eq!(
                policy::resolve(&parse(raw).unwrap(), None).await,
                Err(Failure::Denied)
            );
        }
    }
}
