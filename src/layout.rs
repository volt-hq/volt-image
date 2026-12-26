#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitAxis {
    Native,
    Width,
    Height,
}

impl FitAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Width => "width",
            Self::Height => "height",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageLayoutMetrics {
    pub columns: u32,
    pub rows: u32,
    pub display_width_px: f64,
    pub display_height_px: f64,
    pub fit_axis: FitAxis,
}

/// Compute terminal cell footprint and display pixel dimensions without upscaling small images.
pub fn calculate_image_layout(
    width_px: u32,
    height_px: u32,
    max_width_cells: u32,
    max_height_cells: Option<u32>,
    cell_width_px: u32,
    cell_height_px: u32,
    max_target_pixels: Option<u32>,
) -> ImageLayoutMetrics {
    let max_w = max_width_cells.max(1);
    let max_h = max_height_cells.map(|h| h.max(1));
    let img_w = width_px.max(1) as f64;
    let img_h = height_px.max(1) as f64;
    let cell_w = cell_width_px.max(1) as f64;
    let cell_h = cell_height_px.max(1) as f64;

    let width_scale = (max_w as f64 * cell_w) / img_w;
    let height_scale = max_h
        .map(|h| (h as f64 * cell_h) / img_h)
        .unwrap_or(f64::INFINITY);
    let mut scale = 1.0f64.min(width_scale).min(height_scale);

    let mut pixel_clamped = false;
    if let Some(max_px) = max_target_pixels {
        let cap = max_px.max(1) as f64;
        let area = (img_w * scale) * (img_h * scale);
        if area > cap {
            scale *= (cap / area).sqrt();
            pixel_clamped = true;
        }
    }

    let display_width_px = (img_w * scale).max(1.0);
    let display_height_px = (img_h * scale).max(1.0);
    let columns = (display_width_px / cell_w)
        .ceil()
        .max(1.0)
        .min(max_w as f64) as u32;
    let rows = {
        let r = (display_height_px / cell_h).ceil().max(1.0);
        match max_h {
            Some(mh) => r.min(mh as f64) as u32,
            None => r as u32,
        }
    };

    let fit_axis = if scale >= 1.0 && !pixel_clamped {
        FitAxis::Native
    } else if !pixel_clamped && height_scale < width_scale {
        FitAxis::Height
    } else {
        FitAxis::Width
    };

    ImageLayoutMetrics {
        columns,
        rows,
        display_width_px,
        display_height_px,
        fit_axis,
    }
}

/// Default portrait-friendly height cap (1.5x visual width).
pub fn default_max_height_cells(
    max_width_cells: u32,
    cell_width_px: u32,
    cell_height_px: u32,
) -> u32 {
    let max_w = max_width_cells.max(1) as f64;
    let cell_w = cell_width_px.max(1) as f64;
    let cell_h = cell_height_px.max(1) as f64;
    ((max_w * 1.5 * cell_w) / cell_h).ceil().max(1.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_native_small_images_and_clamps_tall_images() {
        let small = calculate_image_layout(10, 20, 60, Some(40), 10, 20, None);
        assert_eq!(small.columns, 1);
        assert_eq!(small.rows, 1);
        assert_eq!(small.fit_axis, FitAxis::Native);

        let tall = calculate_image_layout(100, 1000, 10, Some(8), 10, 20, None);
        assert_eq!(tall.rows, 8);
        assert_eq!(tall.columns, 2);
        assert_eq!(tall.fit_axis, FitAxis::Height);

        let clamped = calculate_image_layout(1440, 810, 160, Some(80), 9, 18, Some(550_000));
        assert!(clamped.display_width_px * clamped.display_height_px <= 550_001.0);
        assert!(clamped.columns < 160);
    }
}
