//! Bounded, local display previews. Never used by the analysis or cache paths.
use crate::Picture;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{io::Cursor, sync::Mutex};

const EDGE: u32 = 1024;
const MAX_PIXELS: u64 = 24_000_000;
const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;
const INVALID: &str =
    "Cannot preview this image. Try original on a client that supports large responses.";

// Prevent simultaneous decodes from multiplying the memory budget. Fail
// promptly instead of queuing requests that each retain up to 8 MiB.
static DECODER: Mutex<()> = Mutex::new(());

pub struct Preview {
    pub picture: Picture,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

impl Picture {
    pub fn preview(&self) -> Result<Preview, &'static str> {
        let _permit = DECODER
            .try_lock()
            .map_err(|_| "Image preview busy. Retry shortly.")?;
        render(self)
    }
}

fn render(picture: &Picture) -> Result<Preview, &'static str> {
    let (mut image, orientation) = decode(picture)?;
    let (w, h) = (image.width(), image.height());
    if w.max(h) > EDGE {
        image = image.thumbnail(EDGE, EDGE);
    }
    image.apply_orientation(orientation);
    // At most 4 MiB of uncompressed pixels. Keep alpha and discard metadata.
    let image = image.into_rgba8();
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(|_| INVALID)?;
    Ok(Preview {
        width: image.width(),
        height: image.height(),
        source_width: w,
        source_height: h,
        picture: Picture {
            mime: "image/png",
            bytes: bytes.into_inner(),
        },
    })
}

// Validate compressed bytes before storing or returning a remote response.
pub(crate) fn validate_download(picture: &Picture) -> Result<(), crate::remote::Failure> {
    use crate::remote::Failure;
    let _permit = DECODER.try_lock().map_err(|_| Failure::Busy)?;
    decode(picture).map(|_| ()).map_err(|_| Failure::Invalid)
}

fn decode(picture: &Picture) -> Result<(DynamicImage, image::metadata::Orientation), &'static str> {
    let format = ImageFormat::from_mime_type(picture.mime).ok_or(INVALID)?;
    let mut reader = ImageReader::with_format(Cursor::new(&picture.bytes), format);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_preview_keeps_shape_alpha_and_small_sizes() {
        for (w, h) in [(2048, 1024), (100, 50)] {
            let original = image::RgbaImage::from_pixel(w, h, image::Rgba([25, 75, 125, 150]));
            let mut buf = Cursor::new(Vec::new());
            original.write_to(&mut buf, ImageFormat::Png).unwrap();
            let preview = render(&Picture {
                mime: "image/png",
                bytes: buf.into_inner(),
            })
            .unwrap();
            assert_eq!((preview.source_width, preview.source_height), (w, h));
            let result = image::load_from_memory(&preview.picture.bytes)
                .unwrap()
                .into_rgba8();
            assert_eq!(result.dimensions(), (w.min(EDGE), h.min(EDGE / 2)));
            assert_eq!(result.get_pixel(0, 0), original.get_pixel(0, 0));
        }
    }

    #[test]
    fn refuse_corrupt_and_oversized_inputs() {
        assert!(
            render(&Picture {
                mime: "image/png",
                bytes: vec![0; 128]
            })
            .is_err()
        );
        // A tiny GIF can declare a huge logical screen.
        let bytes = b"GIF89a\xff\x1f\xff\x1f\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;".to_vec();
        let reader = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Gif);
        assert_eq!(reader.into_dimensions().unwrap(), (8191, 8191));
        assert!(
            render(&Picture {
                mime: "image/gif",
                bytes
            })
            .is_err()
        );
    }
}
