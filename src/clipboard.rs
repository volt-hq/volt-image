use crate::probe::{ImageMime, probe_image};
use crate::resize::{
    UPLOAD_MAX_DECODED_DIM, UPLOAD_MAX_DECODED_PIXELS, UPLOAD_MAX_INPUT_BYTES, convert_to_png,
    extract_complete_png_len, has_complete_container,
};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, DynamicImage, ImageEncoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ClipboardImageOutput {
    pub bytes: Vec<u8>,
    pub mime: ImageMime,
}

struct DibBmpInfo {
    bmp_bytes: Vec<u8>,
    bit_count: u16,
    force_opaque: bool,
}

const BITMAPFILEHEADER_SIZE: usize = 14;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// Validate a PNG payload from the clipboard and trim any trailing heap-allocation padding
/// that `GlobalSize` may include after the `IEND` chunk.
pub fn extract_clipboard_png(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > UPLOAD_MAX_INPUT_BYTES {
        return None;
    }
    let png_len = extract_complete_png_len(bytes)?;
    let trimmed = &bytes[..png_len];
    let info = probe_image(trimmed)?;
    if info.mime != ImageMime::Png
        || info.width_px == 0
        || info.height_px == 0
        || info.width_px > UPLOAD_MAX_DECODED_DIM
        || info.height_px > UPLOAD_MAX_DECODED_DIM
        || (info.width_px as u64) * (info.height_px as u64) > UPLOAD_MAX_DECODED_PIXELS
    {
        return None;
    }
    Some(trimmed.to_vec())
}

fn dib_to_bmp_bytes(dib: &[u8]) -> Option<DibBmpInfo> {
    if dib.len() < 12 || dib.len() > UPLOAD_MAX_INPUT_BYTES {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size > dib.len() {
        return None;
    }

    let (width_px, height_px, bit_count, pixel_offset, force_opaque) = if header_size == 12 {
        let width_px = u16::from_le_bytes([dib[4], dib[5]]) as u32;
        let height_px = u16::from_le_bytes([dib[6], dib[7]]) as u32;
        let bit_count = u16::from_le_bytes([dib[10], dib[11]]);
        let color_table_bytes = if bit_count > 0 && bit_count <= 8 {
            (1usize << bit_count).checked_mul(3)?
        } else {
            0
        };
        let pixel_offset = BITMAPFILEHEADER_SIZE
            .checked_add(header_size)?
            .checked_add(color_table_bytes)?;
        (width_px, height_px, bit_count, pixel_offset, false)
    } else if header_size >= 40 {
        let width_raw = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
        let height_raw = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
        if width_raw <= 0 || height_raw == 0 {
            return None;
        }
        let width_px = width_raw as u32;
        let height_px = height_raw.unsigned_abs();
        let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
        let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
        let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

        // BITMAPINFOHEADER (40 bytes) stores bitfield masks immediately after the header;
        // BITMAPV2+ headers (>= 52 bytes) include those masks inside `header_size`.
        let extra_mask_bytes = if header_size == 40 {
            match compression {
                BI_BITFIELDS => 12,
                BI_ALPHABITFIELDS => 16,
                _ => 0,
            }
        } else {
            0
        };

        let color_table_entries = if clr_used > 0 {
            clr_used
        } else if bit_count > 0 && bit_count <= 8 {
            1usize << bit_count
        } else {
            0
        };
        let color_table_bytes = color_table_entries.checked_mul(4)?;
        let pixel_offset = BITMAPFILEHEADER_SIZE
            .checked_add(header_size)?
            .checked_add(extra_mask_bytes)?
            .checked_add(color_table_bytes)?;

        let force_opaque = if bit_count == 32 {
            if header_size >= 56 && compression == BI_BITFIELDS {
                let alpha_mask = u32::from_le_bytes([dib[52], dib[53], dib[54], dib[55]]);
                alpha_mask == 0
            } else {
                header_size == 40 && compression == BI_BITFIELDS
            }
        } else {
            false
        };

        (width_px, height_px, bit_count, pixel_offset, force_opaque)
    } else {
        return None;
    };

    if width_px == 0
        || height_px == 0
        || width_px > UPLOAD_MAX_DECODED_DIM
        || height_px > UPLOAD_MAX_DECODED_DIM
        || (width_px as u64) * (height_px as u64) > UPLOAD_MAX_DECODED_PIXELS
    {
        return None;
    }

    let total_size = BITMAPFILEHEADER_SIZE.checked_add(dib.len())?;
    if total_size > u32::MAX as usize || pixel_offset > total_size {
        return None;
    }

    let mut bmp_bytes = Vec::with_capacity(total_size);
    bmp_bytes.extend_from_slice(b"BM");
    bmp_bytes.extend_from_slice(&(total_size as u32).to_le_bytes());
    bmp_bytes.extend_from_slice(&[0u8; 4]);
    bmp_bytes.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp_bytes.extend_from_slice(dib);

    Some(DibBmpInfo {
        bmp_bytes,
        bit_count,
        force_opaque,
    })
}

fn encode_fast_png_rgb(raw: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
        .write_image(raw, width, height, ColorType::Rgb8.into())
        .ok()?;
    Some(out)
}

fn encode_fast_png_rgba(raw: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
        .write_image(raw, width, height, ColorType::Rgba8.into())
        .ok()?;
    Some(out)
}

/// Convert a Windows `CF_DIB` / `CF_DIBV5` buffer into a PNG byte stream.
pub fn decode_dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let info = dib_to_bmp_bytes(dib)?;

    let mut reader = ImageReader::with_format(Cursor::new(&info.bmp_bytes), ImageFormat::Bmp);
    let mut limits = Limits::default();
    limits.max_image_width = Some(UPLOAD_MAX_DECODED_DIM);
    limits.max_image_height = Some(UPLOAD_MAX_DECODED_DIM);
    limits.max_alloc = Some(UPLOAD_MAX_DECODED_PIXELS.saturating_mul(8));
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
    match decoded {
        DynamicImage::ImageRgb8(rgb) => {
            encode_fast_png_rgb(rgb.as_raw(), rgb.width(), rgb.height())
        }
        other => {
            let mut rgba = other.to_rgba8();
            // Many Windows GDI apps write 32-bit opaque screenshots as BGR0 (all alpha bytes 0).
            if info.force_opaque || (info.bit_count == 32 && rgba.pixels().all(|px| px[3] == 0)) {
                for px in rgba.pixels_mut() {
                    px[3] = 255;
                }
            }
            if rgba.pixels().all(|px| px[3] == 255) {
                let rgb = DynamicImage::ImageRgba8(rgba).into_rgb8();
                encode_fast_png_rgb(rgb.as_raw(), rgb.width(), rgb.height())
            } else {
                encode_fast_png_rgba(rgba.as_raw(), rgba.width(), rgba.height())
            }
        }
    }
}

/// Read and validate a single image file path (e.g., from Windows `CF_HDROP`).
pub fn read_clipboard_image_file(path: &Path) -> Option<ClipboardImageOutput> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > UPLOAD_MAX_INPUT_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let info = probe_image(&bytes)?;
    if info.width_px == 0
        || info.height_px == 0
        || info.width_px > UPLOAD_MAX_DECODED_DIM
        || info.height_px > UPLOAD_MAX_DECODED_DIM
        || (info.width_px as u64) * (info.height_px as u64) > UPLOAD_MAX_DECODED_PIXELS
    {
        return None;
    }
    match info.mime {
        ImageMime::Png | ImageMime::Jpeg | ImageMime::Gif | ImageMime::Webp => {
            if !has_complete_container(&bytes, info.mime) {
                return None;
            }
            Some(ClipboardImageOutput {
                bytes,
                mime: info.mime,
            })
        }
        ImageMime::Bmp => {
            let png = convert_to_png(&bytes)?;
            Some(ClipboardImageOutput {
                bytes: png,
                mime: ImageMime::Png,
            })
        }
    }
}

/// Read an image from the native OS clipboard.
/// Currently implemented on Windows; returns `None` on other platforms.
pub fn read_clipboard_image() -> Option<ClipboardImageOutput> {
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard_image()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::{
        ClipboardImageOutput, decode_dib_to_png, extract_clipboard_png, read_clipboard_image_file,
    };
    use crate::probe::ImageMime;
    use crate::resize::UPLOAD_MAX_INPUT_BYTES;
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;
    const MAX_HDROP_FILES: u32 = 16;
    const MAX_PATH_CHARS: u32 = 32_768;
    const OPEN_RETRIES: usize = 5;
    const OPEN_RETRY_DELAY: Duration = Duration::from_millis(5);

    // Null-terminated UTF-16 "PNG".
    const PNG_FORMAT_NAME: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn RegisterClipboardFormatW(format_name: *const u16) -> u32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalSize(hmem: *mut c_void) -> usize;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(hdrop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Option<Self> {
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: Null HWND associates the open clipboard with the current task.
                if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                    return Some(Self);
                }
                if attempt + 1 < OPEN_RETRIES {
                    thread::sleep(OPEN_RETRY_DELAY);
                }
            }
            None
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: ClipboardGuard is only constructed after OpenClipboard succeeded.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct GlobalLockGuard {
        handle: *mut c_void,
    }

    impl GlobalLockGuard {
        /// SAFETY: `handle` must be a valid HGLOBAL returned by `GetClipboardData`
        /// while the clipboard is open.
        unsafe fn lock(handle: *mut c_void) -> Option<(Self, *const u8)> {
            let ptr = unsafe { GlobalLock(handle) };
            if ptr.is_null() {
                return None;
            }
            Some((Self { handle }, ptr as *const u8))
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` was locked by `GlobalLockGuard::lock`.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    fn read_hglobal_format(format: u32) -> Option<Vec<u8>> {
        let _clipboard = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open for the duration of `_clipboard`.
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` is a clipboard-owned HGLOBAL valid while the clipboard is open.
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || size > UPLOAD_MAX_INPUT_BYTES {
            return None;
        }
        // SAFETY: `handle` is a valid HGLOBAL with `size` bytes.
        let (_lock, ptr) = unsafe { GlobalLockGuard::lock(handle)? };
        // SAFETY: `GlobalLock` succeeded and `size` bytes remain valid until `_lock` drops.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
        Some(bytes)
    }

    fn read_hdrop_paths() -> Option<Vec<PathBuf>> {
        let _clipboard = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open for the duration of `_clipboard`.
        let hdrop = unsafe { GetClipboardData(CF_HDROP) };
        if hdrop.is_null() {
            return None;
        }
        // SAFETY: `hdrop` is a valid HDROP handle while the clipboard is open.
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, ptr::null_mut(), 0) };
        if count == 0 {
            return None;
        }
        let limit = count.min(MAX_HDROP_FILES);
        let mut paths = Vec::with_capacity(limit as usize);
        for index in 0..limit {
            // SAFETY: Null buffer queries the required UTF-16 length excluding NUL.
            let len = unsafe { DragQueryFileW(hdrop, index, ptr::null_mut(), 0) };
            if len == 0 || len > MAX_PATH_CHARS {
                continue;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            // SAFETY: `buf` has capacity `len + 1` UTF-16 code units.
            let written =
                unsafe { DragQueryFileW(hdrop, index, buf.as_mut_ptr(), buf.len() as u32) };
            if written > 0 && (written as usize) < buf.len() {
                paths.push(PathBuf::from(OsString::from_wide(&buf[..written as usize])));
            }
        }
        if paths.is_empty() { None } else { Some(paths) }
    }

    pub fn read_clipboard_image() -> Option<ClipboardImageOutput> {
        // SAFETY: `PNG_FORMAT_NAME` is a valid null-terminated UTF-16 string.
        let png_format = unsafe { RegisterClipboardFormatW(PNG_FORMAT_NAME.as_ptr()) };

        // Fast pre-check without opening/locking the clipboard.
        let has_png = png_format != 0 && unsafe { IsClipboardFormatAvailable(png_format) } != 0;
        let has_dibv5 = unsafe { IsClipboardFormatAvailable(CF_DIBV5) } != 0;
        let has_dib = unsafe { IsClipboardFormatAvailable(CF_DIB) } != 0;
        let has_hdrop = unsafe { IsClipboardFormatAvailable(CF_HDROP) } != 0;
        if !has_png && !has_dibv5 && !has_dib && !has_hdrop {
            return None;
        }

        if has_png
            && let Some(raw) = read_hglobal_format(png_format)
            && let Some(bytes) = extract_clipboard_png(&raw)
        {
            return Some(ClipboardImageOutput {
                bytes,
                mime: ImageMime::Png,
            });
        }

        if has_dibv5
            && let Some(raw) = read_hglobal_format(CF_DIBV5)
            && let Some(bytes) = decode_dib_to_png(&raw)
        {
            return Some(ClipboardImageOutput {
                bytes,
                mime: ImageMime::Png,
            });
        }

        if has_dib
            && let Some(raw) = read_hglobal_format(CF_DIB)
            && let Some(bytes) = decode_dib_to_png(&raw)
        {
            return Some(ClipboardImageOutput {
                bytes,
                mime: ImageMime::Png,
            });
        }

        if has_hdrop && let Some(paths) = read_hdrop_paths() {
            for path in paths {
                if let Some(output) = read_clipboard_image_file(&path) {
                    return Some(output);
                }
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resize::encode_png;
    use image::{ImageBuffer, Rgba};

    fn make_dib_info_header(
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
        image_size: u32,
    ) -> Vec<u8> {
        let mut hdr = Vec::with_capacity(40);
        hdr.extend_from_slice(&40u32.to_le_bytes()); // biSize
        hdr.extend_from_slice(&width.to_le_bytes());
        hdr.extend_from_slice(&height.to_le_bytes());
        hdr.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        hdr.extend_from_slice(&bit_count.to_le_bytes());
        hdr.extend_from_slice(&compression.to_le_bytes());
        hdr.extend_from_slice(&image_size.to_le_bytes());
        hdr.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        hdr.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        hdr.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        hdr.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
        hdr
    }

    fn make_dib_v5_header(
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
        image_size: u32,
        masks: [u32; 4],
    ) -> Vec<u8> {
        let mut hdr = Vec::with_capacity(124);
        hdr.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
        hdr.extend_from_slice(&width.to_le_bytes());
        hdr.extend_from_slice(&height.to_le_bytes());
        hdr.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
        hdr.extend_from_slice(&bit_count.to_le_bytes());
        hdr.extend_from_slice(&compression.to_le_bytes());
        hdr.extend_from_slice(&image_size.to_le_bytes());
        hdr.extend_from_slice(&0i32.to_le_bytes());
        hdr.extend_from_slice(&0i32.to_le_bytes());
        hdr.extend_from_slice(&0u32.to_le_bytes());
        hdr.extend_from_slice(&0u32.to_le_bytes());
        for mask in masks {
            hdr.extend_from_slice(&mask.to_le_bytes());
        }
        hdr.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
        hdr.resize(124, 0);
        hdr
    }

    #[test]
    fn extracts_png_and_trims_global_alloc_padding() {
        let img = ImageBuffer::from_pixel(4, 3, Rgba([10u8, 20, 30, 255]));
        let png = encode_png(&img).expect("png encode");
        let mut padded = png.clone();
        padded.extend_from_slice(&[0u8; 19]);

        let extracted = extract_clipboard_png(&padded).expect("should extract valid PNG");
        assert_eq!(extracted, png);

        // Truncated PNG must be rejected.
        assert!(extract_clipboard_png(&png[..png.len() - 4]).is_none());
        assert!(extract_clipboard_png(b"not a png").is_none());
    }

    #[test]
    fn decodes_24bit_bi_rgb_dib() {
        // 2x2 bottom-up 24-bit DIB: row stride = ceil(2*3 / 4) * 4 = 8 bytes.
        let mut dib = make_dib_info_header(2, 2, 24, 0, 16);
        // Bottom row (y=1): blue, green (BGR order) + 2 padding bytes
        dib.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        // Top row (y=0): red, white (BGR order) + 2 padding bytes
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);

        let png = decode_dib_to_png(&dib).expect("24-bit DIB should decode");
        let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .expect("valid png")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [255, 255, 255, 255]);
        assert_eq!(decoded.get_pixel(0, 1).0, [0, 0, 255, 255]);
        assert_eq!(decoded.get_pixel(1, 1).0, [0, 255, 0, 255]);
    }

    #[test]
    fn decodes_32bit_bi_rgb_zero_alpha_as_opaque() {
        // 2x1 top-down 32-bit BI_RGB DIB with all alpha bytes 0 (common Windows GDI screenshot).
        let mut dib = make_dib_info_header(2, -1, 32, 0, 8);
        // BGRA with A=0
        dib.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);

        let png = decode_dib_to_png(&dib).expect("32-bit zero-alpha DIB should decode");
        let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .expect("valid png")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [60, 50, 40, 255]);
    }

    #[test]
    fn decodes_32bit_bi_bitfields_40byte_header() {
        // 2x1 top-down 32-bit BI_BITFIELDS with 40-byte header + 12-byte RGB masks.
        let mut dib = make_dib_info_header(2, -1, 32, BI_BITFIELDS, 8);
        dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        // Pixels with zeroed unused byte
        dib.extend_from_slice(&[5, 100, 200, 0, 15, 110, 210, 0]);

        let png = decode_dib_to_png(&dib).expect("32-bit BI_BITFIELDS DIB should decode");
        let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .expect("valid png")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.get_pixel(0, 0).0, [200, 100, 5, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [210, 110, 15, 255]);
    }

    #[test]
    fn decodes_dib_v5_preserving_real_alpha_and_forcing_opaque_without_mask() {
        // Case 1: BITMAPV5HEADER with real alpha mask preserves partial transparency.
        let mut dib_alpha = make_dib_v5_header(
            2,
            -1,
            32,
            BI_BITFIELDS,
            8,
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
        );
        dib_alpha.extend_from_slice(&[10, 20, 30, 128, 40, 50, 60, 255]);
        let png = decode_dib_to_png(&dib_alpha).expect("DIBV5 with alpha should decode");
        let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .expect("valid png")
            .to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [30, 20, 10, 128]);
        assert_eq!(decoded.get_pixel(1, 0).0, [60, 50, 40, 255]);

        // Case 2: BITMAPV5HEADER with alpha_mask == 0 forces opaque even if alpha byte is 0.
        let mut dib_opaque = make_dib_v5_header(
            1,
            -1,
            32,
            BI_BITFIELDS,
            4,
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0],
        );
        dib_opaque.extend_from_slice(&[70, 80, 90, 0]);
        let png_opaque = decode_dib_to_png(&dib_opaque).expect("DIBV5 opaque should decode");
        let decoded_opaque = image::load_from_memory_with_format(&png_opaque, ImageFormat::Png)
            .expect("valid png")
            .to_rgba8();
        assert_eq!(decoded_opaque.get_pixel(0, 0).0, [90, 80, 70, 255]);
    }

    #[test]
    fn rejects_invalid_or_truncated_dibs() {
        assert!(decode_dib_to_png(&[]).is_none());
        assert!(decode_dib_to_png(&[40, 0, 0, 0]).is_none());
        let zero_dim = make_dib_info_header(0, 10, 24, 0, 0);
        assert!(decode_dib_to_png(&zero_dim).is_none());
        // Valid header claiming 100x100 pixels but missing pixel bytes.
        let truncated = make_dib_info_header(100, 100, 24, 0, 30_000);
        assert!(decode_dib_to_png(&truncated).is_none());
    }
}
