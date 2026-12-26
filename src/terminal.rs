use crate::layout::{FitAxis, calculate_image_layout, default_max_height_cells};
use crate::probe::{ImageMime, ProbedImage, probe_image};
use crate::resize::{decode_rgba, encode_png, resize_rgba};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use icy_sixel::{EncodeOptions, QuantizeMethod, sixel_encode};

pub const MAX_TERM_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TERM_DECODED_DIM: u32 = 16_384;
pub const MAX_TERM_DECODED_PIXELS: u64 = 16_777_216;
pub const SIXEL_BALANCED_MAX_PIXELS: u32 = 550_000;
pub const SIXEL_HIGH_MAX_PIXELS: u32 = 2_000_000;
pub const SIXEL_MAX_WIDTH: u32 = 4_096;
pub const SIXEL_MAX_HEIGHT: u32 = 2_048;

const SIXEL_ALPHA_THRESHOLD: u8 = 128;
const KITTY_CHUNK_SIZE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalProtocol {
    Kitty,
    Sixel,
    ITerm2,
    HalfBlock,
}

impl TerminalProtocol {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "kitty" => Some(Self::Kitty),
            "sixel" => Some(Self::Sixel),
            "iterm2" => Some(Self::ITerm2),
            "halfblock" => Some(Self::HalfBlock),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::Sixel => "sixel",
            Self::ITerm2 => "iterm2",
            Self::HalfBlock => "halfblock",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageQuality {
    Balanced,
    High,
}

impl ImageQuality {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("high") => Self::High,
            _ => Self::Balanced,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PrepareOptions {
    pub protocol: TerminalProtocol,
    pub max_width_cells: u32,
    pub max_height_cells: Option<u32>,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    pub background_rgb: Option<[u8; 3]>,
    pub quality: ImageQuality,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeSliceOptions {
    pub hidden_top_rows: u32,
    pub visible_rows: Option<u32>,
    pub image_id: Option<u32>,
    pub placement_only: bool,
    pub move_cursor: bool,
}

#[derive(Debug, Clone)]
pub struct EncodedTerminalOutput {
    pub sequence: Option<String>,
    pub lines: Option<Vec<String>>,
    pub columns: u32,
    pub rows: u32,
}

pub enum PreparedInner {
    Kitty {
        png_base64: String,
        source_width_px: u32,
        source_height_px: u32,
        display_height_px: f64,
        cell_height_px: u32,
        fit_axis: FitAxis,
        columns: u32,
        rows: u32,
    },
    Sixel {
        rgba: Vec<u8>,
        width_px: u32,
        height_px: u32,
        cell_height_px: u32,
        columns: u32,
        rows: u32,
        max_colors: u16,
        diffusion: f32,
        palette_header: String,
        bands: Vec<String>,
    },
    ITerm2 {
        payload_base64: String,
        raw_byte_len: usize,
        fit_axis: FitAxis,
        display_width_px: f64,
        columns: u32,
        rows: u32,
    },
    HalfBlock {
        lines: Vec<String>,
        columns: u32,
        rows: u32,
    },
}

pub struct PreparedImage {
    pub protocol: TerminalProtocol,
    pub columns: u32,
    pub rows: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub byte_size: u32,
    pub inner: PreparedInner,
}

impl PreparedImage {
    pub fn encode(&self, opts: EncodeSliceOptions) -> Option<EncodedTerminalOutput> {
        let hidden = opts.hidden_top_rows;
        if hidden >= self.rows {
            return None;
        }
        let max_vis = self.rows - hidden;
        let visible = opts.visible_rows.unwrap_or(max_vis).min(max_vis);
        if visible == 0 {
            return None;
        }
        let cropped = hidden > 0 || visible < self.rows;

        match &self.inner {
            PreparedInner::Kitty {
                png_base64,
                source_width_px,
                source_height_px,
                display_height_px,
                cell_height_px,
                fit_axis,
                columns,
                rows: _,
            } => {
                let mut params: Vec<String> = Vec::with_capacity(10);
                if opts.placement_only {
                    params.push("a=p".to_string());
                    params.push("q=2".to_string());
                } else {
                    params.push("a=T".to_string());
                    params.push("f=100".to_string());
                    params.push("q=2".to_string());
                }
                if !opts.move_cursor {
                    params.push("C=1".to_string());
                }
                if let Some(id) = opts.image_id {
                    params.push(format!("i={id}"));
                }

                if cropped {
                    let disp_h = (*display_height_px).max(1.0);
                    let disp_start = (hidden * cell_height_px) as f64;
                    let disp_end = disp_h.min(((hidden + visible) * cell_height_px) as f64);
                    let src_y = ((*source_height_px as f64 * disp_start) / disp_h)
                        .floor()
                        .min((*source_height_px).saturating_sub(1) as f64)
                        as u32;
                    let src_end = ((*source_height_px as f64 * disp_end) / disp_h)
                        .ceil()
                        .min(*source_height_px as f64) as u32;
                    let src_h = src_end.saturating_sub(src_y).max(1);
                    params.push(format!("y={src_y}"));
                    params.push(format!("h={src_h}"));
                    match fit_axis {
                        FitAxis::Width => params.push(format!("c={columns}")),
                        FitAxis::Height => params.push(format!("r={visible}")),
                        FitAxis::Native => {}
                    }
                } else {
                    match fit_axis {
                        FitAxis::Width => params.push(format!("c={columns}")),
                        FitAxis::Height => params.push(format!("r={visible}")),
                        FitAxis::Native => {}
                    }
                }

                let _ = source_width_px;
                let seq = if opts.placement_only {
                    format!("\x1b_G{}\x1b\\", params.join(","))
                } else {
                    encode_kitty_chunks(&params.join(","), png_base64)
                };

                Some(EncodedTerminalOutput {
                    sequence: Some(seq),
                    lines: None,
                    columns: *columns,
                    rows: visible,
                })
            }

            PreparedInner::Sixel {
                rgba,
                width_px,
                height_px,
                cell_height_px,
                columns,
                rows: _,
                max_colors,
                diffusion,
                palette_header,
                bands,
            } => {
                let top_px = (hidden * cell_height_px).min(height_px.saturating_sub(1));
                let end_px = ((hidden + visible) * cell_height_px).min(*height_px);
                let crop_h = end_px.saturating_sub(top_px).max(1);

                let sequence = if top_px % 6 == 0
                    && (crop_h % 6 == 0 || top_px + crop_h == *height_px)
                    && !bands.is_empty()
                {
                    let start_band = (top_px / 6) as usize;
                    let band_count = crop_h.div_ceil(6) as usize;
                    let end_band = (start_band + band_count).min(bands.len());
                    assemble_sixel_bands(
                        *width_px,
                        crop_h,
                        palette_header,
                        &bands[start_band..end_band],
                    )
                } else {
                    let row_bytes = (*width_px as usize) * 4;
                    let slice_start = (top_px as usize) * row_bytes;
                    let slice_end = ((top_px + crop_h) as usize) * row_bytes;
                    let raw = encode_sixel_slice(
                        &rgba[slice_start..slice_end],
                        *width_px,
                        crop_h,
                        *max_colors,
                        *diffusion,
                    )?;
                    normalize_sixel_frame(&raw, *width_px, crop_h)
                };

                Some(EncodedTerminalOutput {
                    sequence: Some(sequence),
                    lines: None,
                    columns: *columns,
                    rows: visible,
                })
            }

            PreparedInner::ITerm2 {
                payload_base64,
                raw_byte_len,
                fit_axis,
                display_width_px,
                columns,
                rows,
            } => {
                if cropped {
                    return None;
                }
                let width_param = match fit_axis {
                    FitAxis::Native => format!("{}px", display_width_px.round() as u32),
                    _ => columns.to_string(),
                };
                let sequence = format!(
                    "\x1b]1337;File=inline=1;size={raw_byte_len};width={width_param};height=auto:{payload_base64}\x07"
                );
                Some(EncodedTerminalOutput {
                    sequence: Some(sequence),
                    lines: None,
                    columns: *columns,
                    rows: *rows,
                })
            }

            PreparedInner::HalfBlock { lines, columns, .. } => {
                let start = hidden as usize;
                let end = (start + visible as usize).min(lines.len());
                Some(EncodedTerminalOutput {
                    sequence: None,
                    lines: Some(lines[start..end].to_vec()),
                    columns: *columns,
                    rows: (end - start) as u32,
                })
            }
        }
    }
}

pub fn prepare_terminal_image(bytes: &[u8], opts: PrepareOptions) -> Option<PreparedImage> {
    if bytes.is_empty() || bytes.len() > MAX_TERM_INPUT_BYTES {
        return None;
    }
    let probed = probe_image(bytes)?;
    let max_w = opts.max_width_cells.max(1);
    let cell_w = opts.cell_width_px.max(1);
    let cell_h = opts.cell_height_px.max(1);
    let max_h = opts
        .max_height_cells
        .unwrap_or_else(|| default_max_height_cells(max_w, cell_w, cell_h))
        .max(1);

    match opts.protocol {
        TerminalProtocol::Kitty => {
            prepare_kitty(bytes, probed, max_w, max_h, cell_w, cell_h, opts.quality)
        }
        TerminalProtocol::ITerm2 => prepare_iterm2(bytes, probed, max_w, max_h, cell_w, cell_h),
        TerminalProtocol::Sixel => prepare_sixel(
            bytes,
            max_w,
            max_h,
            cell_w,
            cell_h,
            opts.background_rgb,
            opts.quality,
        ),
        TerminalProtocol::HalfBlock => {
            prepare_halfblock(bytes, max_w, max_h, cell_w, cell_h, opts.background_rgb)
        }
    }
}

fn prepare_kitty(
    bytes: &[u8],
    probed: ProbedImage,
    max_w: u32,
    max_h: u32,
    cell_w: u32,
    cell_h: u32,
    quality: ImageQuality,
) -> Option<PreparedImage> {
    let width_px = probed.width_px;
    let height_px = probed.height_px;
    let mime = probed.mime;
    let layout = calculate_image_layout(
        width_px,
        height_px,
        max_w,
        Some(max_h),
        cell_w,
        cell_h,
        None,
    );
    let target_w = layout.display_width_px.round().max(1.0) as u32;
    let target_h = layout.display_height_px.round().max(1.0) as u32;

    // Fast path: already PNG and either high-quality or already reasonably close to display size.
    let can_passthrough_png = mime == ImageMime::Png
        && (quality == ImageQuality::High
            || (width_px <= target_w.saturating_mul(2) && height_px <= target_h.saturating_mul(2)));

    let (png_bytes, src_w, src_h) = if can_passthrough_png {
        (bytes.to_vec(), width_px, height_px)
    } else {
        let (decoded, _) = decode_rgba(
            bytes,
            MAX_TERM_INPUT_BYTES,
            MAX_TERM_DECODED_DIM,
            MAX_TERM_DECODED_PIXELS,
        )?;
        let resized = if quality == ImageQuality::Balanced
            && (decoded.width() > target_w.saturating_mul(2)
                || decoded.height() > target_h.saturating_mul(2))
        {
            resize_rgba(&decoded, target_w, target_h)?
        } else {
            decoded
        };
        let w = resized.width();
        let h = resized.height();
        (encode_png(&resized)?, w, h)
    };

    let png_base64 = BASE64.encode(&png_bytes);
    let byte_size = png_base64.len().min(u32::MAX as usize) as u32;
    Some(PreparedImage {
        protocol: TerminalProtocol::Kitty,
        columns: layout.columns,
        rows: layout.rows,
        width_px: src_w,
        height_px: src_h,
        byte_size,
        inner: PreparedInner::Kitty {
            png_base64,
            source_width_px: src_w,
            source_height_px: src_h,
            display_height_px: layout.display_height_px,
            cell_height_px: cell_h,
            fit_axis: layout.fit_axis,
            columns: layout.columns,
            rows: layout.rows,
        },
    })
}

fn prepare_iterm2(
    bytes: &[u8],
    probed: ProbedImage,
    max_w: u32,
    max_h: u32,
    cell_w: u32,
    cell_h: u32,
) -> Option<PreparedImage> {
    let width_px = probed.width_px;
    let height_px = probed.height_px;
    let mime = probed.mime;
    let layout = calculate_image_layout(
        width_px,
        height_px,
        max_w,
        Some(max_h),
        cell_w,
        cell_h,
        None,
    );
    let payload = if mime == ImageMime::Bmp {
        let (decoded, _) = decode_rgba(
            bytes,
            MAX_TERM_INPUT_BYTES,
            MAX_TERM_DECODED_DIM,
            MAX_TERM_DECODED_PIXELS,
        )?;
        encode_png(&decoded)?
    } else {
        bytes.to_vec()
    };
    let raw_byte_len = payload.len();
    let payload_base64 = BASE64.encode(&payload);
    let byte_size = payload_base64.len().min(u32::MAX as usize) as u32;
    Some(PreparedImage {
        protocol: TerminalProtocol::ITerm2,
        columns: layout.columns,
        rows: layout.rows,
        width_px,
        height_px,
        byte_size,
        inner: PreparedInner::ITerm2 {
            payload_base64,
            raw_byte_len,
            fit_axis: layout.fit_axis,
            display_width_px: layout.display_width_px,
            columns: layout.columns,
            rows: layout.rows,
        },
    })
}

fn prepare_sixel(
    bytes: &[u8],
    max_w: u32,
    max_h: u32,
    cell_w: u32,
    cell_h: u32,
    background_rgb: Option<[u8; 3]>,
    quality: ImageQuality,
) -> Option<PreparedImage> {
    let (decoded, _) = decode_rgba(
        bytes,
        MAX_TERM_INPUT_BYTES,
        MAX_TERM_DECODED_DIM,
        MAX_TERM_DECODED_PIXELS,
    )?;
    let max_pixels = match quality {
        ImageQuality::High => SIXEL_HIGH_MAX_PIXELS,
        ImageQuality::Balanced => SIXEL_BALANCED_MAX_PIXELS,
    };
    let layout = calculate_image_layout(
        decoded.width(),
        decoded.height(),
        max_w,
        Some(max_h),
        cell_w,
        cell_h,
        Some(max_pixels),
    );
    let mut target_w = (layout.display_width_px.round() as u32)
        .clamp(1, (layout.columns * cell_w).min(SIXEL_MAX_WIDTH));
    let mut target_h = (layout.display_height_px.round() as u32)
        .clamp(1, (layout.rows * cell_h).min(SIXEL_MAX_HEIGHT));

    // Enforce hard pixel cap after integer rounding.
    while (target_w as u64) * (target_h as u64) > max_pixels as u64
        && (target_w > 1 || target_h > 1)
    {
        if target_w >= target_h && target_w > 1 {
            target_w -= 1;
        } else {
            target_h -= 1;
        }
    }

    let resized = resize_rgba(&decoded, target_w, target_h)?;
    let mut rgba = resized.into_raw();
    composite_alpha_in_place(&mut rgba, background_rgb);

    let (max_colors, diffusion) = match quality {
        ImageQuality::High => (256u16, 0.875f32),
        ImageQuality::Balanced => (128u16, 0.0f32),
    };

    let raw_sixel = encode_sixel_slice(&rgba, target_w, target_h, max_colors, diffusion)?;
    let (palette_header, bands) = split_sixel_bands(&raw_sixel);
    let byte_size = (palette_header.len() + bands.iter().map(|b| b.len() + 1).sum::<usize>())
        .min(u32::MAX as usize) as u32;

    let columns = target_w.div_ceil(cell_w).max(1);
    let rows = target_h.div_ceil(cell_h).max(1);

    Some(PreparedImage {
        protocol: TerminalProtocol::Sixel,
        columns,
        rows,
        width_px: target_w,
        height_px: target_h,
        byte_size,
        inner: PreparedInner::Sixel {
            rgba,
            width_px: target_w,
            height_px: target_h,
            cell_height_px: cell_h,
            columns,
            rows,
            max_colors,
            diffusion,
            palette_header,
            bands,
        },
    })
}

fn prepare_halfblock(
    bytes: &[u8],
    max_w: u32,
    max_h: u32,
    cell_w: u32,
    cell_h: u32,
    background_rgb: Option<[u8; 3]>,
) -> Option<PreparedImage> {
    let (decoded, _) = decode_rgba(
        bytes,
        MAX_TERM_INPUT_BYTES,
        MAX_TERM_DECODED_DIM,
        MAX_TERM_DECODED_PIXELS,
    )?;
    let pixel_aspect = (cell_w as f64) / (cell_h as f64 / 2.0);
    let src_w = decoded.width() as f64;
    let src_h = decoded.height() as f64;

    let mut cols = (max_w as f64).min(src_w);
    let mut pixel_rows = ((cols * src_h * pixel_aspect) / src_w)
        .round()
        .max(1.0)
        .min(src_h);
    let max_px_rows = (max_h * 2) as f64;
    if pixel_rows > max_px_rows {
        pixel_rows = max_px_rows;
        cols = ((pixel_rows * src_w) / (src_h * pixel_aspect))
            .round()
            .clamp(1.0, max_w as f64);
    }
    let cols_u32 = (cols as u32).clamp(1, max_w);
    let pixel_rows_u32 = (pixel_rows as u32).clamp(1, max_h * 2);

    let resized = resize_rgba(&decoded, cols_u32, pixel_rows_u32)?;
    let mut rgba = resized.into_raw();
    composite_alpha_in_place(&mut rgba, background_rgb);

    let rows = pixel_rows_u32.div_ceil(2);
    let mut lines = Vec::with_capacity(rows as usize);
    let w = cols_u32 as usize;

    for row in 0..rows as usize {
        let top_y = row * 2;
        let bot_y = top_y + 1;
        let mut line = String::with_capacity(w * 24);
        let mut cur_fg: i32 = -2;
        let mut cur_bg: i32 = -2;

        for x in 0..w {
            let top = sample_rgba(&rgba, (top_y * w + x) * 4);
            let bot = if bot_y < pixel_rows_u32 as usize {
                sample_rgba(&rgba, (bot_y * w + x) * 4)
            } else {
                None
            };

            let (ch, fg, bg) = match (top, bot) {
                (None, None) => (' ', None, None),
                (Some(t), Some(b)) if t == b => (' ', None, Some(t)),
                (None, Some(b)) => ('▄', Some(b), None),
                (Some(t), b) => ('▀', Some(t), b),
            };

            let next_fg = rgb_key(fg);
            let next_bg = rgb_key(bg);
            if let Some(c) = fg {
                if next_fg != cur_fg {
                    line.push_str(&format!("\x1b[38;2;{};{};{}m", c[0], c[1], c[2]));
                    cur_fg = next_fg;
                }
            } else if cur_fg != -1 && ch != ' ' {
                line.push_str("\x1b[39m");
                cur_fg = -1;
            }
            if let Some(c) = bg {
                if next_bg != cur_bg {
                    line.push_str(&format!("\x1b[48;2;{};{};{}m", c[0], c[1], c[2]));
                    cur_bg = next_bg;
                }
            } else if cur_bg != -1 {
                line.push_str("\x1b[49m");
                cur_bg = -1;
            }
            line.push(ch);
        }
        line.push_str("\x1b[0m");
        lines.push(line);
    }

    let byte_size = lines
        .iter()
        .map(|l| l.len())
        .sum::<usize>()
        .min(u32::MAX as usize) as u32;
    Some(PreparedImage {
        protocol: TerminalProtocol::HalfBlock,
        columns: cols_u32,
        rows,
        width_px: cols_u32,
        height_px: pixel_rows_u32,
        byte_size,
        inner: PreparedInner::HalfBlock {
            lines,
            columns: cols_u32,
            rows,
        },
    })
}

fn sample_rgba(rgba: &[u8], offset: usize) -> Option<[u8; 3]> {
    if rgba[offset + 3] == 0 {
        None
    } else {
        Some([rgba[offset], rgba[offset + 1], rgba[offset + 2]])
    }
}

fn rgb_key(rgb: Option<[u8; 3]>) -> i32 {
    match rgb {
        None => -1,
        Some([r, g, b]) => ((r as i32) << 16) | ((g as i32) << 8) | (b as i32),
    }
}

fn composite_alpha_in_place(rgba: &mut [u8], background: Option<[u8; 3]>) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if let Some(bg) = background {
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                let a32 = a as u32;
                let inv = 255 - a32;
                px[0] = ((px[0] as u32 * a32 + bg[0] as u32 * inv + 127) / 255) as u8;
                px[1] = ((px[1] as u32 * a32 + bg[1] as u32 * inv + 127) / 255) as u8;
                px[2] = ((px[2] as u32 * a32 + bg[2] as u32 * inv + 127) / 255) as u8;
                px[3] = 255;
            }
        } else if a < SIXEL_ALPHA_THRESHOLD {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        } else {
            px[3] = 255;
        }
    }
}

fn encode_kitty_chunks(params: &str, base64_data: &str) -> String {
    if base64_data.len() <= KITTY_CHUNK_SIZE {
        return format!("\x1b_G{params};{base64_data}\x1b\\");
    }
    let mut out =
        String::with_capacity(base64_data.len() + (base64_data.len() / KITTY_CHUNK_SIZE + 2) * 20);
    let bytes = base64_data.as_bytes();
    let mut offset = 0usize;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + KITTY_CHUNK_SIZE).min(bytes.len());
        let chunk = &base64_data[offset..end];
        let last = end >= bytes.len();
        if first {
            out.push_str("\x1b_G");
            out.push_str(params);
            out.push_str(",m=1;");
            out.push_str(chunk);
            out.push_str("\x1b\\");
            first = false;
        } else if last {
            out.push_str("\x1b_Gm=0;");
            out.push_str(chunk);
            out.push_str("\x1b\\");
        } else {
            out.push_str("\x1b_Gm=1;");
            out.push_str(chunk);
            out.push_str("\x1b\\");
        }
        offset = end;
    }
    out
}

fn encode_sixel_slice(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_colors: u16,
    diffusion: f32,
) -> Option<String> {
    let options = EncodeOptions {
        max_colors: max_colors.clamp(2, 256),
        diffusion: diffusion.clamp(0.0, 1.0),
        quantize_method: QuantizeMethod::Wu,
    };
    sixel_encode(rgba, width as usize, height as usize, &options).ok()
}

/// Extract palette definitions and per-6-row band payloads from an `icy_sixel` DCS string.
fn split_sixel_bands(sixel: &str) -> (String, Vec<String>) {
    let body = sixel.find('q').map(|i| &sixel[i + 1..]).unwrap_or(sixel);
    let body = body.strip_suffix("\x1b\\").unwrap_or(body);

    // Skip optional raster attributes `"Pan;Pad;Ph;Pv`
    let after_raster = if let Some(rest) = body.strip_prefix('"') {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != ';')
            .unwrap_or(rest.len());
        &rest[end..]
    } else {
        body
    };

    // Split leading `#<idx>;2;<r>;<g>;<b>` palette declarations from band data.
    let mut idx = 0usize;
    let b = after_raster.as_bytes();
    while idx < b.len() && b[idx] == b'#' {
        let start = idx;
        idx += 1;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx < b.len() && b[idx] == b';' {
            // Palette definition `#c;2;r;g;b` (or HLS `#c;1;h;l;s`)
            while idx < b.len() && (b[idx].is_ascii_digit() || b[idx] == b';') {
                idx += 1;
            }
        } else {
            // Color selector `#c<data>` — band data begins here.
            idx = start;
            break;
        }
    }

    let palette_header = after_raster[..idx].to_string();
    let band_data = &after_raster[idx..];
    let bands = if band_data.is_empty() {
        vec!["?".to_string()]
    } else {
        band_data.split('-').map(|s| s.to_string()).collect()
    };
    (palette_header, bands)
}

fn assemble_sixel_bands(width: u32, height: u32, palette_header: &str, bands: &[String]) -> String {
    let estimated: usize =
        48 + palette_header.len() + bands.iter().map(|s| s.len() + 1).sum::<usize>();
    let mut out = String::with_capacity(estimated);
    out.push_str(&format!("\x1b7\x1bP0;1;0q\"1;1;{width};{height}"));
    out.push_str(palette_header);
    for (i, band) in bands.iter().enumerate() {
        if i > 0 {
            out.push('-');
        }
        out.push_str(band);
    }
    out.push_str("\x1b\\\x1b8");
    out
}

fn normalize_sixel_frame(raw_sixel: &str, width: u32, height: u32) -> String {
    let (palette_header, bands) = split_sixel_bands(raw_sixel);
    assemble_sixel_bands(width, height, &palette_header, &bands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let mut img = ImageBuffer::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([
                (x * 11 % 256) as u8,
                (y * 17 % 256) as u8,
                ((x + y) * 7 % 256) as u8,
                255,
            ]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn encodes_all_four_protocols_and_crops() {
        let png = sample_png(36, 36);
        for protocol in [
            TerminalProtocol::Kitty,
            TerminalProtocol::Sixel,
            TerminalProtocol::ITerm2,
            TerminalProtocol::HalfBlock,
        ] {
            let prepared = prepare_terminal_image(
                &png,
                PrepareOptions {
                    protocol,
                    max_width_cells: 10,
                    max_height_cells: Some(10),
                    cell_width_px: 9,
                    cell_height_px: 18,
                    background_rgb: Some([20, 20, 20]),
                    quality: ImageQuality::Balanced,
                },
            )
            .expect("prepare should succeed");

            let full = prepared
                .encode(EncodeSliceOptions {
                    image_id: Some(42),
                    ..Default::default()
                })
                .expect("full encode");

            match protocol {
                TerminalProtocol::Kitty => {
                    let seq = full.sequence.unwrap();
                    assert!(seq.starts_with("\x1b_Ga=T,f=100,q=2,C=1,i=42"));
                    let placement = prepared
                        .encode(EncodeSliceOptions {
                            hidden_top_rows: 1,
                            visible_rows: Some(1),
                            image_id: Some(42),
                            placement_only: true,
                            move_cursor: false,
                        })
                        .expect("cropped placement");
                    let pseq = placement.sequence.unwrap();
                    assert!(pseq.starts_with("\x1b_Ga=p,q=2,C=1,i=42,y=18,h=18"));
                }
                TerminalProtocol::Sixel => {
                    let seq = full.sequence.unwrap();
                    assert!(seq.starts_with("\x1b7\x1bP0;1;0q\"1;1;36;36"));
                    assert!(seq.ends_with("\x1b\\\x1b8"));
                    let cropped = prepared
                        .encode(EncodeSliceOptions {
                            hidden_top_rows: 1,
                            visible_rows: Some(1),
                            ..Default::default()
                        })
                        .expect("cropped sixel");
                    let cseq = cropped.sequence.unwrap();
                    assert!(cseq.starts_with("\x1b7\x1bP0;1;0q\"1;1;36;18"));
                    assert!(cseq.ends_with("\x1b\\\x1b8"));
                }
                TerminalProtocol::ITerm2 => {
                    let seq = full.sequence.unwrap();
                    assert!(seq.starts_with("\x1b]1337;File=inline=1;"));
                    assert!(
                        prepared
                            .encode(EncodeSliceOptions {
                                hidden_top_rows: 1,
                                visible_rows: Some(1),
                                ..Default::default()
                            })
                            .is_none()
                    );
                }
                TerminalProtocol::HalfBlock => {
                    let lines = full.lines.unwrap();
                    assert!(!lines.is_empty());
                    assert!(lines[0].contains("\x1b["));
                }
            }
        }
    }
}
