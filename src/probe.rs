use image::metadata::Orientation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMime {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
}

impl ImageMime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
        }
    }

    pub fn from_image_format(format: image::ImageFormat) -> Option<Self> {
        match format {
            image::ImageFormat::Png => Some(Self::Png),
            image::ImageFormat::Jpeg => Some(Self::Jpeg),
            image::ImageFormat::Gif => Some(Self::Gif),
            image::ImageFormat::WebP => Some(Self::Webp),
            image::ImageFormat::Bmp => Some(Self::Bmp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbedImage {
    pub width_px: u32,
    pub height_px: u32,
    pub mime: ImageMime,
    pub is_animated: bool,
}

/// Fast header-only image probe (no full pixel decode).
pub fn probe_image(bytes: &[u8]) -> Option<ProbedImage> {
    if let Some(info) = probe_png(bytes) {
        return Some(info);
    }
    if let Some(info) = probe_jpeg(bytes) {
        return Some(info);
    }
    if let Some(info) = probe_gif(bytes) {
        return Some(info);
    }
    if let Some(info) = probe_webp(bytes) {
        return Some(info);
    }
    probe_bmp(bytes)
}

fn probe_png(bytes: &[u8]) -> Option<ProbedImage> {
    const SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width_px = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height_px = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width_px == 0 || height_px == 0 {
        return None;
    }
    // Check for APNG `acTL` chunk before the first `IDAT`.
    let mut is_animated = false;
    let mut offset = 8usize;
    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        if chunk_type == b"acTL" {
            is_animated = true;
            break;
        }
        if chunk_type == b"IDAT" {
            break;
        }
        let next = offset.checked_add(12)?.checked_add(len)?;
        if next > bytes.len() {
            break;
        }
        offset = next;
    }
    Some(ProbedImage {
        width_px,
        height_px,
        mime: ImageMime::Png,
        is_animated,
    })
}

fn swaps_dimensions(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

fn probe_jpeg(bytes: &[u8]) -> Option<ProbedImage> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut offset = 2usize;
    let mut orientation = Orientation::NoTransforms;
    while offset + 4 <= bytes.len() {
        while offset < bytes.len() && bytes[offset] != 0xFF {
            offset += 1;
        }
        while offset < bytes.len() && bytes[offset] == 0xFF {
            offset += 1;
        }
        if offset >= bytes.len() {
            return None;
        }
        let marker = bytes[offset];
        offset += 1;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if marker == 0x00 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if offset + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        if seg_len < 2 || offset + seg_len > bytes.len() {
            return None;
        }
        // APP1 EXIF orientation (e.g., phone camera rotations)
        if marker == 0xE1
            && seg_len >= 8
            && &bytes[offset + 2..offset + 8] == b"Exif\0\0"
            && let Some(parsed) = Orientation::from_exif_chunk(&bytes[offset + 8..offset + seg_len])
        {
            orientation = parsed;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let mut height_px = u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]) as u32;
            let mut width_px = u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]) as u32;
            if width_px > 0 && height_px > 0 {
                if swaps_dimensions(orientation) {
                    std::mem::swap(&mut width_px, &mut height_px);
                }
                return Some(ProbedImage {
                    width_px,
                    height_px,
                    mime: ImageMime::Jpeg,
                    is_animated: false,
                });
            }
            return None;
        }
        offset += seg_len;
    }
    None
}

fn probe_gif(bytes: &[u8]) -> Option<ProbedImage> {
    if bytes.len() < 13 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return None;
    }
    let width_px = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height_px = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if width_px == 0 || height_px == 0 {
        return None;
    }
    let is_animated = gif_has_multiple_frames(bytes);
    Some(ProbedImage {
        width_px,
        height_px,
        mime: ImageMime::Gif,
        is_animated,
    })
}

fn gif_has_multiple_frames(bytes: &[u8]) -> bool {
    let packed = bytes[10];
    let mut offset = 13usize;
    if packed & 0x80 != 0 {
        let gct_size = 3usize * (1usize << ((packed & 0x07) + 1));
        offset = offset.saturating_add(gct_size);
    }
    let mut frames = 0u32;
    let scan_limit = bytes.len().min(512 * 1024);
    while offset < scan_limit {
        match bytes[offset] {
            0x3B => break, // Trailer
            0x2C => {
                // Image descriptor
                frames += 1;
                if frames > 1 {
                    return true;
                }
                if offset + 10 > bytes.len() {
                    break;
                }
                let img_packed = bytes[offset + 9];
                offset += 10;
                if img_packed & 0x80 != 0 {
                    let lct_size = 3usize * (1usize << ((img_packed & 0x07) + 1));
                    offset = offset.saturating_add(lct_size);
                }
                if offset >= bytes.len() {
                    break;
                }
                offset += 1; // LZW minimum code size
                offset = skip_gif_subblocks(bytes, offset);
            }
            0x21 => {
                // Extension block
                if offset + 2 > bytes.len() {
                    break;
                }
                offset = skip_gif_subblocks(bytes, offset + 2);
            }
            _ => break,
        }
    }
    false
}

fn skip_gif_subblocks(bytes: &[u8], mut offset: usize) -> usize {
    while offset < bytes.len() {
        let size = bytes[offset] as usize;
        offset += 1;
        if size == 0 {
            return offset;
        }
        offset = offset.saturating_add(size);
    }
    bytes.len()
}

fn probe_webp(bytes: &[u8]) -> Option<ProbedImage> {
    if bytes.len() < 20 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let riff_end = riff_size.checked_add(8)?.min(bytes.len());
    let mut offset = 12usize;
    while offset + 8 <= riff_end {
        let tag = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        let data_end = data_start.checked_add(chunk_size)?;
        if data_end > riff_end {
            return None;
        }
        match tag {
            b"VP8X" if chunk_size >= 10 => {
                let flags = bytes[data_start];
                let width_px = (bytes[data_start + 4] as u32)
                    | ((bytes[data_start + 5] as u32) << 8)
                    | ((bytes[data_start + 6] as u32) << 16);
                let height_px = (bytes[data_start + 7] as u32)
                    | ((bytes[data_start + 8] as u32) << 8)
                    | ((bytes[data_start + 9] as u32) << 16);
                return Some(ProbedImage {
                    width_px: width_px + 1,
                    height_px: height_px + 1,
                    mime: ImageMime::Webp,
                    is_animated: (flags & 0x02) != 0,
                });
            }
            b"VP8L" if chunk_size >= 5 && bytes[data_start] == 0x2F => {
                let bits = u32::from_le_bytes([
                    bytes[data_start + 1],
                    bytes[data_start + 2],
                    bytes[data_start + 3],
                    bytes[data_start + 4],
                ]);
                let width_px = (bits & 0x3FFF) + 1;
                let height_px = ((bits >> 14) & 0x3FFF) + 1;
                return Some(ProbedImage {
                    width_px,
                    height_px,
                    mime: ImageMime::Webp,
                    is_animated: false,
                });
            }
            b"VP8 " if chunk_size >= 10 => {
                if bytes[data_start + 3] == 0x9D
                    && bytes[data_start + 4] == 0x01
                    && bytes[data_start + 5] == 0x2A
                {
                    let width_px =
                        (u16::from_le_bytes([bytes[data_start + 6], bytes[data_start + 7]])
                            & 0x3FFF) as u32;
                    let height_px =
                        (u16::from_le_bytes([bytes[data_start + 8], bytes[data_start + 9]])
                            & 0x3FFF) as u32;
                    if width_px > 0 && height_px > 0 {
                        return Some(ProbedImage {
                            width_px,
                            height_px,
                            mime: ImageMime::Webp,
                            is_animated: false,
                        });
                    }
                }
                return None;
            }
            _ => {}
        }
        offset = data_end + (chunk_size & 1);
    }
    None
}

fn probe_bmp(bytes: &[u8]) -> Option<ProbedImage> {
    if bytes.len() < 26 || &bytes[..2] != b"BM" {
        return None;
    }
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let (width_px, height_px) = if dib_size == 12 {
        let w = u16::from_le_bytes([bytes[18], bytes[19]]) as u32;
        let h = u16::from_le_bytes([bytes[20], bytes[21]]) as u32;
        (w, h)
    } else if dib_size >= 40 {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        if w <= 0 || h == 0 {
            return None;
        }
        (w as u32, h.unsigned_abs())
    } else {
        return None;
    };
    if width_px == 0 || height_px == 0 {
        return None;
    }
    Some(ProbedImage {
        width_px,
        height_px,
        mime: ImageMime::Bmp,
        is_animated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;

    fn encode_test(format: image::ImageFormat, w: u32, h: u32) -> Vec<u8> {
        let img = ImageBuffer::from_pixel(w, h, Rgba([200u8, 100, 50, 255]));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn probes_all_supported_formats() {
        for (fmt, expected) in [
            (image::ImageFormat::Png, ImageMime::Png),
            (image::ImageFormat::Gif, ImageMime::Gif),
            (image::ImageFormat::WebP, ImageMime::Webp),
            (image::ImageFormat::Bmp, ImageMime::Bmp),
        ] {
            let bytes = encode_test(fmt, 37, 23);
            let info = probe_image(&bytes).expect("probe should succeed");
            assert_eq!(info.width_px, 37);
            assert_eq!(info.height_px, 23);
            assert_eq!(info.mime, expected);
            assert!(!info.is_animated);
        }

        // JPEG requires RGB
        let rgb = image::RgbImage::from_pixel(41, 19, image::Rgb([10, 20, 30]));
        let mut jpg = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut jpg, image::ImageFormat::Jpeg)
            .unwrap();
        let info = probe_image(&jpg.into_inner()).expect("jpeg probe");
        assert_eq!(info.width_px, 41);
        assert_eq!(info.height_px, 19);
        assert_eq!(info.mime, ImageMime::Jpeg);
    }
}
