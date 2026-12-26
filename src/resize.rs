use crate::probe::{ImageMime, probe_image};
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, MulDiv, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, ImageReader, Limits, RgbaImage};
use std::io::Cursor;

pub const DEFAULT_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_DECODED_DIM: u32 = 16_384;
pub const DEFAULT_MAX_DECODED_PIXELS: u64 = 64_000_000;
pub const DEFAULT_RESIZE_MAX_DIM: u32 = 2_000;
pub const DEFAULT_RESIZE_MAX_BYTES: usize = 3 * 1024 * 1024;
pub const DEFAULT_JPEG_QUALITY: u8 = 85;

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

/// Decode any supported image format to RGBA8 with hard dimension and memory limits.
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

    let decoded = reader.decode().ok()?;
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

/// Resize and re-encode an image to fit dimension and encoded byte budgets.
pub fn resize_for_upload(bytes: &[u8], config: ResizeConfig) -> Option<ResizedImageOutput> {
    let probed = probe_image(bytes)?;
    let max_w = config.max_width.max(1);
    let max_h = config.max_height.max(1);
    let max_bytes = config.max_bytes.max(1);

    // Fast passthrough when already a model-friendly format within all limits.
    if probed.mime != ImageMime::Bmp
        && probed.width_px <= max_w
        && probed.height_px <= max_h
        && bytes.len() <= max_bytes
    {
        return Some(ResizedImageOutput {
            bytes: bytes.to_vec(),
            mime: probed.mime,
            original_width: probed.width_px,
            original_height: probed.height_px,
            width: probed.width_px,
            height: probed.height_px,
            was_resized: false,
        });
    }

    // Animated images cannot be losslessly re-encoded as static frames without losing animation.
    if probed.is_animated {
        return None;
    }

    let (source, _) = decode_rgba(
        bytes,
        DEFAULT_MAX_INPUT_BYTES,
        DEFAULT_MAX_DECODED_DIM,
        DEFAULT_MAX_DECODED_PIXELS,
    )?;
    let orig_w = source.width();
    let orig_h = source.height();

    let fit_scale = 1.0f64
        .min(max_w as f64 / orig_w as f64)
        .min(max_h as f64 / orig_h as f64);
    let base_w = ((orig_w as f64 * fit_scale).round() as u32).clamp(1, max_w);
    let base_h = ((orig_h as f64 * fit_scale).round() as u32).clamp(1, max_h);

    let scales = [1.0f64, 0.75, 0.5, 0.35, 0.25];
    let quality_steps = [config.jpeg_quality.clamp(35, 95), 75, 60, 45, 35];

    for &scale in &scales {
        let target_w = ((base_w as f64 * scale).round() as u32).max(1);
        let target_h = ((base_h as f64 * scale).round() as u32).max(1);
        let resized = resize_rgba(&source, target_w, target_h)?;

        if let Some((candidate, mime)) = pick_best_encoded(&resized, quality_steps[0])
            && candidate.len() <= max_bytes
        {
            return Some(ResizedImageOutput {
                bytes: candidate,
                mime,
                original_width: orig_w,
                original_height: orig_h,
                width: target_w,
                height: target_h,
                was_resized: true,
            });
        }

        for &q in &quality_steps[1..] {
            if q >= quality_steps[0] {
                continue;
            }
            if let Some(jpg) = encode_jpeg(&resized, q)
                && jpg.len() <= max_bytes
            {
                return Some(ResizedImageOutput {
                    bytes: jpg,
                    mime: ImageMime::Jpeg,
                    original_width: orig_w,
                    original_height: orig_h,
                    width: target_w,
                    height: target_h,
                    was_resized: true,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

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
}
