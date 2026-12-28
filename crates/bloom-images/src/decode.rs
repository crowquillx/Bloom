//! Turning untrusted bytes into pixels within bounds.

use std::fmt;
use std::io::Cursor;

use image::error::ImageError as CodecError;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Pixel, Rgba, RgbaImage};

use crate::{Fit, ImageError, Size};

/// What a source may take while it is decoded for a smaller size, as in Qt's image reader. A small
/// file can claim any dimensions, and scaling needs the whole picture first.
const MAX_SOURCE_BYTES: u64 = 256 * 1024 * 1024;

/// A picture ready for upload: straight-alpha RGBA, eight bits each, rows top to bottom without
/// padding.
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedImage { pub width: u32, pub height: u32, pub rgba: Vec<u8> }

impl fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "DecodedImage({}x{})", self.width, self.height) }
}

/// Decodes `bytes` for `target`, or at full size without one. The result never needs more than
/// `max_bytes`, and never has more pixels than the source.
pub(crate) fn decode(bytes: &[u8], target: Option<(Size, Fit)>, max_bytes: u64) -> Result<DecodedImage, ImageError> {
    check_target(target, max_bytes)?;
    let mut decoder = ImageReader::new(Cursor::new(bytes)).with_guessed_format()
        .map_err(|error| ImageError::Decode(error.to_string()))?
        .into_decoder().map_err(codec_error)?;
    let (width, height) = decoder.dimensions();
    let limit = if target.is_some() { MAX_SOURCE_BYTES.max(max_bytes) } else { max_bytes };
    if (u64::from(width) * u64::from(height)).saturating_mul(4).max(decoder.total_bytes()) > limit { return Err(ImageError::DecodedTooLarge); }
    let mut limits = image::Limits::default();
    // Codecs need scratch space besides the picture.
    limits.max_alloc = Some(limit.saturating_mul(2).max(16 * 1024 * 1024));
    decoder.set_limits(limits).map_err(codec_error)?;
    let picture = DynamicImage::from_decoder(decoder).map_err(codec_error)?;
    if picture.width() == 0 || picture.height() == 0 { return Err(ImageError::Decode("the image is empty".into())); }
    let rgba = match target {
        None => picture.into_rgba8(),
        Some((size, fit)) => if picture.color().has_alpha() {
            fit_alpha(picture.into_rgba8(), size, fit)
        } else {
            DynamicImage::ImageRgb8(fit_to(picture.into_rgb8(), size, fit)).into_rgba8()
        },
    };
    finish(rgba, max_bytes)
}

/// Makes a smaller version of a decoded image.
pub(crate) fn rescale(image: &DecodedImage, size: Size, fit: Fit, max_bytes: u64) -> Result<DecodedImage, ImageError> {
    check_target(Some((size, fit)), max_bytes)?;
    let source = RgbaImage::from_raw(image.width, image.height, image.rgba.clone())
        .ok_or_else(|| ImageError::Decode("the image has the wrong size".into()))?;
    finish(fit_alpha(source, size, fit), max_bytes)
}

fn check_target(target: Option<(Size, Fit)>, max_bytes: u64) -> Result<(), ImageError> {
    match target {
        Some((size, _)) if u64::from(size.width) * u64::from(size.height) > max_bytes / 4 => Err(ImageError::RequestTooLarge),
        _ => Ok(()),
    }
}

fn finish(image: RgbaImage, max_bytes: u64) -> Result<DecodedImage, ImageError> {
    let (width, height) = image.dimensions();
    let rgba = image.into_raw();
    if rgba.len() as u64 > max_bytes { return Err(ImageError::DecodedTooLarge); }
    Ok(DecodedImage { width, height, rgba })
}

fn codec_error(error: CodecError) -> ImageError {
    match error {
        CodecError::Limits(_) => ImageError::DecodedTooLarge,
        error => ImageError::Decode(error.to_string()),
    }
}

/// Scaling mixes neighbours, so colours count by their alpha; otherwise the invisible colour
/// around a logo shows as a fringe.
fn fit_alpha(mut image: RgbaImage, size: Size, fit: Fit) -> RgbaImage {
    if image.pixels().all(|pixel| pixel[3] == 255) { return fit_to(image, size, fit); }
    for Rgba([r, g, b, a]) in image.pixels_mut() {
        for c in [r, g, b] { *c = ((u16::from(*c) * u16::from(*a) + 127) / 255) as u8; }
    }
    let mut image = fit_to(image, size, fit);
    for Rgba([r, g, b, a]) in image.pixels_mut() {
        if *a > 0 { for c in [r, g, b] { *c = ((u16::from(*c) * 255 + u16::from(*a) / 2) / u16::from(*a)).min(255) as u8; } }
    }
    image
}

type Picture<P> = ImageBuffer<P, Vec<u8>>;

fn fit_to<P: Pixel<Subpixel = u8> + 'static>(mut image: Picture<P>, target: Size, fit: Fit) -> Picture<P> {
    let source = Size { width: image.width(), height: image.height() };
    if fit == Fit::Crop {
        let part = largest_with_shape(target, source);
        if part != source {
            let (x, y) = ((source.width - part.width) / 2, (source.height - part.height) / 2);
            image = imageops::crop_imm(&image, x, y, part.width, part.height).to_image();
        }
    }
    let source = Size { width: image.width(), height: image.height() };
    let wanted = match fit {
        Fit::Cover => cover_size(source, target),
        Fit::Crop if source.width > target.width && source.height > target.height => target,
        Fit::Crop => source,
    };
    if wanted == source { return image; }
    resize(&image, wanted).unwrap_or_else(|| imageops::resize(&image, wanted.width, wanted.height, FilterType::Triangle))
}

/// With the processor's vector units, several times as fast as `image` does it.
fn resize<P: Pixel<Subpixel = u8> + 'static>(image: &Picture<P>, wanted: Size) -> Option<Picture<P>> {
    let kind = match P::CHANNEL_COUNT { 3 => PixelType::U8x3, 4 => PixelType::U8x4, _ => return None };
    let from = ImageRef::new(image.width(), image.height(), image.as_raw(), kind).ok()?;
    let mut to = Image::new(wanted.width, wanted.height, kind);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(fast_image_resize::FilterType::Bilinear)).use_alpha(false);
    Resizer::new().resize(&from, &mut to, &options).ok()?;
    Picture::from_raw(wanted.width, wanted.height, to.into_vec())
}

/// The size that covers `target` at the source's shape. A source too small for that keeps its size;
/// the GPU scales it up.
fn cover_size(source: Size, target: Size) -> Size {
    let (sw, sh, tw, th) = (u64::from(source.width), u64::from(source.height), u64::from(target.width), u64::from(target.height));
    let width = th * sw / sh;
    let (width, height) = if width >= tw { (width, th) } else { (tw, tw * sh / sw) };
    if width > sw || height > sh { return source; }
    Size { width: width as u32, height: height as u32 }
}

/// The largest part of `source` shaped like `target`.
fn largest_with_shape(target: Size, source: Size) -> Size {
    let (sw, sh, tw, th) = (u64::from(source.width), u64::from(source.height), u64::from(target.width), u64::from(target.height));
    let width = (sh * tw / th).max(1);
    if width <= sw { Size { width: width as u32, height: source.height } }
    else { Size { width: source.width, height: (sw * th / tw).max(1) as u32 } }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::ImageFormat;

    const LIMIT: u64 = 192 * 1024 * 1024;

    pub(crate) fn encode(image: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.into().write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        encode(RgbaImage::from_pixel(width, height, Rgba([0x3d, 0xae, 0xe9, 255])), ImageFormat::Png)
    }

    /// A portrait in three bands: red, green, blue.
    pub(crate) fn banded(width: u32, height: u32) -> Vec<u8> {
        encode(RgbaImage::from_fn(width, height, |_, y| match y * 3 / height {
            0 => Rgba([255, 0, 0, 255]), 1 => Rgba([0, 255, 0, 255]), _ => Rgba([0, 0, 255, 255]),
        }), ImageFormat::Png)
    }

    fn size(width: u32, height: u32) -> Size { Size { width, height } }

    #[test]
    fn every_format_the_servers_send_decodes() {
        let picture = image::RgbImage::from_pixel(6, 4, image::Rgb([200, 40, 40]));
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Gif] {
            let decoded = decode(&encode(picture.clone(), format), None, LIMIT).unwrap();
            assert_eq!((decoded.width, decoded.height, decoded.rgba.len()), (6, 4, 96), "{format:?}");
            assert!(decoded.rgba[0].abs_diff(200) < 12 && decoded.rgba[3] == 255, "{format:?}");
        }
    }

    #[test]
    fn cover_keeps_the_shape_and_never_enlarges() {
        assert_eq!(cover_size(size(400, 800), size(160, 90)), size(160, 320));
        assert_eq!(cover_size(size(1920, 1080), size(960, 100)), size(960, 540));
        assert_eq!(cover_size(size(100, 100), size(160, 90)), size(100, 100));
        assert_eq!(cover_size(size(1, 10_000), size(10, 10)), size(1, 10_000));
        assert_eq!(cover_size(size(10_000, 1), size(10, 10)), size(10_000, 1));
    }

    #[test]
    fn crop_takes_the_centre_at_the_requested_shape() {
        let bytes = banded(400, 800);
        let cropped = decode(&bytes, Some((size(160, 90), Fit::Crop)), LIMIT).unwrap();
        assert_eq!((cropped.width, cropped.height), (160, 90));
        // Stretching would put the red band at the top and the blue one at the bottom.
        for y in [2, 45, 87] {
            let at = (y * 160 + 80) * 4;
            assert_eq!(cropped.rgba[at..at + 4], [0, 255, 0, 255], "row {y}");
        }
        // Too small to fill the box: the right shape, not enlarged.
        let small = decode(&png(100, 100), Some((size(1600, 900), Fit::Crop)), LIMIT).unwrap();
        assert_eq!((small.width, small.height), (100, 56));
        assert_eq!(largest_with_shape(size(1, 100_000), size(10, 10)), size(1, 10));
    }

    #[test]
    fn transparent_pixels_do_not_tint_their_neighbours() {
        // A white shape on fully transparent black, as most logos are.
        let logo = RgbaImage::from_fn(64, 64, |x, _| if x < 33 { Rgba([255; 4]) } else { Rgba([0; 4]) });
        let small = decode(&encode(logo, ImageFormat::Png), Some((size(16, 16), Fit::Cover)), LIMIT).unwrap();
        assert!(small.rgba.chunks(4).any(|p| p[3] > 0 && p[3] < 255), "the edge should be soft");
        for pixel in small.rgba.chunks(4).filter(|pixel| pixel[3] > 8) { assert!(pixel[..3].iter().all(|c| *c > 240), "{pixel:?}"); }
    }

    #[test]
    fn truncated_and_foreign_bytes_are_errors() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Gif] {
            let picture = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, (x * y) as u8]));
            let bytes = encode(picture, format);
            // Any prefix must come back, as an error or a partly filled picture, without a panic.
            for end in (0..bytes.len()).step_by((bytes.len() / 60).max(1)) {
                if let Ok(image) = decode(&bytes[..end], None, LIMIT) { assert_eq!(image.rgba.len(), 64 * 64 * 4, "{format:?} cut at {end}"); }
            }
            assert!(matches!(decode(&bytes[..10], None, LIMIT), Err(ImageError::Decode(_))), "{format:?}");
        }
        for bytes in [&b""[..], b"not an image", b"<html>Sign in</html>"] { assert!(matches!(decode(bytes, None, LIMIT), Err(ImageError::Decode(_)))); }
    }

    /// A PNG header that claims `width` x `height` followed by almost no data.
    fn bomb(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = png(1, 1);
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        let mut crc = u32::MAX;
        for byte in &bytes[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 { crc = if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 }; }
        }
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        bytes
    }

    #[test]
    fn decompression_bombs_are_refused_before_decoding() {
        for (width, height) in [(60_000, 60_000), (i32::MAX as u32, 1), (100_000, 100_000)] {
            for target in [None, Some((size(300, 450), Fit::Cover))] {
                let result = decode(&bomb(width, height), target, LIMIT);
                assert!(matches!(result, Err(ImageError::DecodedTooLarge)), "{width}x{height} {target:?}: {result:?}");
            }
        }
        // Highly compressible, valid, and past the limit.
        assert_eq!(decode(&png(400, 400), None, 1024), Err(ImageError::DecodedTooLarge));
        assert_eq!(decode(&png(8, 8), Some((size(100, 100), Fit::Cover)), 1024), Err(ImageError::RequestTooLarge));
    }

    #[test]
    fn a_decoded_image_scales_like_its_file() {
        let bytes = banded(400, 800);
        let full = decode(&bytes, None, LIMIT).unwrap();
        for fit in [Fit::Cover, Fit::Crop] {
            assert_eq!(rescale(&full, size(160, 90), fit, LIMIT).unwrap(), decode(&bytes, Some((size(160, 90), fit)), LIMIT).unwrap());
        }
    }
}
