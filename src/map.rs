use std::{fmt::Write as _, sync::LazyLock};

use crate::{assets, slint_generated::MapFrame};

const PAN_MARGIN: f32 = 0.25;
const RASTER_LIMIT: f32 = 1600.0;

#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Rect {
    fn width(self) -> f32 {
        self.x1 - self.x0
    }

    fn height(self) -> f32 {
        self.y1 - self.y0
    }

    fn intersects(self, other: Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }
}

struct Projection {
    code: &'static str,
    lon: f32,
    lat: f32,
    marker: Option<(f32, f32)>,
}

struct Polygon {
    code: &'static str,
    bounds: Rect,
    path: &'static str,
}

fn read_number<'a>(fields: &mut impl Iterator<Item = &'a str>) -> Option<f32> {
    fields.next()?.parse().ok()
}

static PROJECTIONS: LazyLock<Vec<Projection>> = LazyLock::new(|| {
    include_str!("../assets/maps/pan-centers.tsv")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some(Projection {
                code: fields.next()?,
                lon: read_number(&mut fields)?,
                lat: read_number(&mut fields)?,
                marker: read_number(&mut fields).zip(read_number(&mut fields)),
            })
        })
        .collect()
});

static WORLD: LazyLock<Vec<Polygon>> = LazyLock::new(|| {
    include_str!("../assets/maps/pan-world.tsv")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some(Polygon {
                code: fields.next()?,
                bounds: Rect {
                    x0: read_number(&mut fields)?,
                    y0: read_number(&mut fields)?,
                    x1: read_number(&mut fields)?,
                    y1: read_number(&mut fields)?,
                },
                path: fields.next()?,
            })
        })
        .collect()
});

fn legacy_crop(code: &str, zoom: i32) -> Option<Rect> {
    let svg = match zoom {
        33 => assets::map_overview_33_svg(code),
        50 => assets::map_overview_50_svg(code),
        75 => assets::map_overview_svg(code),
        _ => assets::map_svg(code),
    }?;
    // The legacy viewBox is the reference for the approved geographic scale.
    let prefix_len = svg.iter().position(|&byte| byte == b'>')?;
    let (_, view_box) = std::str::from_utf8(&svg[..prefix_len])
        .ok()?
        .split_once("viewBox=\"")?;
    let mut values = view_box.trim_end_matches('"').split_ascii_whitespace();
    let x0 = read_number(&mut values)?;
    let y0 = read_number(&mut values)?;
    Some(Rect {
        x0,
        y0,
        x1: x0 + read_number(&mut values)?,
        y1: y0 + read_number(&mut values)?,
    })
}

struct Axis {
    start: f32,
    end: f32,
    center: f32,
    span: f32,
}

fn axis(old_min: f32, old_max: f32, world_min: f32, world_max: f32, span: f32, scale: f32) -> Axis {
    let span = span.min(world_max - world_min);
    let half = span / 2.0;
    let center = f32::midpoint(old_min, old_max)
        .clamp(world_min + half, (world_max - half).max(world_min + half));
    let room = ((RASTER_LIMIT / scale).max(span) - span) / 2.0;
    let margin = (span * PAN_MARGIN).min(room);
    Axis {
        start: old_min.min(center - half - margin).max(world_min),
        end: old_max.max(center + half + margin).min(world_max),
        center,
        span,
    }
}

pub(crate) fn frame(code: &str, zoom: i32, width: f32, height: f32) -> MapFrame {
    let Some(crop) = legacy_crop(code, zoom) else {
        return MapFrame::default();
    };
    let Ok(index) = PROJECTIONS.binary_search_by_key(&code, |projection| projection.code) else {
        return MapFrame::default();
    };
    if width <= 0.0 || height <= 0.0 {
        return MapFrame::default();
    }
    let projection = &PROJECTIONS[index];
    let sx = projection.lat.to_radians().cos().max(0.16);
    let scale = width.min(height) / crop.width() * zoom_factor(zoom);
    let horizontal = axis(
        crop.x0,
        crop.x1,
        -180.0 * sx,
        180.0 * sx,
        width / scale,
        scale,
    );
    let vertical = axis(
        crop.y0,
        crop.y1,
        projection.lat - 90.0,
        projection.lat + 90.0,
        height / scale,
        scale,
    );
    let window = Rect {
        x0: horizontal.start,
        y0: vertical.start,
        x1: horizontal.end,
        y1: vertical.end,
    };
    let svg = render(projection, sx, window);
    MapFrame {
        picture: slint::Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default(),
        origin_x: window.x0,
        origin_y: window.y0,
        scale,
        view_width: horizontal.span * scale,
        view_height: vertical.span * scale,
        content_width: window.width() * scale,
        content_height: window.height() * scale,
        start_x: horizontal.center,
        start_y: vertical.center,
    }
}

fn zoom_factor(zoom: i32) -> f32 {
    match zoom {
        150 => 1.5,
        200 => 2.0,
        250 => 2.5,
        300 => 3.0,
        _ => 1.0,
    }
}

fn render(projection: &Projection, sx: f32, window: Rect) -> String {
    let Rect { x0, y0, .. } = window;
    let (width, height) = (window.width(), window.height());
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{x0} {y0} {width} {height}"><rect x="{x0}" y="{y0}" width="{width}" height="{height}" fill="#e3f2fd"/>"##
    );
    // Adjacent longitude intervals only contribute their intersection with this at-most-360° window.
    for shift in [-360.0, 0.0, 360.0] {
        let offset = projection.lon - shift;
        let raw = Rect {
            x0: (window.x0 / sx) + offset,
            x1: (window.x1 / sx) + offset,
            y0: projection.lat - window.y1,
            y1: projection.lat - window.y0,
        };
        if raw.x1 <= -180.0 || raw.x0 >= 180.0 {
            continue;
        }
        let _ = write!(
            svg,
            r##"<g transform="translate({} {}) scale({sx} -1)" stroke="#fff" stroke-width="0.12">"##,
            -offset * sx,
            projection.lat
        );
        for polygon in WORLD
            .iter()
            .filter(|polygon| polygon.bounds.intersects(raw))
        {
            let fill = if polygon.code == projection.code {
                "#e53935"
            } else {
                "#cfd8dc"
            };
            let _ = write!(svg, r#"<path d="{}" fill="{fill}"/>"#, polygon.path);
        }
        svg.push_str("</g>");
    }
    if let Some((lon, lat)) = projection.marker {
        let x = ((lon - projection.lon + 180.0).rem_euclid(360.0) - 180.0) * sx;
        let y = projection.lat - lat;
        let _ = write!(
            svg,
            r##"<circle cx="{x}" cy="{y}" r="0.42" fill="#e53935" stroke="#fff" stroke-width="0.12"/>"##
        );
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_frame_preserves_scale_and_stops_at_world_edges() {
        let fiji = frame("fj", 33, 351.0, 182.0);
        assert!(fiji.picture.size().width > 0);
        assert!((fiji.view_width - 351.0).abs() < 0.01);
        assert!((fiji.view_height - 182.0).abs() < 0.01);
        assert!(fiji.content_width > fiji.view_width && fiji.content_height > fiji.view_height);
        let russia = frame("ru", 50, 351.0, 182.0);
        assert!((russia.view_width - 182.0).abs() < 0.01);
        assert!((russia.content_width - russia.view_width).abs() < 0.01);
        assert!(russia.content_height > russia.view_height);
        assert!(frame("ca", 75, 351.0, 182.0).scale > frame("ca", 50, 351.0, 182.0).scale);
        assert!(frame("ca", 50, 351.0, 182.0).scale > frame("ca", 33, 351.0, 182.0).scale);
    }
}
