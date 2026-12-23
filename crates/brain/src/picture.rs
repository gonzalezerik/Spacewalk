//! Turns an SVG, also one that is still being written, into the strokes a round
//! opaque brush can make. Everything is in units of a 1000 by 1000 picture.

use geo::{
    Area, BooleanOps, BoundingRect, Buffer, Distance, Euclidean, Length, LineString,
    MultiLineString, MultiPolygon, Point, Polygon,
};
use std::sync::OnceLock;
use usvg::tiny_skia_path::{PathSegment, Point as At};

pub const SIDE: f64 = 1000.;
/// Brush widths for a surface where any width is free.
const BRUSHES: [f64; 5] = [2., 4., 10., 26., 80.];

pub type Rgb = [u8; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub color: Rgb,
    pub width: f64,
    pub points: Vec<(f64, f64)>,
}

impl Stroke {
    /// Whether it is more than a level or upright line.
    pub fn is_shaped(&self) -> bool {
        let spread = |v: &dyn Fn(&(f64, f64)) -> f64| {
            let (low, high) = self
                .points
                .iter()
                .map(v)
                .fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
            high - low
        };
        spread(&|p| p.0) >= 40. && spread(&|p| p.1) >= 40.
    }

    pub fn length(&self) -> f64 {
        self.points
            .windows(2)
            .map(|p| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1))
            .sum()
    }
}

/// One element of the picture, in painting order.
#[derive(Clone, Debug)]
pub struct Shape {
    fill: Option<(Rgb, MultiPolygon<f64>)>,
    line: Option<(Rgb, f64, MultiLineString<f64>)>,
}

/// The largest complete part of an SVG that is still arriving, closed so that it
/// parses. A definition or a text is only used once all of it is there.
pub fn complete_part(text: &str) -> Option<String> {
    let start = text.find("<svg")?;
    let text = &text[start..];
    let mut open: Vec<&str> = Vec::new();
    let (mut at, mut good, mut depth) = (0, 0, 0);
    while let Some(next) = text[at..].find('<') {
        let tag = at + next;
        let rest = &text[tag..];
        if rest.starts_with("<!--") {
            match rest.find("-->") {
                Some(end) => at = tag + end + 3,
                None => break,
            }
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        at = tag + end + 1;
        if rest.starts_with("<?") || rest.starts_with("<!") {
            continue;
        }
        if let Some(name) = rest.strip_prefix("</") {
            let name = name[..end - 2].trim();
            if open.pop() != Some(name) {
                return None;
            }
            if open.is_empty() {
                return Some(text[..at].to_owned());
            }
        } else if !rest[..end].ends_with('/') {
            let name = rest[1..end].split_whitespace().next()?;
            open.push(name);
        }
        if open.iter().all(|name| matches!(*name, "svg" | "g")) {
            (good, depth) = (at, open.len());
        }
    }
    (depth > 0).then(|| {
        let mut part = text[..good].to_owned();
        for name in open[..depth].iter().rev() {
            part.push_str(&format!("</{name}>"));
        }
        part
    })
}

/// One font for every text; a picture never depends on what is installed.
struct OneFont;

impl usvg::FontResolver for OneFont {
    fn select_font(&self, _: &usvg::Font) -> Option<usvg::FontKey> {
        Some(usvg::FontKey(0))
    }
    fn select_fallback(
        &self,
        _: char,
        _: &usvg::Font,
        _: &[usvg::FontKey],
    ) -> Option<usvg::FontKey> {
        None
    }
    fn load(&self, _: usvg::FontKey) -> Option<usvg::FontData> {
        const FONT: &[u8] = include_bytes!("../assets/LiberationSans-Regular.ttf");
        Some(usvg::FontData::new(FONT, 0))
    }
}

pub fn shapes(svg: &str) -> anyhow::Result<Vec<Shape>> {
    // Models leave the namespaces out.
    let head = &svg[..svg.find('>').unwrap_or(0)];
    let mut names = String::new();
    if !head.contains("xmlns=") {
        names.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    if !head.contains("xmlns:xlink") {
        names.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }
    let svg = svg.replacen("<svg", &format!("<svg{names}"), 1);
    // A picture never needs anything from the disk or the network.
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &OneFont,
    };
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default(), &resolvers)?;
    let size = tree.size();
    let scale = SIDE as f32 / size.width().max(size.height());
    let fit = usvg::Transform::from_row(
        scale,
        0.,
        0.,
        scale,
        (SIDE as f32 - size.width() * scale) / 2.,
        (SIDE as f32 - size.height() * scale) / 2.,
    );
    let mut out = Vec::new();
    walk(tree.root(), 1., fit, &mut out);
    Ok(out)
}

fn walk(group: &usvg::Group, opacity: f32, fit: usvg::Transform, out: &mut Vec<Shape>) {
    let opacity = opacity * group.opacity().get();
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => walk(g, opacity, fit, out),
            usvg::Node::Path(p) if p.is_visible() => out.extend(shape(p, opacity, fit)),
            usvg::Node::Text(t) => {
                if !pen_text(t, opacity, fit, out) {
                    walk(t.flattened(), opacity, fit, out);
                }
            }
            _ => {}
        }
    }
}

fn tile_color(tile: &usvg::Group, opacity: f32) -> Option<Rgb> {
    tile.children().iter().find_map(|node| match node {
        usvg::Node::Group(g) => tile_color(g, opacity),
        usvg::Node::Path(p) => color(p.fill()?.paint(), opacity),
        _ => None,
    })
}

/// Paint as it looks on white; `None` when it is too faint to matter.
fn color(paint: &usvg::Paint, opacity: f32) -> Option<Rgb> {
    let middle = |stops: &[usvg::Stop]| {
        let stop = stops.get(stops.len() / 2)?;
        Some((stop.color(), stop.opacity().get()))
    };
    let (color, own) = match paint {
        usvg::Paint::Color(c) => (*c, 1.),
        usvg::Paint::LinearGradient(g) => middle(g.stops())?,
        usvg::Paint::RadialGradient(g) => middle(g.stops())?,
        // Not repeated, but never missing.
        usvg::Paint::Pattern(p) => return tile_color(p.root(), opacity),
    };
    let opacity = opacity * own;
    let on_white = |v: u8| (f32::from(v) * opacity + 255. * (1. - opacity)).round() as u8;
    (opacity >= 0.25).then(|| {
        [
            on_white(color.red),
            on_white(color.green),
            on_white(color.blue),
        ]
    })
}

fn flatten(path: &usvg::tiny_skia_path::Path) -> Vec<Vec<(f64, f64)>> {
    fn add(line: &mut Vec<(f64, f64)>, p: At) {
        let p = (f64::from(p.x), f64::from(p.y));
        if line.last() != Some(&p) {
            line.push(p);
        }
    }
    fn curve(line: &mut Vec<(f64, f64)>, corners: &[At], at: impl Fn(f32) -> At) {
        let length: f32 = corners.windows(2).map(|p| p[0].distance(p[1])).sum();
        let steps = (length / 9.).ceil().clamp(4., 60.) as usize;
        for i in 1..=steps {
            add(line, at(i as f32 / steps as f32));
        }
    }
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut last = At::from_xy(0., 0.);
    for segment in path.segments() {
        if let PathSegment::MoveTo(p) = segment {
            out.push(Vec::new());
            add(out.last_mut().unwrap(), p);
            last = p;
            continue;
        }
        let Some(line) = out.last_mut() else { continue };
        match segment {
            PathSegment::LineTo(p) => {
                add(line, p);
                last = p;
            }
            PathSegment::QuadTo(a, b) => {
                let from = last;
                curve(line, &[from, a, b], |t| {
                    let u = 1. - t;
                    At::from_xy(
                        u * u * from.x + 2. * u * t * a.x + t * t * b.x,
                        u * u * from.y + 2. * u * t * a.y + t * t * b.y,
                    )
                });
                last = b;
            }
            PathSegment::CubicTo(a, b, c) => {
                let from = last;
                curve(line, &[from, a, b, c], |t| {
                    let u = 1. - t;
                    let mix = |p: f32, q: f32, r: f32, s: f32| {
                        u * u * u * p + 3. * u * u * t * q + 3. * u * t * t * r + t * t * t * s
                    };
                    At::from_xy(mix(from.x, a.x, b.x, c.x), mix(from.y, a.y, b.y, c.y))
                });
                last = c;
            }
            PathSegment::Close => {
                if let Some(&first) = line.first() {
                    last = At::from_xy(first.0 as f32, first.1 as f32);
                    add(line, last);
                }
            }
            PathSegment::MoveTo(_) => unreachable!(),
        }
    }
    out.retain(|line| line.len() > 1);
    out
}

fn paper() -> MultiPolygon<f64> {
    geo::Rect::new((0., 0.), (SIDE, SIDE)).to_polygon().into()
}

fn on_paper(lines: impl IntoIterator<Item = Vec<(f64, f64)>>) -> MultiLineString<f64> {
    let lines = MultiLineString::new(lines.into_iter().map(LineString::from).collect());
    let inside = lines
        .0
        .iter()
        .flat_map(|l| &l.0)
        .all(|p| (0. ..=SIDE).contains(&p.x) && (0. ..=SIDE).contains(&p.y));
    if inside {
        lines
    } else {
        paper().clip(&lines, false)
    }
}

fn shape(path: &usvg::Path, opacity: f32, fit: usvg::Transform) -> Option<Shape> {
    let transform = path.abs_transform().post_concat(fit);
    let lines = flatten(&path.data().clone().transform(transform)?);
    let fill = path.fill().and_then(|fill| {
        let color = color(fill.paint(), opacity * fill.opacity().get())?;
        let mut area = MultiPolygon::<f64>::new(Vec::new());
        for line in lines.iter().filter(|l| l.len() > 2) {
            let part = MultiPolygon::from(Polygon::new(line.clone().into(), Vec::new()));
            area = area.xor(&part);
        }
        let area = area.intersection(&paper());
        (area.unsigned_area() > 6.).then_some((color, area))
    });
    let line = path.stroke().and_then(|stroke| {
        let color = color(stroke.paint(), opacity * stroke.opacity().get())?;
        let scale = (transform.sx * transform.sy - transform.kx * transform.ky)
            .abs()
            .sqrt();
        let width = f64::from(stroke.width().get() * scale);
        let lines = on_paper(lines.clone());
        (!lines.0.is_empty()).then_some((color, width, lines))
    });
    (fill.is_some() || line.is_some()).then_some(Shape { fill, line })
}

/// Letters made of single lines, as a hand writes them. Filled outlines of small
/// letters turn into blots. False when the words are large enough for outlines.
fn pen_text(text: &usvg::Text, opacity: f32, fit: usvg::Transform, out: &mut Vec<Shape>) -> bool {
    let transform = text.abs_transform().post_concat(fit);
    let scale = f64::from(
        (transform.sx * transform.sy - transform.kx * transform.ky)
            .abs()
            .sqrt(),
    );
    let size = |s: &usvg::TextSpan| f64::from(s.font_size().get()) * scale;
    if text
        .chunks()
        .iter()
        .flat_map(|c| c.spans())
        .any(|s| size(s) > 90.)
    {
        return false;
    }
    let mut pen = At::from_xy(0., 0.);
    for chunk in text.chunks() {
        pen = At::from_xy(chunk.x().unwrap_or(pen.x), chunk.y().unwrap_or(pen.y));
        let mut start = pen;
        transform.map_point(&mut start);
        let Some(span) = chunk.spans().first() else {
            continue;
        };
        let size = size(span);
        let (mut lines, mut wide) = letters(chunk.text(), size / 28.);
        // No wider than the font the picture was laid out for.
        let room = size * 0.62 * chunk.text().chars().count() as f64;
        let narrow = (room / wide.max(1.)).min(1.);
        wide *= narrow;
        let left = match chunk.anchor() {
            usvg::TextAnchor::Start => 0.,
            usvg::TextAnchor::Middle => -wide / 2.,
            usvg::TextAnchor::End => -wide,
        };
        let down = match span.dominant_baseline() {
            usvg::DominantBaseline::Middle | usvg::DominantBaseline::Central => size * 0.35,
            _ => 0.,
        };
        for point in lines.iter_mut().flatten() {
            point.0 = f64::from(start.x) + left + point.0 * narrow;
            point.1 += f64::from(start.y) + down;
        }
        pen.x += (wide / scale) as f32;
        let ink = span
            .fill()
            .and_then(|f| color(f.paint(), opacity * f.opacity().get()))
            .unwrap_or([0, 0, 0]);
        let bold = span.font().weight() >= 600;
        let width = (size / if bold { 9. } else { 14. }).clamp(1.8, 10.);
        let lines = on_paper(lines);
        if !lines.0.is_empty() {
            out.push(Shape {
                fill: None,
                line: Some((ink, width, lines)),
            });
        }
    }
    true
}

/// Hershey's single-line alphabet, with the baseline at zero.
fn letters(text: &str, scale: f64) -> (Vec<Vec<(f64, f64)>>, f64) {
    type Glyph = (f64, Vec<Vec<(f64, f64)>>);
    static GLYPHS: OnceLock<Vec<Glyph>> = OnceLock::new();
    // One character a line, from space on: its width, then lines around its middle.
    let glyphs = GLYPHS.get_or_init(|| {
        let number = |s: &str| s.parse::<f64>().expect("glyph number");
        let point = |s: &str| s.split_once(',').map(|(x, y)| (number(x), number(y) - 9.));
        include_str!("../assets/hershey-futural.txt")
            .lines()
            .map(|line| {
                let mut parts = line.split(';');
                let width = number(parts.next().expect("glyph width"));
                (
                    width,
                    parts
                        .map(|p| p.split(' ').filter_map(point).collect())
                        .collect(),
                )
            })
            .collect()
    });
    let (mut out, mut x) = (Vec::new(), 0.);
    for c in text.chars() {
        let glyph = (c as usize).checked_sub(32).and_then(|i| glyphs.get(i));
        let (width, lines) = glyph.unwrap_or(&glyphs[usize::from(b'?' - 32)]);
        for line in lines.iter().filter(|l| l.len() > 1) {
            let place = |p: &(f64, f64)| (x + (p.0 + width / 2.) * scale, p.1 * scale);
            out.push(line.iter().map(place).collect());
        }
        x += width * scale;
    }
    (out, x)
}

fn nearest(brushes: &[f64], width: f64) -> f64 {
    let far = |b: &f64| (b - width).abs();
    *brushes
        .iter()
        .min_by(|a, b| far(a).total_cmp(&far(b)))
        .unwrap()
}

impl Shape {
    /// Covers the whole paper, like a background.
    pub fn is_background(&self) -> bool {
        self.fill
            .as_ref()
            .is_some_and(|(_, area)| area.unsigned_area() > SIDE * SIDE * 0.9)
    }

    /// Colour of a filled shape without an outline.
    pub fn bare_fill(&self) -> Option<Rgb> {
        let fill = self.fill.as_ref().map(|(color, _)| *color);
        fill.filter(|_| self.line.is_none())
    }

    pub fn is_white(&self) -> bool {
        self.line.is_none() && self.fill.as_ref().is_some_and(|(c, _)| *c == [255; 3])
    }

    /// Fill first, outline last. `brush` is the only width there is, if fixed.
    pub fn strokes(&self, brush: Option<f64>) -> Vec<Stroke> {
        let fixed = brush.map(|b| [b]);
        let brushes: &[f64] = fixed.as_ref().map_or(&BRUSHES, |b| b);
        let mut out = Vec::new();
        if let Some((color, area)) = &self.fill {
            for part in &area.0 {
                fill(part, *color, brushes, &mut out);
            }
        }
        if let Some((color, width, lines)) = &self.line {
            let width = nearest(brushes, *width);
            out.extend(lines.0.iter().map(|l| Stroke {
                color: *color,
                width,
                points: plain(l),
            }));
        }
        out.retain(|s| s.points.len() > 1);
        out
    }
}

fn plain(line: &LineString<f64>) -> Vec<(f64, f64)> {
    line.0.iter().map(|p| (p.x, p.y)).collect()
}

/// Back and forth inside the edge, then once around it.
fn fill(part: &Polygon<f64>, color: Rgb, brushes: &[f64], out: &mut Vec<Stroke>) {
    let around = Euclidean.length(part.exterior())
        + part
            .interiors()
            .iter()
            .map(|r| Euclidean.length(r))
            .sum::<f64>();
    let thickness = 2. * part.unsigned_area() / around.max(1.);
    let width = *brushes
        .iter()
        .rev()
        .find(|b| thickness > **b * 0.8)
        .unwrap_or(&brushes[0]);
    let mut inner = part.buffer(-width / 2.);
    if inner.0.is_empty() {
        inner = part.buffer(-width / 4.);
    }
    let mut stroke = |points: Vec<(f64, f64)>| {
        out.push(Stroke {
            color,
            width,
            points,
        })
    };
    if inner.0.is_empty() {
        // Thinner than the brush: one line through it is all that fits.
        stroke(plain(part.exterior()));
        return;
    }
    for area in &inner.0 {
        for line in rows(area, width) {
            stroke(line);
        }
        stroke(plain(area.exterior()));
        for hole in area.interiors() {
            stroke(plain(hole));
        }
    }
    // A wide brush rounds the corners off; a finer one goes round once more.
    let finer = brushes.iter().rev().find(|b| **b < width);
    if let Some(&finer) = finer.filter(|_| width > 20.) {
        for area in &part.buffer(-finer / 2.).0 {
            for ring in std::iter::once(area.exterior()).chain(area.interiors()) {
                out.push(Stroke {
                    color,
                    width: finer,
                    points: plain(ring),
                });
            }
        }
    }
}

fn rows(area: &Polygon<f64>, width: f64) -> Vec<Vec<(f64, f64)>> {
    let Some(bounds) = area.bounding_rect() else {
        return Vec::new();
    };
    // Along the longer side, to lift the brush less.
    let upright = bounds.height() > bounds.width();
    let turn = |p: (f64, f64)| if upright { (p.1, p.0) } else { p };
    let (top, bottom) = if upright {
        (bounds.min().x, bounds.max().x)
    } else {
        (bounds.min().y, bounds.max().y)
    };
    let edges: Vec<_> = std::iter::once(area.exterior())
        .chain(area.interiors())
        .flat_map(|ring| ring.lines())
        .map(|l| (turn((l.start.x, l.start.y)), turn((l.end.x, l.end.y))))
        .collect();
    let count = ((bottom - top) / (width * 0.75)).ceil().max(1.) as usize;
    let mut lines: Vec<(usize, Vec<(f64, f64)>)> = Vec::new();
    for row in 0..count {
        let y = top + (bottom - top) * (row as f64 + 0.5) / count as f64;
        let mut crossings: Vec<f64> = edges
            .iter()
            .filter(|(a, b)| (a.1 <= y) != (b.1 <= y))
            .map(|(a, b)| a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0))
            .collect();
        crossings.sort_by(f64::total_cmp);
        for pair in crossings.chunks_exact(2) {
            let (mut from, mut to) = ((pair[0], y), (pair[1], y));
            if to.0 - from.0 < 0.5 {
                continue;
            }
            if row % 2 == 1 {
                std::mem::swap(&mut from, &mut to);
            }
            // The brush stays down while the way to the next row is inside.
            let near = |end: (f64, f64)| {
                (0..=4).all(|i| {
                    let t = f64::from(i) / 4.;
                    let p = turn((end.0 + (from.0 - end.0) * t, end.1 + (from.1 - end.1) * t));
                    Euclidean.distance(&Point::new(p.0, p.1), area) < width * 0.3
                })
            };
            match lines
                .iter_mut()
                .find(|(last, line)| last + 1 == row && near(*line.last().unwrap()))
            {
                Some((last, line)) => {
                    *last = row;
                    line.extend([from, to]);
                }
                None => lines.push((row, vec![from, to])),
            }
        }
    }
    lines
        .into_iter()
        .map(|(_, line)| line.into_iter().map(turn).collect())
        .collect()
}

/// A pen drawing: outlines only, and nothing that a later shape covers.
pub fn sketch(shapes: &[Shape], width: f64) -> Vec<Stroke> {
    let mut lines: Vec<MultiLineString<f64>> = Vec::new();
    for shape in shapes.iter().filter(|s| !s.is_background()) {
        if let Some((_, area)) = &shape.fill {
            let cover = area.buffer(-0.5);
            if !cover.0.is_empty() {
                for line in &mut lines {
                    *line = cover.clip(line, true);
                }
            }
            lines.push(MultiLineString::new(
                area.0
                    .iter()
                    .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()))
                    .cloned()
                    .collect(),
            ));
        } else if let Some((_, _, line)) = &shape.line {
            lines.push(line.clone());
        }
    }
    lines
        .iter()
        .flat_map(|l| joined(&l.0))
        .map(|points| Stroke {
            color: [0; 3],
            width,
            points,
        })
        .filter(|s| s.length() > 6.)
        .collect()
}

/// Clipping cuts a ring where it began; joining it again saves lifting the pen.
fn joined(lines: &[LineString<f64>]) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 0.6;
    for line in lines.iter().filter(|l| l.0.len() > 1) {
        let mut line = plain(line);
        while let Some(i) = out.iter().position(|o| {
            let ends = [o[0], o[o.len() - 1]];
            !close(ends[0], ends[1])
                && ends
                    .iter()
                    .any(|e| close(*e, line[0]) || close(*e, line[line.len() - 1]))
        }) {
            let mut other = out.swap_remove(i);
            let (first, last) = (line[0], line[line.len() - 1]);
            if close(other[0], first) || close(other[0], last) {
                other.reverse();
            }
            if close(other[other.len() - 1], last) {
                line.reverse();
            }
            other.extend(line.into_iter().skip(1));
            line = other;
            if close(line[0], line[line.len() - 1]) {
                break;
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUSE: &str = r##"<svg viewBox="0 0 1000 1000"><rect width="1000" height="1000" fill="white"/>
<g transform="translate(100 0)"><rect x="200" y="400" width="400" height="400" fill="#cc8844" stroke="black" stroke-width="6"/>
<polygon points="180,400 400,200 620,400" fill="red"/></g><!-- a > b --><text x="500" y="900" text-anchor="middle" font-size="40">Home</text>
<circle cx="800" cy="200" r="60" fill="gold"/></svg>"##;

    #[test]
    fn every_prefix_gives_the_same_shapes_in_the_same_order() {
        let whole = shapes(HOUSE).unwrap();
        assert_eq!(whole.len(), 5);
        let mut seen = 0;
        for end in 0..=HOUSE.len() {
            let Some(part) = complete_part(&HOUSE[..end]) else {
                continue;
            };
            let now = shapes(&part).unwrap();
            assert!(now.len() >= seen, "shapes disappeared at {end}");
            for (a, b) in now.iter().zip(&whole) {
                assert_eq!(a.strokes(None), b.strokes(None));
            }
            seen = now.len();
        }
        assert_eq!(seen, 5);
    }

    #[test]
    fn a_fill_covers_its_shape_and_stays_inside() {
        let house = shapes(HOUSE).unwrap();
        let strokes = house[2].strokes(None);
        let roof: MultiPolygon<f64> = Polygon::new(
            vec![(280., 400.), (500., 200.), (720., 400.)].into(),
            vec![],
        )
        .into();
        let mut painted = MultiPolygon::new(vec![]);
        for s in &strokes {
            painted = painted.union(&LineString::from(s.points.clone()).buffer(s.width / 2.));
        }
        assert!(roof.difference(&painted).unsigned_area() < roof.unsigned_area() * 0.02);
        assert!(painted.difference(&roof.buffer(1.)).unsigned_area() < 10.);
    }

    #[test]
    fn a_pattern_fill_is_not_missing() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000"><defs><pattern id="t" width="50" height="50" patternUnits="userSpaceOnUse"><rect width="50" height="50" fill="#0a3d6b"/></pattern></defs><rect width="500" height="500" fill="url(#t)"/></svg>"##;
        let shapes = shapes(svg).unwrap();
        assert_eq!(shapes[0].fill.as_ref().unwrap().0, [10, 61, 107]);
    }

    #[test]
    fn a_sketch_hides_what_is_behind() {
        let svg = r#"<svg viewBox="0 0 1000 1000"><rect x="100" y="100" width="400" height="400" fill="blue"/><rect x="300" y="300" width="400" height="400" fill="red"/></svg>"#;
        let lines = sketch(&shapes(svg).unwrap(), 4.);
        assert_eq!(lines.len(), 2);
        let hidden = |p: &(f64, f64)| p.0 > 302. && p.0 < 698. && p.1 > 302. && p.1 < 698.;
        assert!(!lines.iter().flat_map(|l| &l.points).any(hidden));
    }

    #[test]
    fn small_words_are_single_lines_and_large_ones_have_outlines() {
        let word = |size: u32| {
            format!(
                r#"<svg viewBox="0 0 1000 1000"><text x="100" y="500" font-size="{size}">Hi</text></svg>"#
            )
        };
        let small = shapes(&word(40)).unwrap();
        assert!(small[0].fill.is_none());
        let bounds = small[0].line.as_ref().unwrap().2.bounding_rect().unwrap();
        assert!(bounds.min().y > 460. && bounds.max().y < 502., "{bounds:?}");
        assert!(shapes(&word(200)).unwrap()[0].fill.is_some());
    }
}
