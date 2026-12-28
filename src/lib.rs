#![deny(clippy::all)]

pub mod clipboard;
pub mod layout;
pub mod probe;
pub mod resize;
pub mod terminal;

use napi::Env;
use napi::bindgen_prelude::{AsyncTask, Buffer, Result, Task, Uint8Array};
use napi_derive::napi;

use crate::clipboard::{ClipboardImageOutput, read_clipboard_image as read_os_clipboard_image};
use crate::layout::calculate_image_layout as compute_layout;
use crate::probe::probe_image as probe_bytes;
use crate::resize::{
    ResizeConfig, ResizedImageOutput, convert_to_png as convert_bytes_to_png, resize_for_upload,
};
use crate::terminal::{
    EncodeSliceOptions, ImageQuality, PrepareOptions, PreparedImage, TerminalProtocol,
    prepare_terminal_image as prepare_image_internal,
};

#[napi(object)]
pub struct ImageInfo {
    pub width_px: u32,
    pub height_px: u32,
    pub mime_type: String,
    pub is_animated: bool,
}

#[napi(object)]
pub struct ImageLayoutOptions {
    pub width_px: u32,
    pub height_px: u32,
    pub max_width_cells: u32,
    pub max_height_cells: Option<u32>,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    pub max_target_pixels: Option<u32>,
}

#[napi(object)]
pub struct ImageLayoutResult {
    pub columns: u32,
    pub rows: u32,
    pub display_width_px: f64,
    pub display_height_px: f64,
    pub fit_axis: String,
}

#[napi(object)]
pub struct ResizeImageOptions {
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_bytes: Option<u32>,
    pub jpeg_quality: Option<u8>,
}

#[napi(object)]
pub struct ResizedImageResult {
    pub bytes: Buffer,
    pub mime_type: String,
    pub original_width: u32,
    pub original_height: u32,
    pub width: u32,
    pub height: u32,
    pub was_resized: bool,
}

#[napi(object)]
pub struct ClipboardImageResult {
    pub bytes: Buffer,
    pub mime_type: String,
}

#[napi(object)]
pub struct PrepareTerminalImageOptions {
    pub protocol: String,
    pub max_width_cells: u32,
    pub max_height_cells: Option<u32>,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    pub background_rgb: Option<Vec<u8>>,
    pub quality: Option<String>,
}

#[napi(object)]
pub struct EncodeTerminalImageOptions {
    pub hidden_top_rows: Option<u32>,
    pub visible_rows: Option<u32>,
    pub image_id: Option<u32>,
    pub placement_only: Option<bool>,
    pub move_cursor: Option<bool>,
}

#[napi(object)]
pub struct EncodedTerminalImage {
    pub sequence: Option<String>,
    pub lines: Option<Vec<String>>,
    pub columns: u32,
    pub rows: u32,
}

/// Fast header-only format and dimension probe (no pixel decode).
#[napi]
pub fn probe_image(bytes: Uint8Array) -> Option<ImageInfo> {
    let info = probe_bytes(bytes.as_ref())?;
    Some(ImageInfo {
        width_px: info.width_px,
        height_px: info.height_px,
        mime_type: info.mime.as_str().to_string(),
        is_animated: info.is_animated,
    })
}

/// Pure geometry math for terminal cell footprint without decoding pixels.
#[napi]
pub fn calculate_image_layout(options: ImageLayoutOptions) -> ImageLayoutResult {
    let layout = compute_layout(
        options.width_px,
        options.height_px,
        options.max_width_cells,
        options.max_height_cells,
        options.cell_width_px,
        options.cell_height_px,
        options.max_target_pixels,
    );
    ImageLayoutResult {
        columns: layout.columns,
        rows: layout.rows,
        display_width_px: layout.display_width_px,
        display_height_px: layout.display_height_px,
        fit_axis: layout.fit_axis.as_str().to_string(),
    }
}

pub struct ResizeImageTask {
    bytes: Vec<u8>,
    config: ResizeConfig,
}

#[napi]
impl Task for ResizeImageTask {
    type Output = Option<ResizedImageOutput>;
    type JsValue = Option<ResizedImageResult>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(resize_for_upload(&self.bytes, self.config))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(|res| ResizedImageResult {
            bytes: Buffer::from(res.bytes),
            mime_type: res.mime.as_str().to_string(),
            original_width: res.original_width,
            original_height: res.original_height,
            width: res.width,
            height: res.height,
            was_resized: res.was_resized,
        }))
    }
}

/// Resize and re-encode an image off the main thread to fit dimension and byte limits.
#[napi]
pub fn resize_image(
    bytes: Uint8Array,
    options: Option<ResizeImageOptions>,
) -> AsyncTask<ResizeImageTask> {
    let defaults = ResizeConfig::default();
    let config = match options {
        Some(opts) => ResizeConfig {
            max_width: opts.max_width.unwrap_or(defaults.max_width),
            max_height: opts.max_height.unwrap_or(defaults.max_height),
            max_bytes: opts
                .max_bytes
                .map(|b| b as usize)
                .unwrap_or(defaults.max_bytes),
            jpeg_quality: opts.jpeg_quality.unwrap_or(defaults.jpeg_quality),
        },
        None => defaults,
    };
    AsyncTask::new(ResizeImageTask {
        bytes: bytes.as_ref().to_vec(),
        config,
    })
}

pub struct ConvertToPngTask {
    bytes: Vec<u8>,
}

#[napi]
impl Task for ConvertToPngTask {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Buffer>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(convert_bytes_to_png(&self.bytes))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(Buffer::from))
    }
}

/// Decode any supported image format and re-encode it as PNG off the main thread.
#[napi]
pub fn convert_to_png(bytes: Uint8Array) -> AsyncTask<ConvertToPngTask> {
    AsyncTask::new(ConvertToPngTask {
        bytes: bytes.as_ref().to_vec(),
    })
}

pub struct ReadClipboardImageTask;

#[napi]
impl Task for ReadClipboardImageTask {
    type Output = Option<ClipboardImageOutput>;
    type JsValue = Option<ClipboardImageResult>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(read_os_clipboard_image())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(|res| ClipboardImageResult {
            bytes: Buffer::from(res.bytes),
            mime_type: res.mime.as_str().to_string(),
        }))
    }
}

/// Read an image from the native OS clipboard off the main thread.
/// Currently implemented on Windows; returns `null` on other platforms or when no image is available.
#[napi]
pub fn read_clipboard_image() -> AsyncTask<ReadClipboardImageTask> {
    AsyncTask::new(ReadClipboardImageTask)
}

/// Native-backed prepared terminal image handle (freed on `dispose()` or GC).
#[napi]
pub struct PreparedTerminalImage {
    protocol: String,
    columns: u32,
    rows: u32,
    width_px: u32,
    height_px: u32,
    byte_size: u32,
    inner: Option<PreparedImage>,
}

impl PreparedTerminalImage {
    fn from_prepared(prepared: PreparedImage) -> Self {
        Self {
            protocol: prepared.protocol.as_str().to_string(),
            columns: prepared.columns,
            rows: prepared.rows,
            width_px: prepared.width_px,
            height_px: prepared.height_px,
            byte_size: prepared.byte_size,
            inner: Some(prepared),
        }
    }
}

#[napi]
impl PreparedTerminalImage {
    #[napi(getter)]
    pub fn protocol(&self) -> String {
        self.protocol.clone()
    }

    #[napi(getter)]
    pub fn columns(&self) -> u32 {
        self.columns
    }

    #[napi(getter)]
    pub fn rows(&self) -> u32 {
        self.rows
    }

    #[napi(getter)]
    pub fn width_px(&self) -> u32 {
        self.width_px
    }

    #[napi(getter)]
    pub fn height_px(&self) -> u32 {
        self.height_px
    }

    #[napi(getter)]
    pub fn byte_size(&self) -> u32 {
        self.byte_size
    }

    /// Emit escape output for the full image or a vertical row slice.
    #[napi]
    pub fn encode(
        &self,
        options: Option<EncodeTerminalImageOptions>,
    ) -> Option<EncodedTerminalImage> {
        let prepared = self.inner.as_ref()?;
        let slice_opts = match options {
            Some(opts) => EncodeSliceOptions {
                hidden_top_rows: opts.hidden_top_rows.unwrap_or(0),
                visible_rows: opts.visible_rows,
                image_id: opts.image_id,
                placement_only: opts.placement_only.unwrap_or(false),
                move_cursor: opts.move_cursor.unwrap_or(false),
            },
            None => EncodeSliceOptions::default(),
        };
        let encoded = prepared.encode(slice_opts)?;
        Some(EncodedTerminalImage {
            sequence: encoded.sequence,
            lines: encoded.lines,
            columns: encoded.columns,
            rows: encoded.rows,
        })
    }

    /// Deterministically release native pixel buffers before V8 GC runs.
    #[napi]
    pub fn dispose(&mut self) {
        self.inner = None;
    }
}

fn parse_prepare_options(options: &PrepareTerminalImageOptions) -> Option<PrepareOptions> {
    let protocol = TerminalProtocol::parse(&options.protocol)?;
    let background_rgb = options.background_rgb.as_ref().and_then(|bg| {
        if bg.len() == 3 {
            Some([bg[0], bg[1], bg[2]])
        } else {
            None
        }
    });
    Some(PrepareOptions {
        protocol,
        max_width_cells: options.max_width_cells,
        max_height_cells: options.max_height_cells,
        cell_width_px: options.cell_width_px,
        cell_height_px: options.cell_height_px,
        background_rgb,
        quality: ImageQuality::parse(options.quality.as_deref()),
    })
}

pub struct PrepareTerminalImageTask {
    bytes: Vec<u8>,
    options: Option<PrepareOptions>,
}

#[napi]
impl Task for PrepareTerminalImageTask {
    type Output = Option<PreparedImage>;
    type JsValue = Option<PreparedTerminalImage>;

    fn compute(&mut self) -> Result<Self::Output> {
        let Some(opts) = self.options else {
            return Ok(None);
        };
        Ok(prepare_image_internal(&self.bytes, opts))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(PreparedTerminalImage::from_prepared))
    }
}

/// Decode, resize, alpha-composite, and prepare a terminal image off the main thread.
#[napi]
pub fn prepare_terminal_image(
    bytes: Uint8Array,
    options: PrepareTerminalImageOptions,
) -> AsyncTask<PrepareTerminalImageTask> {
    let parsed = parse_prepare_options(&options);
    AsyncTask::new(PrepareTerminalImageTask {
        bytes: bytes.as_ref().to_vec(),
        options: parsed,
    })
}

/// Synchronous variant of `prepareTerminalImage`.
#[napi]
pub fn prepare_terminal_image_sync(
    bytes: Uint8Array,
    options: PrepareTerminalImageOptions,
) -> Option<PreparedTerminalImage> {
    let parsed = parse_prepare_options(&options)?;
    prepare_image_internal(bytes.as_ref(), parsed).map(PreparedTerminalImage::from_prepared)
}
