use crate::probe::{ImageMime, probe_image};
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, MulDiv, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::metadata::Orientation;
use image::{ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits, RgbaImage};
use std::io::Cursor;

pub const DEFAULT_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_DECODED_DIM: u32 = 16_384;
pub const DEFAULT_MAX_DECODED_PIXELS: u64 = 64_000_000;
pub const UPLOAD_MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
pub const UPLOAD_MAX_DECODED_DIM: u32 = 65_536;
pub const UPLOAD_MAX_DECODED_PIXELS: u64 = 256_000_000;
pub const DEFAULT_RESIZE_MAX_DIM: u32 = 2_000;
pub const DEFAULT_RESIZE_MAX_BYTES: usize = 3 * 1024 * 1024;
pub const DEFAULT_JPEG_QUALITY: u8 = 85;

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0usize;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc = CRC32_TABLE[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

pub(crate) fn extract_complete_png_len(bytes: &[u8]) -> Option<usize> {
    const SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 33 || bytes[..8] != SIG {
        return None;
    }
    let mut offset = 8usize;
    let mut saw_ihdr = false;
    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let data_end = offset.checked_add(8)?.checked_add(len)?;
        let crc_end = data_end.checked_add(4)?;
        if crc_end > bytes.len() {
            return None;
        }
        if !saw_ihdr {
            if chunk_type != b"IHDR" || len != 13 {
                return None;
            }
            saw_ihdr = true;
        }
        let expected_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32_ieee(&bytes[offset + 4..data_end]) != expected_crc {
            return None;
        }
        if chunk_type == b"IEND" {
            return (len == 0).then_some(crc_end);
        }
        offset = crc_end;
    }
    None
}

fn validate_complete_png(bytes: &[u8]) -> bool {
    extract_complete_png_len(bytes) == Some(bytes.len())
}

fn validate_complete_jpeg(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return false;
    }
    let mut offset = 2usize;
    let mut saw_sos = false;
    while offset < bytes.len() {
        if bytes[offset] != 0xFF {
            return false;
        }
        while offset < bytes.len() && bytes[offset] == 0xFF {
            offset += 1;
        }
        if offset >= bytes.len() {
            return false;
        }
        let marker = bytes[offset];
        offset += 1;
        if marker == 0xD9 {
            return saw_sos;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if offset + 2 > bytes.len() {
            return false;
        }
        let seg_len = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        if seg_len < 2 || offset + seg_len > bytes.len() {
            return false;
        }
        offset += seg_len;
        if marker == 0xDA {
            saw_sos = true;
            let mut found_next_marker = false;
            while offset < bytes.len() {
                if bytes[offset] != 0xFF {
                    offset += 1;
                    continue;
                }
                let ff_start = offset;
                while offset < bytes.len() && bytes[offset] == 0xFF {
                    offset += 1;
                }
                if offset >= bytes.len() {
                    return false;
                }
                let next = bytes[offset];
                if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                    offset += 1;
                    continue;
                }
                offset = ff_start;
                found_next_marker = true;
                break;
            }
            if !found_next_marker {
                return false;
            }
        }
    }
    false
}

fn skip_gif_subblocks_strict(bytes: &[u8], mut offset: usize) -> Option<usize> {
    while offset < bytes.len() {
        let size = bytes[offset] as usize;
        offset += 1;
        if size == 0 {
            return Some(offset);
        }
        offset = offset.checked_add(size)?;
        if offset > bytes.len() {
            return None;
        }
    }
    None
}

fn validate_complete_gif(bytes: &[u8]) -> bool {
    if bytes.len() < 14 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return false;
    }
    let packed = bytes[10];
    let mut offset = 13usize;
    if packed & 0x80 != 0 {
        let gct_size = 3usize * (1usize << ((packed & 0x07) + 1));
        let Some(next) = offset.checked_add(gct_size) else {
            return false;
        };
        if next > bytes.len() {
            return false;
        }
        offset = next;
    }
    let mut saw_image = false;
    while offset < bytes.len() {
        match bytes[offset] {
            0x3B => return saw_image,
            0x2C => {
                if offset + 10 > bytes.len() {
                    return false;
                }
                let img_packed = bytes[offset + 9];
                offset += 10;
                if img_packed & 0x80 != 0 {
                    let lct_size = 3usize * (1usize << ((img_packed & 0x07) + 1));
                    let Some(next) = offset.checked_add(lct_size) else {
                        return false;
                    };
                    if next > bytes.len() {
                        return false;
                    }
                    offset = next;
                }
                if offset >= bytes.len() {
                    return false;
                }
                offset += 1; // LZW minimum code size
                let Some(next) = skip_gif_subblocks_strict(bytes, offset) else {
                    return false;
                };
                offset = next;
                saw_image = true;
            }
            0x21 => {
                if offset + 2 > bytes.len() {
                    return false;
                }
                let Some(next) = skip_gif_subblocks_strict(bytes, offset + 2) else {
                    return false;
                };
                offset = next;
            }
            _ => return false,
        }
    }
    false
}

fn validate_complete_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 20 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if riff_size < 12 {
        return false;
    }
    let Some(riff_end) = riff_size.checked_add(8) else {
        return false;
    };
    if riff_end > bytes.len() {
        return false;
    }
    let mut offset = 12usize;
    let mut chunk_count = 0usize;
    while offset < riff_end {
        if offset + 8 > riff_end {
            return false;
        }
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let Some(data_end) = offset
            .checked_add(8)
            .and_then(|v| v.checked_add(chunk_size))
        else {
            return false;
        };
        if data_end > riff_end {
            return false;
        }
        let Some(padded_end) = data_end.checked_add(chunk_size & 1) else {
            return false;
        };
        offset = if padded_end <= riff_end {
            padded_end
        } else {
            data_end
        };
        chunk_count += 1;
    }
    chunk_count > 0 && offset == riff_end
}

fn validate_complete_bmp(bytes: &[u8]) -> bool {
    if bytes.len() < 26 || &bytes[..2] != b"BM" {
        return false;
    }
    let file_size = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as usize;
    file_size == 0 || file_size <= bytes.len()
}

pub(crate) fn has_complete_container(bytes: &[u8], mime: ImageMime) -> bool {
    match mime {
        ImageMime::Png => validate_complete_png(bytes),
        ImageMime::Jpeg => validate_complete_jpeg(bytes),
        ImageMime::Gif => validate_complete_gif(bytes),
        ImageMime::Webp => validate_complete_webp(bytes),
        ImageMime::Bmp => validate_complete_bmp(bytes),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ResizeConfig {
    pub max_width: u32,
    pub max_height: u32,
    pub max_bytes: usize,
    pub jpeg_quality: u8,
}

impl Default for ResizeConfig {
    fn default() -> Self {
        Self {
            max_width: DEFAULT_RESIZE_MAX_DIM,
            max_height: DEFAULT_RESIZE_MAX_DIM,
            max_bytes: DEFAULT_RESIZE_MAX_BYTES,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResizedImageOutput {
    pub bytes: Vec<u8>,
    pub mime: ImageMime,
    pub original_width: u32,
    pub original_height: u32,
    pub width: u32,
    pub height: u32,
    pub was_resized: bool,
}

/// Decode any supported image format to upright RGBA8 with container validation,
/// EXIF orientation normalization, and hard dimension/memory limits.
pub fn decode_rgba(
    bytes: &[u8],
    max_input_bytes: usize,
    max_decoded_dim: u32,
    max_decoded_pixels: u64,
) -> Option<(RgbaImage, ImageMime)> {
    if bytes.is_empty() || bytes.len() > max_input_bytes {
        return None;
    }
    let probed = probe_image(bytes)?;
    if probed.width_px == 0
        || probed.height_px == 0
        || probed.width_px > max_decoded_dim
        || probed.height_px > max_decoded_dim
        || (probed.width_px as u64) * (probed.height_px as u64) > max_decoded_pixels
    {
        return None;
    }
    if !has_complete_container(bytes, probed.mime) {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let mime = ImageMime::from_image_format(format)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_decoded_dim);
    limits.max_image_height = Some(max_decoded_dim);
    limits.max_alloc = Some(max_decoded_pixels.saturating_mul(8));
    reader.limits(limits);

    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    Some((decoded.to_rgba8(), mime))
}

/// Premultiplied-alpha SIMD resize via `fast_image_resize`.
pub fn resize_rgba(src: &RgbaImage, dst_w: u32, dst_h: u32) -> Option<RgbaImage> {
    let target_w = dst_w.max(1);
    let target_h = dst_h.max(1);
    if src.width() == target_w && src.height() == target_h {
        return Some(src.clone());
    }

    let mut src_buf = src.as_raw().to_vec();
    let mut src_img =
        FirImage::from_slice_u8(src.width(), src.height(), &mut src_buf, PixelType::U8x4).ok()?;
    let mul_div = MulDiv::default();
    mul_div.multiply_alpha_inplace(&mut src_img).ok()?;

    let mut dst_img = FirImage::new(target_w, target_h, PixelType::U8x4);
    let downscale_ratio =
        (src.width() as f64 / target_w as f64).max(src.height() as f64 / target_h as f64);
    let algorithm = if downscale_ratio >= 2.0 {
        ResizeAlg::Convolution(FilterType::Box)
    } else if downscale_ratio > 1.0 {
        ResizeAlg::Convolution(FilterType::Lanczos3)
    } else {
        ResizeAlg::Convolution(FilterType::Bilinear)
    };
    let mut resizer = Resizer::new();
    resizer
        .resize(
            &src_img,
            &mut dst_img,
            &ResizeOptions::new().resize_alg(algorithm),
        )
        .ok()?;
    mul_div.divide_alpha_inplace(&mut dst_img).ok()?;

    RgbaImage::from_raw(target_w, target_h, dst_img.into_vec())
}

pub fn encode_png(rgba: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ColorType::Rgba8.into(),
        )
        .ok()?;
    Some(out)
}

fn encode_jpeg(rgba: &RgbaImage, quality: u8) -> Option<Vec<u8>> {
    // Composite alpha over white for JPEG output.
    let mut rgb = Vec::with_capacity((rgba.width() as usize) * (rgba.height() as usize) * 3);
    for px in rgba.as_raw().as_chunks::<4>().0 {
        let a = px[3] as u32;
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else {
            let inv = 255 - a;
            rgb.push(((px[0] as u32 * a + 255 * inv + 127) / 255) as u8);
            rgb.push(((px[1] as u32 * a + 255 * inv + 127) / 255) as u8);
            rgb.push(((px[2] as u32 * a + 255 * inv + 127) / 255) as u8);
        }
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
        .write_image(&rgb, rgba.width(), rgba.height(), ColorType::Rgb8.into())
        .ok()?;
    Some(out)
}

fn pick_best_encoded(rgba: &RgbaImage, jpeg_quality: u8) -> Option<(Vec<u8>, ImageMime)> {
    let png = encode_png(rgba);
    let jpg = encode_jpeg(rgba, jpeg_quality);
    match (png, jpg) {
        (Some(p), Some(j)) => {
            if p.len() <= j.len() {
                Some((p, ImageMime::Png))
            } else {
                Some((j, ImageMime::Jpeg))
            }
        }
        (Some(p), None) => Some((p, ImageMime::Png)),
        (None, Some(j)) => Some((j, ImageMime::Jpeg)),
        (None, None) => None,
    }
}

/// Decode any supported image format (PNG, JPEG, GIF, WebP, BMP) and re-encode as upright RGBA8 PNG.
pub fn convert_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (rgba, _) = decode_rgba(
        bytes,
        UPLOAD_MAX_INPUT_BYTES,
        UPLOAD_MAX_DECODED_DIM,
        UPLOAD_MAX_DECODED_PIXELS,
    )?;
    encode_png(&rgba)
}

/// Resize and re-encode an image to fit dimension and encoded byte budgets.
pub fn resize_for_upload(bytes: &[u8], config: ResizeConfig) -> Option<ResizedImageOutput> {
    let max_w = config.max_width.max(1);
    let max_h = config.max_height.max(1);
    let max_bytes = config.max_bytes;
    if max_bytes == 0 {
        return None;
    }

    // Always validate container completeness, decode pixels, and normalize EXIF orientation
    // before returning so malformed/truncated payloads are rejected and dimensions are upright.
    let (source, mime) = decode_rgba(
        bytes,
        UPLOAD_MAX_INPUT_BYTES,
        UPLOAD_MAX_DECODED_DIM,
        UPLOAD_MAX_DECODED_PIXELS,
    )?;
    let orig_w = source.width();
    let orig_h = source.height();

    // Passthrough when already a model-friendly format within all limits (preserves animation and EXIF).
    if mime != ImageMime::Bmp && orig_w <= max_w && orig_h <= max_h && bytes.len() <= max_bytes {
        return Some(ResizedImageOutput {
            bytes: bytes.to_vec(),
            mime,
            original_width: orig_w,
            original_height: orig_h,
            width: orig_w,
            height: orig_h,
            was_resized: false,
        });
    }

    // Neither a valid PNG (min ~67 bytes) nor a valid JPEG (min ~100+ bytes) can fit below 64 bytes.
    if max_bytes < 64 {
        return None;
    }

    let fit_scale = 1.0f64
        .min(max_w as f64 / orig_w as f64)
        .min(max_h as f64 / orig_h as f64);
    let mut current_w = ((orig_w as f64 * fit_scale).round() as u32).clamp(1, max_w);
    let mut current_h = ((orig_h as f64 * fit_scale).round() as u32).clamp(1, max_h);

    let initial_quality = config.jpeg_quality.clamp(1, 100);
    let lower_qualities: Vec<u8> = [85, 70, 55, 40]
        .into_iter()
        .filter(|&q| q < initial_quality)
        .collect();
    let prefer_lossless_png = mime != ImageMime::Jpeg;

    loop {
        let resized = resize_rgba(&source, current_w, current_h)?;

        if prefer_lossless_png {
            // Preserve transparency and lossless sharpness for PNG/WebP/GIF/BMP whenever PNG fits.
            if let Some(png) = encode_png(&resized)
                && png.len() <= max_bytes
            {
                return Some(ResizedImageOutput {
                    bytes: png,
                    mime: ImageMime::Png,
                    original_width: orig_w,
                    original_height: orig_h,
                    width: current_w,
                    height: current_h,
                    was_resized: true,
                });
            }
            if let Some(jpg) = encode_jpeg(&resized, initial_quality)
                && jpg.len() <= max_bytes
            {
                return Some(ResizedImageOutput {
                    bytes: jpg,
                    mime: ImageMime::Jpeg,
                    original_width: orig_w,
                    original_height: orig_h,
                    width: current_w,
                    height: current_h,
                    was_resized: true,
                });
            }
        } else if let Some((candidate, out_mime)) = pick_best_encoded(&resized, initial_quality)
            && candidate.len() <= max_bytes
        {
            return Some(ResizedImageOutput {
                bytes: candidate,
                mime: out_mime,
                original_width: orig_w,
                original_height: orig_h,
                width: current_w,
                height: current_h,
                was_resized: true,
            });
        }

        for &q in &lower_qualities {
            if let Some(jpg) = encode_jpeg(&resized, q)
                && jpg.len() <= max_bytes
            {
                return Some(ResizedImageOutput {
                    bytes: jpg,
                    mime: ImageMime::Jpeg,
                    original_width: orig_w,
                    original_height: orig_h,
                    width: current_w,
                    height: current_h,
                    was_resized: true,
                });
            }
        }

        if current_w == 1 && current_h == 1 {
            break;
        }

        let mut next_w = if current_w == 1 {
            1
        } else {
            ((current_w as f64 * 0.75).floor() as u32).max(1)
        };
        let mut next_h = if current_h == 1 {
            1
        } else {
            ((current_h as f64 * 0.75).floor() as u32).max(1)
        };
        if next_w == current_w && current_w > 1 {
            next_w = current_w - 1;
        }
        if next_h == current_h && current_h > 1 {
            next_h = current_h - 1;
        }
        current_w = next_w;
        current_h = next_h;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, ImageBuffer, Rgba};

    /// Inject a minimal valid EXIF APP1 segment with the given TIFF orientation tag (1..=8).
    fn encode_jpeg_with_exif_orientation(rgba: &RgbaImage, orientation: u16) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((rgba.width() as usize) * (rgba.height() as usize) * 3);
        for px in rgba.as_raw().as_chunks::<4>().0 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }
        // Minimal little-endian TIFF header + IFD0 with 1 entry: tag 0x0112 (Orientation), SHORT (3), count 1.
        let mut exif = Vec::new();
        exif.extend_from_slice(b"II"); // Little endian
        exif.extend_from_slice(&42u16.to_le_bytes());
        exif.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
        exif.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        exif.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
        exif.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        exif.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        exif.extend_from_slice(&orientation.to_le_bytes());
        exif.extend_from_slice(&0u16.to_le_bytes()); // padding
        exif.extend_from_slice(&0u32.to_le_bytes()); // next IFD offset = 0

        let mut out = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut out, 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(&rgb, rgba.width(), rgba.height(), ColorType::Rgb8.into())
            .unwrap();
        out
    }

    #[test]
    fn resizes_oversized_png_and_webp_within_budget() {
        let mut img = ImageBuffer::new(400, 300);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([
                ((x * 3) % 256) as u8,
                ((y * 5) % 256) as u8,
                ((x + y) % 256) as u8,
                255,
            ]);
        }
        let mut webp = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut webp, image::ImageFormat::WebP)
            .unwrap();
        let webp_bytes = webp.into_inner();

        let resized = resize_for_upload(
            &webp_bytes,
            ResizeConfig {
                max_width: 120,
                max_height: 120,
                max_bytes: 64 * 1024,
                jpeg_quality: 85,
            },
        )
        .expect("should resize static webp");
        assert!(resized.was_resized);
        assert!(resized.width <= 120 && resized.height <= 120);
        assert!(resized.bytes.len() <= 64 * 1024);
    }

    #[test]
    fn rejects_malformed_and_truncated_images_even_within_limits() {
        const MALFORMED_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wCEAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRQBAwQEBQQFCQUFCRQNCw0UFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFP/AABEIAAIAAgMBEQACEQEDEQH/xAGiAAABBQEBAQEBAQAAAAAAAAAAAQIDBAUGBwgJCgsQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+gEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoLEQACAQIEBAMEBwUEBAABAncAAQIDEQQFITEGEkFRB2FxEyIygQgUQpGhscEJIzNS8BVictEKFiQ04SXxFxgZGiYnKCkqNTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqCg4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2dri4+Tl5ufo6ery8/T19vf4+fr/2gAMAwEAAhEDEQA/APz3r/VM+HP/2Q==";
        let malformed_jpeg = base64::engine::general_purpose::STANDARD
            .decode(MALFORMED_JPEG_B64)
            .unwrap();
        assert!(resize_for_upload(&malformed_jpeg, ResizeConfig::default()).is_none());
        assert!(convert_to_png(&malformed_jpeg).is_none());

        // PNG with valid IDAT pixels but missing final 4 bytes of IEND chunk.
        let valid_png =
            encode_png(&ImageBuffer::from_pixel(8, 8, Rgba([10, 20, 30, 255]))).unwrap();
        let truncated_iend = valid_png[..valid_png.len() - 4].to_vec();
        assert!(probe_image(&truncated_iend).is_some());
        assert!(resize_for_upload(&truncated_iend, ResizeConfig::default()).is_none());
        assert!(convert_to_png(&truncated_iend).is_none());

        // PNG with valid IDAT pixels and corrupted IEND CRC32.
        let mut corrupt_iend_crc = valid_png.clone();
        let last = corrupt_iend_crc.len() - 1;
        corrupt_iend_crc[last] ^= 0xFF;
        assert!(resize_for_upload(&corrupt_iend_crc, ResizeConfig::default()).is_none());
        assert!(convert_to_png(&corrupt_iend_crc).is_none());

        // JPEG truncated right before EOI (FF D9).
        let valid_jpeg =
            encode_jpeg(&ImageBuffer::from_pixel(8, 8, Rgba([200, 40, 20, 255])), 85).unwrap();
        let truncated_jpeg = valid_jpeg[..valid_jpeg.len() - 2].to_vec();
        assert!(resize_for_upload(&truncated_jpeg, ResizeConfig::default()).is_none());
        assert!(convert_to_png(&truncated_jpeg).is_none());

        // GIF missing its 0x3B trailer.
        let mut gif_buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(ImageBuffer::from_pixel(4, 4, Rgba([1, 2, 3, 255])))
            .write_to(&mut gif_buf, image::ImageFormat::Gif)
            .unwrap();
        let valid_gif = gif_buf.into_inner();
        let truncated_gif = valid_gif[..valid_gif.len() - 1].to_vec();
        assert!(resize_for_upload(&truncated_gif, ResizeConfig::default()).is_none());

        // WebP with truncated RIFF body.
        let mut webp_buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(ImageBuffer::from_pixel(4, 4, Rgba([1, 2, 3, 255])))
            .write_to(&mut webp_buf, image::ImageFormat::WebP)
            .unwrap();
        let valid_webp = webp_buf.into_inner();
        let truncated_webp = valid_webp[..valid_webp.len() - 2].to_vec();
        assert!(resize_for_upload(&truncated_webp, ResizeConfig::default()).is_none());
    }

    #[test]
    fn preserves_jpeg_exif_orientation_on_probe_resize_and_convert() {
        // 300x150 raw raster with top-left quadrant red and the rest blue, tagged EXIF Orientation 6 (90° CW).
        // Upright display is 150x300 with top-right quadrant red.
        let mut raw = ImageBuffer::from_pixel(300, 150, Rgba([10, 20, 220, 255]));
        for y in 0..75 {
            for x in 0..150 {
                raw.put_pixel(x, y, Rgba([230, 20, 20, 255]));
            }
        }
        let jpeg = encode_jpeg_with_exif_orientation(&raw, 6);

        let probed = probe_image(&jpeg).expect("should probe EXIF-rotated JPEG");
        assert_eq!((probed.width_px, probed.height_px), (150, 300));

        let converted = convert_to_png(&jpeg).expect("should convert EXIF-rotated JPEG to PNG");
        let (decoded_png, _) = decode_rgba(
            &converted,
            UPLOAD_MAX_INPUT_BYTES,
            UPLOAD_MAX_DECODED_DIM,
            UPLOAD_MAX_DECODED_PIXELS,
        )
        .unwrap();
        assert_eq!((decoded_png.width(), decoded_png.height()), (150, 300));
        // After 90° CW rotation, raw top-left (x in 0..150, y in 0..75) lands at upright top-right (x in 75..150, y in 0..150).
        let top_right = decoded_png.get_pixel(120, 40);
        let top_left = decoded_png.get_pixel(30, 40);
        assert!(top_right[0] > 180 && top_right[2] < 80);
        assert!(top_left[2] > 180 && top_left[0] < 80);

        let resized = resize_for_upload(
            &jpeg,
            ResizeConfig {
                max_width: 200,
                max_height: 200,
                max_bytes: 1024 * 1024,
                jpeg_quality: 85,
            },
        )
        .expect("should resize EXIF-rotated JPEG");
        assert!(resized.was_resized);
        assert_eq!(
            (resized.original_width, resized.original_height),
            (150, 300)
        );
        assert_eq!((resized.width, resized.height), (100, 200));
    }

    #[test]
    fn prefers_lossless_png_with_alpha_when_it_fits_budget() {
        let mut img = ImageBuffer::new(300, 200);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let alpha = if x < 150 { 0 } else { 255 };
            *px = Rgba([((x * 7) % 256) as u8, ((y * 11) % 256) as u8, 120, alpha]);
        }
        let png = encode_png(&img).unwrap();

        let resized = resize_for_upload(
            &png,
            ResizeConfig {
                max_width: 150,
                max_height: 150,
                max_bytes: 512 * 1024,
                jpeg_quality: 80,
            },
        )
        .expect("should resize transparent PNG");
        assert!(resized.was_resized);
        assert_eq!(resized.mime, ImageMime::Png);
        let (decoded, _) = decode_rgba(
            &resized.bytes,
            UPLOAD_MAX_INPUT_BYTES,
            UPLOAD_MAX_DECODED_DIM,
            UPLOAD_MAX_DECODED_PIXELS,
        )
        .unwrap();
        // Left side transparency is preserved rather than composited to white JPEG.
        assert_eq!(decoded.get_pixel(10, 50)[3], 0);
    }

    #[test]
    fn resizes_tall_images_beyond_terminal_preview_dimension_limit() {
        // 32x20000 exceeds DEFAULT_MAX_DECODED_DIM (16384) but fits UPLOAD_MAX_DECODED_DIM (65536).
        let img = ImageBuffer::from_pixel(32, 20_000, Rgba([40, 120, 200, 255]));
        let png = encode_png(&img).unwrap();

        let resized = resize_for_upload(
            &png,
            ResizeConfig {
                max_width: 2000,
                max_height: 2000,
                max_bytes: 1024 * 1024,
                jpeg_quality: 80,
            },
        )
        .expect("should resize tall stitched screenshot");
        assert!(resized.was_resized);
        assert_eq!(
            (resized.original_width, resized.original_height),
            (32, 20_000)
        );
        assert!(resized.height <= 2000);
    }

    #[test]
    fn falls_back_to_still_frame_for_oversized_animated_gif() {
        let mut gif_bytes = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut gif_bytes);
            let f1 = Frame::from_parts(
                ImageBuffer::from_pixel(240, 120, Rgba([255, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            );
            let f2 = Frame::from_parts(
                ImageBuffer::from_pixel(240, 120, Rgba([0, 255, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            );
            enc.encode_frames([f1, f2]).unwrap();
        }
        assert!(probe_image(&gif_bytes).unwrap().is_animated);

        // In-limit animated GIF passes through untouched.
        let passthrough = resize_for_upload(
            &gif_bytes,
            ResizeConfig {
                max_width: 500,
                max_height: 500,
                max_bytes: 1024 * 1024,
                jpeg_quality: 80,
            },
        )
        .expect("in-limit animated gif passes through");
        assert!(!passthrough.was_resized);
        assert_eq!(passthrough.mime, ImageMime::Gif);

        // Oversized animated GIF falls back to resizing frame 0.
        let resized = resize_for_upload(
            &gif_bytes,
            ResizeConfig {
                max_width: 100,
                max_height: 100,
                max_bytes: 1024 * 1024,
                jpeg_quality: 80,
            },
        )
        .expect("oversized animated gif falls back to resized still frame");
        assert!(resized.was_resized);
        assert_eq!((resized.width, resized.height), (100, 50));
    }

    #[test]
    fn downscales_below_quarter_resolution_for_tight_byte_budgets() {
        let mut img = ImageBuffer::new(400, 400);
        let mut state = 0x1234_5678u32;
        for px in img.pixels_mut() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let r = (state >> 24) as u8;
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let g = (state >> 24) as u8;
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let b = (state >> 24) as u8;
            *px = Rgba([r, g, b, 255]);
        }
        let png_bytes = encode_png(&img).unwrap();

        let resized = resize_for_upload(
            &png_bytes,
            ResizeConfig {
                max_width: 400,
                max_height: 400,
                max_bytes: 1_500,
                jpeg_quality: 80,
            },
        )
        .expect("should keep scaling down past 0.25x until within budget");
        assert!(resized.was_resized);
        assert!(resized.width < 100 && resized.height < 100);
        assert!(resized.bytes.len() <= 1_500);
    }

    #[test]
    fn converts_supported_formats_to_png() {
        let img = ImageBuffer::from_pixel(12, 8, Rgba([120, 60, 200, 255]));
        for fmt in [
            image::ImageFormat::Png,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
            image::ImageFormat::Bmp,
        ] {
            let mut buf = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(img.clone())
                .write_to(&mut buf, fmt)
                .unwrap();
            let png = convert_to_png(&buf.into_inner()).expect("should convert to png");
            let info = probe_image(&png).expect("output should be valid png");
            assert_eq!(info.mime, ImageMime::Png);
            assert_eq!(info.width_px, 12);
            assert_eq!(info.height_px, 8);
        }
        assert!(convert_to_png(b"not-an-image").is_none());
    }
}
