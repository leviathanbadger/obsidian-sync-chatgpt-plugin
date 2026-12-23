//! Shared bounded image decoding. No filesystem, HTTP or provider clients.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

const INVALID: &str = "Invalid or oversized raster image";
const MAX_PIXELS: u64 = 24_000_000;
const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;

/// Require agreement between the declared raster type, signature and decoder.
/// Check dimensions before allocating pixels for the first frame.
pub fn decode(
    mime: &str,
    bytes: &[u8],
) -> Result<(DynamicImage, image::metadata::Orientation), &'static str> {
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
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        return Err(INVALID);
    }
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    let image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    Ok((image, orientation))
}
