//! Shared bounded image decoding. No filesystem, HTTP or provider clients.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use std::io::Cursor;

/// Original encoded raster, before EXIF orientation, resizing or preview conversion.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ImageMetadata {
    pub format: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: usize,
    pub sha256: String,
}

impl ImageMetadata {
    pub fn inspect(mime: &str, bytes: &[u8]) -> Result<Self, &'static str> {
        let (width, height) = decoder(mime, bytes)?.dimensions();
        Ok(Self {
            format: mime.strip_prefix("image/").ok_or(INVALID)?.to_string(),
            mime_type: mime.to_string(),
            width,
            height,
            size_bytes: bytes.len(),
            sha256: Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        })
    }
}

const INVALID: &str = "Invalid or oversized raster image";
const MAX_PIXELS: u64 = 24_000_000;
const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;

/// Require agreement between the declared raster type, signature and decoder.
/// Check dimensions before allocating pixels for the first frame.
pub fn decode(
    mime: &str,
    bytes: &[u8],
) -> Result<(DynamicImage, image::metadata::Orientation), &'static str> {
    let mut decoder = decoder(mime, bytes)?;
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    let image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    Ok((image, orientation))
}

fn decoder<'a>(mime: &str, bytes: &'a [u8]) -> Result<impl ImageDecoder + 'a, &'static str> {
    let format = ImageFormat::from_mime_type(mime).ok_or(INVALID)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
    ) || image::guess_format(bytes).ok() != Some(format)
    {
        return Err(INVALID);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        return Err(INVALID);
    }
    Ok(decoder)
}
