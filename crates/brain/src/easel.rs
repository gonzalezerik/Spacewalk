//! Draws a picture stroke by stroke while it is being written: over the screen,
//! or with the mouse on the canvas of a drawing program.

use crate::BrainIo;
use crate::picture::{Rgb, SIDE, Shape, Stroke, sketch};
use crate::services::Drawer;
use anyhow::{Result, ensure};
use protocol::{Command, CommandId, Frame};
use std::collections::VecDeque;
use std::time::Duration;

/// Picture units per second for a pen over the screen: quick, but followable.
const PEN_SPEED: f64 = 2600.;
/// Picture units a pen moves between two updates.
const PEN_STEP: f64 = 90.;
/// Longest mouse stroke in screen pixels, so that stopping never takes long.
const MOUSE_REACH: f64 = 1500.;
/// Strokes on their way to the client; enough to hide the network's delay.
const AHEAD: usize = 3;

/// The part of the frame that something fills, in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn new([x1, y1, x2, y2]: [f64; 4], frame: (u32, u32)) -> Self {
        let at =
            |v: f64, size: u32| (v.clamp(0., 1000.) / 1000. * f64::from(size - 1)).round() as usize;
        Self {
            left: at(x1.min(x2), frame.0),
            top: at(y1.min(y2), frame.1),
            right: at(x1.max(x2), frame.0),
            bottom: at(y1.max(y2), frame.1),
        }
    }
    fn wider(self, reach: usize, frame: &Frame) -> Self {
        Self {
            left: self.left.saturating_sub(reach),
            top: self.top.saturating_sub(reach),
            right: (self.right + reach).min(frame.width as usize - 1),
            bottom: (self.bottom + reach).min(frame.height as usize - 1),
        }
    }
    fn width(self) -> usize {
        self.right - self.left
    }
    fn height(self) -> usize {
        self.bottom - self.top
    }
}

fn pixel(frame: &Frame, x: usize, y: usize) -> Rgb {
    let i = (y * frame.width as usize + x) * 3;
    [frame.rgb[i], frame.rgb[i + 1], frame.rgb[i + 2]]
}

fn apart(a: Rgb, b: Rgb) -> u32 {
    (0..3)
        .map(|i| u32::from(a[i].abs_diff(b[i])))
        .max()
        .unwrap()
}

/// How different two colours look, roughly: lightness counts most.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let split = |c: Rgb| {
        let [r, g, b] = c.map(f64::from);
        let light = 0.299 * r + 0.587 * g + 0.114 * b;
        (light, r - light, b - light)
    };
    let (a, b) = (split(a), split(b));
    // A wrong brightness is noticed sooner than a slightly wrong hue.
    2. * (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)
}

/// The swatch to paint a colour with. A tint stays a colour: white paint on
/// white paper would leave nothing to see.
fn swatch(colors: &[(Rgb, (usize, usize))], wanted: Rgb) -> Option<(Rgb, (usize, usize))> {
    let tint = |c: Rgb| c.iter().max().unwrap() - c.iter().min().unwrap();
    let pale = |c: Rgb| c.iter().all(|v| *v >= 235);
    let closest = |keep: &dyn Fn(Rgb) -> bool| {
        colors
            .iter()
            .filter(|(c, _)| keep(*c))
            .min_by(|a, b| contrast(a.0, wanted).total_cmp(&contrast(b.0, wanted)))
            .copied()
    };
    let colored = (tint(wanted) >= 24).then(|| closest(&|c| !pale(c) && tint(c) >= 24));
    colored
        .flatten()
        .filter(|c| !tinted_away(c.0, wanted))
        .or_else(|| closest(&|_| true))
}

/// Whether a swatch has a clearly different hue than the wanted colour.
fn tinted_away(swatch: Rgb, wanted: Rgb) -> bool {
    let hue = |c: Rgb| {
        let [r, g, b] = c.map(f64::from);
        (3f64.sqrt() * (g - b)).atan2(2. * r - g - b)
    };
    let turn = (hue(swatch) - hue(wanted)).abs();
    turn.min(std::f64::consts::TAU - turn) > 0.8
}

/// Where the paper really ends. The planner's box is an estimate, and a stroke
/// outside the canvas would drag something else.
fn canvas(frame: &Frame, guess: Area) -> Result<Area, String> {
    const NOT_EMPTY: &str = "there is no empty page where canvas_2d was. Make a new empty image, or close what covers it.";
    // Mostly the page is white and stands out, even when the box missed it.
    // Toolbars and panels may float on it.
    let everything = guess.wider(frame.width.max(frame.height) as usize, frame);
    let page = regions(frame, everything, SPECKLED)
        .into_iter()
        .filter(|r| {
            r.color.iter().all(|v| *v >= 225)
                && r.area.width() >= 40
                && r.area.height() >= 40
                && r.count * 4 >= r.area.width() * r.area.height() * 3
                && r.area.left < guess.right
                && guess.left < r.area.right
                && r.area.top < guess.bottom
                && guess.top < r.area.bottom
        })
        .max_by_key(|r| r.count);
    let (area, paper) = match page {
        Some(page) => (page.area, page.color),
        None => {
            let mut counts = std::collections::HashMap::<Rgb, usize>::new();
            for y in (guess.top..guess.bottom).step_by(3) {
                for x in (guess.left..guess.right).step_by(3) {
                    let color = pixel(frame, x, y).map(|v| v / 12);
                    *counts.entry(color).or_default() += 1;
                }
            }
            let common = counts.into_iter().max_by_key(|(_, n)| *n);
            let Some((common, _)) = common else {
                return Err(NOT_EMPTY.into());
            };
            (guess, common.map(|v| (v * 12).saturating_add(6)))
        }
    };
    let page_side = area.width().min(area.height());
    let area = emptiest(frame, &area, paper).ok_or(NOT_EMPTY)?;
    let side = area.width().min(area.height());
    if side * 2 < page_side {
        return Err(NOT_EMPTY.into());
    }
    if side * 5 < frame.width.min(frame.height) as usize {
        return Err("the page is too small on the screen. Make the program's window fill the screen, or if it already does, zoom in on the page.".into());
    }
    Ok(area)
}

/// The part of a page around its largest empty square. Faint thin lines, such
/// as a grid or the border between pages, do not count as something on it.
fn emptiest(frame: &Frame, page: &Area, paper: Rgb) -> Option<Area> {
    const CELL: usize = 8;
    let (columns, rows) = (page.width() / CELL, page.height() / CELL);
    let empty = |column: usize, row: usize| {
        let mut faint = 0;
        for y in 0..CELL {
            for x in 0..CELL {
                let (x, y) = (page.left + column * CELL + x, page.top + row * CELL + y);
                match apart(pixel(frame, x, y), paper) {
                    0..=14 => {}
                    15..=70 => faint += 1,
                    _ => return false,
                }
            }
        }
        faint * 20 <= CELL * CELL * 9
    };
    let empty: Vec<Vec<bool>> = (0..rows)
        .map(|row| (0..columns).map(|column| empty(column, row)).collect())
        .collect();
    // Side of the largest empty square that ends at each cell.
    let mut sides = vec![vec![0usize; columns + 1]; rows + 1];
    let (mut side, mut right, mut bottom) = (0, 0, 0);
    for row in 1..=rows {
        for column in 1..=columns {
            if empty[row - 1][column - 1] {
                let around = sides[row - 1][column]
                    .min(sides[row][column - 1])
                    .min(sides[row - 1][column - 1]);
                sides[row][column] = around + 1;
                if around + 1 > side {
                    (side, right, bottom) = (around + 1, column, row);
                }
            }
        }
    }
    if side == 0 {
        return None;
    }
    // Then as far as the page stays empty, so that the picture is centred.
    let (mut left, mut top) = (right - side, bottom - side);
    while left > 0 && (top..bottom).all(|row| empty[row][left - 1]) {
        left -= 1;
    }
    while right < columns && (top..bottom).all(|row| empty[row][right]) {
        right += 1;
    }
    while top > 0 && (left..right).all(|column| empty[top - 1][column]) {
        top -= 1;
    }
    while bottom < rows && (left..right).all(|column| empty[bottom][column]) {
        bottom += 1;
    }
    Some(Area {
        left: page.left + left * CELL,
        top: page.top + top * CELL,
        right: page.left + right * CELL,
        bottom: page.top + bottom * CELL,
    })
}

/// The colours a program offers. The planner's box often misses a row, so the
/// palette grows from the squares inside it to their neighbours of equal size.
fn swatches(frame: &Frame, guess: Area) -> Vec<(Rgb, (usize, usize))> {
    // Compressed video speckles small squares: when that breaks them up, look
    // again with more tolerance.
    let exact = swatches_within(frame, guess, SAME);
    let loose = swatches_within(frame, guess, SPECKLED);
    let mut found = if loose.len() > exact.len() {
        loose
    } else {
        exact
    };
    found.extend(black(frame, &found));
    found
}

/// A black swatch that melted into a dark toolbar: a gap in the row. Not beside
/// the row, where a dark spot may be anything.
fn black(frame: &Frame, found: &[(Rgb, (usize, usize))]) -> Option<(Rgb, (usize, usize))> {
    let dark = |c: Rgb| c.iter().all(|v| *v <= 40);
    if found.len() < 4 || found.iter().any(|(c, _)| dark(*c)) {
        return None;
    }
    let spots: Vec<(usize, usize)> = found.iter().map(|(_, at)| *at).collect();
    let row = |a: &(usize, usize), b: &(usize, usize)| a.1.abs_diff(b.1) <= 4 && a.0 != b.0;
    let step = (spots.iter())
        .flat_map(|a| {
            spots
                .iter()
                .filter(|b| row(a, b))
                .map(|b| a.0.abs_diff(b.0))
        })
        .filter(|step| *step >= 8)
        .min()?;
    let mut best = None;
    let mut lightest = u32::MAX;
    for (x, y) in &spots {
        let ends = |s: &&(usize, usize)| s.1.abs_diff(*y) <= 4 && s.0 > x + step;
        if spots.iter().any(|s| ends(&s)) {
            let x = x + step;
            let r = step / 5;
            if y + r >= frame.height as usize || *y < r {
                continue;
            }
            if spots
                .iter()
                .any(|s| s.1.abs_diff(*y) <= 4 && s.0.abs_diff(x) * 2 < step)
            {
                continue;
            }
            let color = pixel(frame, x, *y);
            let plain = (y - r..=y + r)
                .flat_map(|y| (x - r..=x + r).map(move |x| (x, y)))
                .all(|(x, y)| dark(color) && apart(pixel(frame, x, y), color) <= 12);
            let light = color.iter().map(|v| u32::from(*v)).sum();
            if plain && light < lightest {
                lightest = light;
                best = Some((color, (x, *y)));
            }
        }
    }
    best
}

/// How far apart pixels of one colour are at most, in clean and in noisy video.
const SAME: u32 = 10;
const SPECKLED: u32 = 26;

fn swatches_within(frame: &Frame, guess: Area, same: u32) -> Vec<(Rgb, (usize, usize))> {
    let mut best = swatches_near(frame, guess, same);
    if best.len() < 4 {
        best.clear();
    }
    // The box can also be somewhere else entirely. Then only a real palette
    // counts: many solid squares of one size side by side, most of them colourful.
    let mut rest = squares(
        frame,
        guess.wider(frame.width.max(frame.height) as usize, frame),
        same,
    );
    while let Some(first) = rest.pop() {
        let size = first.size;
        let (mut group, mut next) = (vec![first], 0);
        while next < group.len() {
            let (x, y) = (group[next].x, group[next].y);
            let near = |s: &Square| {
                s.x.abs_diff(x).max(s.y.abs_diff(y)) * 2 <= size * 5
                    && s.size.abs_diff(size) * 4 <= size.max(8)
            };
            let (close, far): (Vec<_>, Vec<_>) = rest.into_iter().partition(near);
            group.extend(close);
            rest = far;
            next += 1;
        }
        let group = distinct(group, 40);
        let colourful = |c: &Rgb| c.iter().max().unwrap() - c.iter().min().unwrap() >= 90;
        let bright = group.iter().filter(|(c, _)| colourful(c)).count();
        // Black and dark swatches can melt into a dark toolbar.
        if (group.len() >= 8 || bright >= 5)
            && group.len() > best.len()
            && bright * 2 >= group.len()
        {
            best = group;
        }
    }
    best
}

fn distinct(squares: Vec<Square>, difference: u32) -> Vec<(Rgb, (usize, usize))> {
    let mut out: Vec<(Rgb, (usize, usize))> = Vec::new();
    for s in squares {
        if out.iter().all(|(c, _)| apart(*c, s.color) > difference) {
            out.push((s.color, (s.x, s.y)));
        }
    }
    out
}

fn swatches_near(frame: &Frame, guess: Area, same: u32) -> Vec<(Rgb, (usize, usize))> {
    let reach = (frame.width.min(frame.height) / 3) as usize;
    let mut rest = squares(frame, guess.wider(reach, frame), same);
    let inside = |s: &Square| {
        // The box is an estimate: a square it touches counts.
        let half = s.size / 2;
        s.x + half >= guess.left
            && s.x <= guess.right + half
            && s.y + half >= guess.top
            && s.y <= guess.bottom + half
    };
    let mut sizes: Vec<usize> = rest.iter().filter(|s| inside(s)).map(|s| s.size).collect();
    sizes.sort_unstable();
    let Some(&size) = sizes.get(sizes.len() / 2) else {
        return Vec::new();
    };
    rest.retain(|s| s.size.abs_diff(size) * 4 <= size.max(8));
    let (mut found, mut rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(inside);
    let mut next = 0;
    while next < found.len() {
        let (x, y) = (found[next].x, found[next].y);
        let near = |s: &Square| s.x.abs_diff(x).max(s.y.abs_diff(y)) * 2 <= size * 5;
        let (close, far): (Vec<_>, Vec<_>) = rest.into_iter().partition(near);
        found.extend(close);
        rest = far;
        next += 1;
    }
    // A button inside the box can look like a swatch: keep the largest group.
    let mut best: Vec<Square> = Vec::new();
    while let Some(first) = found.pop() {
        let (mut group, mut next) = (vec![first], 0);
        while next < group.len() {
            let (x, y) = (group[next].x, group[next].y);
            let near = |s: &Square| s.x.abs_diff(x).max(s.y.abs_diff(y)) <= size * 3;
            let (close, far): (Vec<_>, Vec<_>) = found.into_iter().partition(near);
            group.extend(close);
            found = far;
            next += 1;
        }
        if group.len() > best.len() {
            best = group;
        }
    }
    distinct(best, 12)
}

struct Square {
    color: Rgb,
    x: usize,
    y: usize,
    size: usize,
}

/// Squares of one colour, with their middles.
fn squares(frame: &Frame, area: Area, same: u32) -> Vec<Square> {
    regions(frame, area, same)
        .into_iter()
        .filter_map(|r| {
            let (wide, tall) = (r.area.width(), r.area.height());
            let square = wide.min(tall) >= 5
                && wide.max(tall) <= 60
                && wide.max(tall) <= wide.min(tall) * 2
                && r.count * 10 >= wide * tall * 7
                // The steps of a colour wheel or a gradient have no edges.
                // Speckles have edges of their own, so there only the sides count.
                && if same == SAME {
                    r.sharp * 10 >= r.edge * 7
                } else {
                    stands_out(frame, &r, same + 14)
                };
            square.then(|| Square {
                color: r.color,
                x: (r.area.left + r.area.right - 1) / 2,
                y: (r.area.top + r.area.bottom - 1) / 2,
                size: wide.max(tall),
            })
        })
        .collect()
}

/// Whether a region differs clearly from what is just outside all four sides.
fn stands_out(frame: &Frame, r: &Region, difference: u32) -> bool {
    const OUT: usize = 3;
    let a = &r.area;
    let (w, h) = (frame.width as usize, frame.height as usize);
    if a.left < OUT || a.top < OUT || a.right + OUT > w || a.bottom + OUT > h {
        return false;
    }
    (1..4).all(|i| {
        let x = a.left + a.width() * i / 4;
        let y = a.top + a.height() * i / 4;
        [
            (a.left - OUT, y),
            (a.right + OUT - 1, y),
            (x, a.top - OUT),
            (x, a.bottom + OUT - 1),
        ]
        .iter()
        .all(|(x, y)| apart(pixel(frame, *x, *y), r.color) > difference)
    })
}

/// Connected pixels of one colour and the box around them.
struct Region {
    color: Rgb,
    area: Area,
    count: usize,
    /// Pixels along the edge, and how many have a clearly different neighbour.
    edge: usize,
    sharp: usize,
}

fn regions(frame: &Frame, area: Area, same: u32) -> Vec<Region> {
    let (w, h) = (area.width(), area.height());
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let flat = |i: usize| {
        let (x, y) = (area.left + i % w, area.top + i / w);
        let color = pixel(frame, x, y);
        i % w + 2 < w
            && i / w + 2 < h
            && (1..=2).all(|d| {
                [(d, 0), (0, d), (d, d)]
                    .iter()
                    .all(|(dx, dy)| apart(pixel(frame, x + dx, y + dy), color) <= same)
            })
    };
    // From flat spots first: the blurred edge of a region has another colour.
    let starts = (0..w * h).filter(|i| flat(*i)).chain(0..w * h);
    for start in starts {
        if seen[start] {
            continue;
        }
        let at = |i: usize| pixel(frame, area.left + i % w, area.top + i / w);
        // One speckled pixel is a poor sample: average where it is flat.
        let color = if flat(start) {
            let mut sum = [0u32; 3];
            for (x, y) in (0..3).flat_map(|y| (0..3).map(move |x| (x, y))) {
                let c = at(start + y * w + x);
                (0..3).for_each(|k| sum[k] += u32::from(c[k]));
            }
            sum.map(|v| ((v + 4) / 9) as u8)
        } else {
            at(start)
        };
        let (mut queue, mut count) = (vec![start], 0);
        let (mut edge, mut sharp) = (0, 0);
        let (mut l, mut t, mut r, mut b) = (w, h, 0, 0);
        seen[start] = true;
        while let Some(i) = queue.pop() {
            let (x, y) = (i % w, i / w);
            count += 1;
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
            // Each neighbour, and the pixel behind it: video blurs an edge over two.
            let next = [
                (x > 0).then(|| (i - 1, if x > 1 { i - 2 } else { i - 1 })),
                (x + 1 < w).then(|| (i + 1, if x + 2 < w { i + 2 } else { i + 1 })),
                (y > 0).then(|| (i - w, if y > 1 { i - 2 * w } else { i - w })),
                (y + 1 < h).then(|| (i + w, if y + 2 < h { i + 2 * w } else { i + w })),
            ];
            for (n, behind) in next.into_iter().flatten() {
                if apart(at(n), color) > same {
                    edge += 1;
                    sharp += usize::from(apart(at(behind), color) > same + 14);
                } else if !seen[n] {
                    seen[n] = true;
                    queue.push(n);
                }
            }
        }
        out.push(Region {
            color,
            area: Area {
                left: area.left + l,
                top: area.top + t,
                right: area.left + r + 1,
                bottom: area.top + b + 1,
            },
            count,
            edge,
            sharp,
        });
    }
    out
}

struct Mouse {
    frame: (u32, u32),
    area: Area,
    colors: Vec<(Rgb, (usize, usize))>,
    /// Brush width in picture units, measured from the first stroke.
    brush: f64,
}

pub struct Easel {
    screen: (u32, u32),
    /// Top left corner and side of the picture, in screen pixels.
    left: f64,
    top: f64,
    side: f64,
    mouse: Option<Mouse>,
    /// Outlines need a thin line. False once a thinner one was asked for.
    pub picky: bool,
}

/// Thickest brush for an outline drawing, in picture units.
const THICKEST: f64 = 10.;
/// Most paint programs make the brush one step smaller with this key.
const THINNER: &str = "[[[[[[[[";

pub const TOO_THICK: &str = "the brush is too thick for a drawing in lines.";

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Drawn,
    /// Nothing was drawn; the planner is told why and may try again.
    NotReady(String),
}

impl Easel {
    pub fn over_screen(bbox_2d: [f64; 4], screen: (u32, u32)) -> Self {
        let [x1, y1, x2, y2] = bbox_2d.map(|v| v.clamp(0., 1000.) / 1000.);
        let (w, h) = (f64::from(screen.0), f64::from(screen.1));
        // Room around the paper, and never too small to draw in.
        let most = w.min(h) * 0.94;
        let side = ((x2 - x1).abs() * w)
            .min((y2 - y1).abs() * h)
            .clamp(most * 0.75, most);
        let place =
            |a: f64, b: f64, size: f64| ((a + b) / 2. * size - side / 2.).clamp(0., size - side);
        Self {
            screen,
            left: place(x1, x2, w),
            top: place(y1, y2, h),
            side,
            mouse: None,
            picky: false,
        }
    }

    pub fn on_canvas(
        frame: &Frame,
        canvas_2d: [f64; 4],
        palette_2d: [f64; 4],
        screen: (u32, u32),
    ) -> Result<Self, String> {
        let size = (frame.width, frame.height);
        let area = canvas(frame, Area::new(canvas_2d, size))?;
        let palette = Area::new(palette_2d, size);
        let mut colors = if palette.width() > 8 && palette.height() > 8 {
            swatches(frame, palette)
        } else {
            Vec::new()
        };
        if colors.len() < 4 {
            colors.clear();
        }
        let scale = f64::from(screen.0) / f64::from(size.0);
        // A brush is round: keep it off the edges.
        let side = area.width().min(area.height()) as f64 * 0.96;
        let place = |from: usize, room: usize| from as f64 + (room as f64 - side) / 2.;
        Ok(Self {
            screen,
            left: place(area.left, area.width()) * scale,
            top: place(area.top, area.height()) * scale,
            side: side * scale,
            mouse: Some(Mouse {
                frame: size,
                area,
                colors,
                brush: 0.,
            }),
            picky: true,
        })
    }

    fn at(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            (self.left + x / SIDE * self.side).clamp(0., f64::from(self.screen.0) - 1.),
            (self.top + y / SIDE * self.side).clamp(0., f64::from(self.screen.1) - 1.),
        )
    }

    pub async fn draw(
        mut self,
        drawer: &mut dyn Drawer,
        subject: &str,
        io: &mut dyn BrainIo,
    ) -> Result<Outcome> {
        let mut shapes = drawer.draw(subject).await?;
        let mut hand = Hand::default();
        if self.mouse.is_none() {
            for stroke in paper() {
                self.pen(&stroke, io, &mut hand).await?;
            }
            let paper = hand.strokes;
            while let Some(shape) = shapes.recv().await {
                let shape = shape?;
                if hand.strokes == paper && shape.is_white() {
                    continue;
                }
                for stroke in shape.strokes(None) {
                    self.pen(&stroke, io, &mut hand).await?;
                }
            }
            hand.finish(io).await?;
            return Ok(Outcome::Drawn);
        }
        hand.window = window(io);
        let colored = self.mouse.as_ref().is_some_and(|m| !m.colors.is_empty());
        if !colored {
            // Outlines need the whole picture: later shapes hide earlier ones.
            let mut all = Vec::new();
            while let Some(shape) = shapes.recv().await {
                all.push(shape?);
            }
            let mut lines: VecDeque<Stroke> = sketch(&all, 1.).into();
            // The first one tests the brush. A straight line could be mistaken
            // for the guide of another tool.
            if let Some(shaped) = lines.iter().position(|l| l.is_shaped()) {
                let line = lines.remove(shaped).expect("found above");
                lines.push_front(line);
            }
            for stroke in lines {
                if let Some(problem) = self.brush(&stroke, io, &mut hand).await? {
                    return Ok(Outcome::NotReady(problem));
                }
            }
            hand.finish(io).await?;
            return Ok(Outcome::Drawn);
        }
        while let Some(shape) = shapes.recv().await {
            let shape = shape?;
            // Covering a whole canvas with a small brush takes minutes.
            if shape.is_background() {
                continue;
            }
            // The first line shows how wide the brush is; fills depend on it.
            let mut waiting: VecDeque<Stroke> = self.strokes(&shape).into();
            // The background was left out, so white shapes need an edge to be seen.
            let edge = if shape.bare_fill().is_some_and(|c| self.unseen(c)) {
                sketch(std::slice::from_ref(&shape), 1.)
            } else {
                Vec::new()
            };
            while let Some(stroke) = waiting.pop_front() {
                let first = hand.strokes == 0;
                if let Some(problem) = self.brush(&stroke, io, &mut hand).await? {
                    return Ok(Outcome::NotReady(problem));
                }
                if first {
                    waiting = self.strokes(&shape).into();
                }
            }
            for mut stroke in edge {
                stroke.color = [128; 3];
                if let Some(problem) = self.brush(&stroke, io, &mut hand).await? {
                    return Ok(Outcome::NotReady(problem));
                }
            }
        }
        hand.finish(io).await?;
        Ok(Outcome::Drawn)
    }

    /// Whether a colour comes out as white, which nobody sees on the empty page.
    fn unseen(&self, color: Rgb) -> bool {
        let paint = self.mouse.as_ref().and_then(|m| swatch(&m.colors, color));
        paint.is_some_and(|(c, _)| c.iter().all(|v| *v >= 235))
    }

    fn strokes(&self, shape: &Shape) -> Vec<Stroke> {
        let brush = self.mouse.as_ref().map_or(0., |m| m.brush);
        // A thin pencil shades with lines side by side; filling would take minutes.
        let mut strokes = shape.strokes(Some(if brush < 5. { 14. } else { brush }));
        if brush == 0. {
            // An outline to measure; the shape is painted right over it.
            strokes.reverse();
            strokes.retain(|s| !self.unseen(s.color));
            strokes.truncate(1);
        }
        strokes
    }

    /// Draws over the screen, a little at a time so that the line is seen to grow.
    async fn pen(&self, stroke: &Stroke, io: &mut dyn BrainIo, hand: &mut Hand) -> Result<()> {
        let [r, g, b] = stroke.color;
        let size = (stroke.width / SIDE * self.side).round().max(1.) as u32;
        for part in split(
            &stroke.points,
            PEN_STEP * (stroke.width / 20.).clamp(1., 6.),
        ) {
            let length: f64 = part
                .windows(2)
                .map(|p| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1))
                .sum();
            let ink = Command::Ink {
                tool: "pen".into(),
                points: part.iter().map(|p| written(self.at(*p))).collect(),
                color: Some(format!("#{r:02x}{g:02x}{b:02x}ff")),
                size,
                text: None,
            };
            hand.send(vec![ink], io).await?;
            let speed = PEN_SPEED * (stroke.width / 20.).clamp(1., 6.);
            hand.pace(length / speed).await;
        }
        hand.strokes += 1;
        Ok(())
    }

    /// Draws with the mouse. Says what is wrong when the first stroke leaves no mark.
    async fn brush(
        &mut self,
        stroke: &Stroke,
        io: &mut dyn BrainIo,
        hand: &mut Hand,
    ) -> Result<Option<String>> {
        let mouse = self.mouse.as_ref().expect("mouse easel");
        let scale = f64::from(self.screen.0) / f64::from(mouse.frame.0);
        let paint = swatch(&mouse.colors, stroke.color);
        if let Some((color, (x, y))) = paint
            && hand.color != Some(color)
        {
            ensure!(window(io) == hand.window, "another window took the focus");
            let at = |v: usize| ((v as f64 + 0.5) * scale).round() as i64;
            let fields = serde_json::json!({"x": at(x), "y": at(y), "button": "left"});
            let fields = fields.as_object().expect("an object").clone();
            hand.send(vec![Command::Click { fields }], io).await?;
            hand.color = Some(color);
        }
        let mut before = (hand.strokes == 0).then(|| io.latest_frame()).flatten();
        let mut thicker = f64::MAX;
        let points: Vec<_> = stroke.points.iter().map(|p| self.at(*p)).collect();
        hand.strokes += 1;
        loop {
            for part in split(&points, MOUSE_REACH) {
                ensure!(window(io) == hand.window, "another window took the focus");
                let stroke = Command::Stroke {
                    points: part.iter().map(|p| written(*p)).collect(),
                    button: "left".into(),
                };
                hand.send(vec![stroke], io).await?;
            }
            let Some(clean) = before.take() else { break };
            {
                hand.finish(io).await?;
                let scale = 1. / scale;
                let length = stroke.length() / SIDE * self.side * scale;
                // A dot is not a line: a shape tool leaves one after a closed stroke.
                let path: Vec<_> = points.iter().map(|p| (p.0 * scale, p.1 * scale)).collect();
                let width = self.mark(&clean, &path, length, io).await;
                let Some(width) = width.filter(|w| w / scale >= 0.5) else {
                    return Ok(Some(
                        "the first stroke left no mark. Click the program's brush or pencil tool."
                            .into(),
                    ));
                };
                let mouse = self.mouse.as_mut().expect("mouse easel");
                mouse.brush = (width / scale / self.side * SIDE).clamp(1., 120.);
                eprintln!(
                    "stage=drawing brush={:.1} colors={}",
                    mouse.brush,
                    mouse.colors.len()
                );
                if self.picky && mouse.colors.is_empty() && mouse.brush > THICKEST {
                    let undo = serde_json::json!({"keys": ["ctrl", "z"]});
                    let fields = undo.as_object().expect("an object").clone();
                    ensure!(window(io) == hand.window, "another window took the focus");
                    hand.send(vec![Command::Hotkey { fields }], io).await?;
                    hand.finish(io).await?;
                    if mouse.brush < thicker * 0.95 {
                        thicker = mouse.brush;
                        let text = THINNER.into();
                        hand.send(vec![Command::Text { text }], io).await?;
                        hand.finish(io).await?;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        before = Some(
                            io.next_frame(io.latest_frame().map(|f| f.timestamp))
                                .await?,
                        );
                        continue;
                    }
                    return Ok(Some(format!(
                        "{TOO_THICK} It is about {:.0} times too thick. Click a thin pen or a small brush.",
                        (mouse.brush / 6.).max(2.)
                    )));
                }
            }
        }
        Ok(None)
    }

    /// Width in frame pixels of what the first stroke left on the canvas.
    async fn mark(
        &self,
        before: &Frame,
        path: &[(f64, f64)],
        length: f64,
        io: &mut dyn BrainIo,
    ) -> Option<f64> {
        let mouse = self.mouse.as_ref()?;
        let mut last = 0;
        let mut newest = before.timestamp;
        // The mark is complete once two frames agree on it.
        for _ in 0..12 {
            let next = tokio::time::timeout(Duration::from_secs(2), io.next_frame(Some(newest)));
            let frame = next.await.ok()?.ok()?;
            if (frame.width, frame.height) != mouse.frame {
                return None;
            }
            newest = frame.timestamp;
            // Video blurs edges: a pixel counts by how much of the paint it shows.
            let changes: Vec<u32> = (mouse.area.top..mouse.area.bottom)
                .flat_map(|y| (mouse.area.left..mouse.area.right).map(move |x| (x, y)))
                .map(|(x, y)| apart(pixel(&frame, x, y), pixel(before, x, y)))
                .filter(|change| *change > 12)
                .collect();
            // Other tools leave guide lines or a selection: paint follows the mouse.
            let changed = |x: usize, y: usize| apart(pixel(&frame, x, y), pixel(before, x, y)) > 12;
            let follows = follows(path, &mouse.area, changed);
            let full = f64::from(changes.iter().copied().max().unwrap_or(1));
            let ink: f64 = changes.iter().map(|c| f64::from(*c) / full).sum();
            if follows && ink > 20. && ink as usize <= last + last / 50 + 2 {
                return Some(ink / length.max(1.));
            }
            last = ink as usize;
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        None
    }
}

/// Whether most of a path has something changed close to it.
fn follows(path: &[(f64, f64)], area: &Area, changed: impl Fn(usize, usize) -> bool) -> bool {
    const NEAR: usize = 5;
    let (mut hit, mut all) = (0, 0);
    for p in path.windows(2) {
        let steps = ((p[1].0 - p[0].0).hypot(p[1].1 - p[0].1) / 6.)
            .ceil()
            .max(1.) as usize;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let x = (p[0].0 + (p[1].0 - p[0].0) * t).max(0.) as usize;
            let y = (p[0].1 + (p[1].1 - p[0].1) * t).max(0.) as usize;
            let xs = x.saturating_sub(NEAR).max(area.left)..(x + NEAR + 1).min(area.right);
            let mut ys = y.saturating_sub(NEAR).max(area.top)..(y + NEAR + 1).min(area.bottom);
            hit += usize::from(ys.any(|y| xs.clone().any(|x| changed(x, y))));
            all += 1;
        }
    }
    hit * 10 >= all * 7
}

fn written((x, y): (f64, f64)) -> String {
    format!("{},{}", x.round() as i64, y.round() as i64)
}

fn window(io: &dyn BrainIo) -> Option<String> {
    io.windows()?
        .into_iter()
        .find(|w| w.focused)
        .map(|w| w.app_id)
}

/// White paper, so that the picture can be seen on any screen.
fn paper() -> [Stroke; 2] {
    const EDGE: f64 = 60.;
    let rows = 6;
    let width = SIDE / f64::from(rows);
    let points = (0..rows).flat_map(|row| {
        let y = (f64::from(row) + 0.5) * width;
        let ends = [(width * 0.6, y), (SIDE - width * 0.6, y)];
        if row % 2 == 0 {
            ends
        } else {
            [ends[1], ends[0]]
        }
    });
    let (near, far) = (EDGE / 2., SIDE - EDGE / 2.);
    let edge = vec![
        (near, near),
        (far, near),
        (far, far),
        (near, far),
        (near, near),
    ];
    let white = |width, points| Stroke {
        color: [255; 3],
        width,
        points,
    };
    [white(width * 1.05, points.collect()), white(EDGE, edge)]
}

/// Pieces of at most `reach`, each starting where the one before ended.
fn split(points: &[(f64, f64)], reach: f64) -> Vec<Vec<(f64, f64)>> {
    let mut out = vec![vec![points[0]]];
    let mut left = reach;
    for pair in points.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        loop {
            let far = (to.0 - from.0).hypot(to.1 - from.1);
            if far <= left {
                out.last_mut().unwrap().push(to);
                left -= far;
                break;
            }
            let t = left / far;
            from = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            out.last_mut().unwrap().push(from);
            out.push(vec![from]);
            left = reach;
        }
    }
    out.retain(|part| part.len() > 1);
    out
}

/// Keeps commands in order and only a few of them ahead of the client.
#[derive(Default)]
struct Hand {
    strokes: usize,
    color: Option<Rgb>,
    window: Option<String>,
    sent: VecDeque<Vec<CommandId>>,
    /// When the pen reaches the end of what was sent.
    due: Option<tokio::time::Instant>,
}

impl Hand {
    async fn send(&mut self, commands: Vec<Command>, io: &mut dyn BrainIo) -> Result<()> {
        let ids = io.send_commands(commands).await?;
        self.sent.push_back(ids);
        while self.sent.len() > AHEAD {
            self.confirm(io).await?;
        }
        Ok(())
    }
    async fn confirm(&mut self, io: &mut dyn BrainIo) -> Result<()> {
        let Some(ids) = self.sent.pop_front() else {
            return Ok(());
        };
        let results = io.wait_results(&ids).await?;
        ensure!(
            results.iter().all(|r| r.status == "succeeded"),
            "a stroke failed"
        );
        Ok(())
    }
    async fn finish(&mut self, io: &mut dyn BrainIo) -> Result<()> {
        while !self.sent.is_empty() {
            self.confirm(io).await?;
        }
        Ok(())
    }
    async fn pace(&mut self, seconds: f64) {
        let now = tokio::time::Instant::now();
        let due = self.due.filter(|d| *d > now).unwrap_or(now) + Duration::from_secs_f64(seconds);
        self.due = Some(due);
        // Sleeping for every few milliseconds would only add up errors.
        if due - now > Duration::from_millis(30) {
            tokio::time::sleep_until(due).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::shapes;
    use protocol::{CommandResult, DesktopWindow, ServerEvent};
    use std::sync::Arc;

    const PALETTE: [Rgb; 6] = [
        [0, 0, 0],
        [255, 255, 255],
        [220, 20, 20],
        [20, 160, 40],
        [30, 60, 220],
        [250, 210, 30],
    ];

    /// A paint program: grey window, white canvas, a row of colours below it.
    struct Desk {
        frame: Frame,
        color: Rgb,
        brush: Option<i64>,
        app: String,
        /// The focus moves away after this many strokes.
        distracted_after: usize,
        strokes: usize,
        ink: Vec<Command>,
        thins: bool,
        undo: Vec<u8>,
        /// The tool in hand leaves a line across the page instead of paint.
        guides: bool,
    }
    impl Desk {
        fn new() -> Self {
            let (w, h) = (640usize, 400usize);
            let mut desk = Self {
                frame: Frame {
                    rgb: vec![120; w * h * 3],
                    width: w as u32,
                    height: h as u32,
                    timestamp: 1,
                },
                color: PALETTE[0],
                brush: Some(3),
                app: "paint".into(),
                distracted_after: usize::MAX,
                strokes: 0,
                ink: vec![],
                thins: false,
                undo: vec![],
                guides: false,
            };
            desk.block(100..540, 20..340, [255; 3]);
            for (i, c) in PALETTE.into_iter().enumerate() {
                desk.block(100 + i * 20..116 + i * 20, 360..376, c);
            }
            desk
        }
        fn block(&mut self, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>, c: Rgb) {
            for y in ys {
                for x in xs.clone() {
                    let i = (y * 640 + x) * 3;
                    self.frame.rgb[i..i + 3].copy_from_slice(&c);
                }
            }
        }
        fn easel(&self, canvas_2d: [f64; 4]) -> Result<Easel, String> {
            // The desktop is twice as large as its video.
            Easel::on_canvas(
                &self.frame,
                canvas_2d,
                [150., 890., 360., 950.],
                (1280, 800),
            )
        }
    }
    const CANVAS: [f64; 4] = [150., 40., 850., 860.];

    #[async_trait::async_trait]
    impl BrainIo for Desk {
        fn latest_frame(&self) -> Option<Arc<Frame>> {
            Some(Arc::new(self.frame.clone()))
        }
        async fn next_frame(&mut self, _: Option<u64>) -> Result<Arc<Frame>> {
            self.frame.timestamp += 1;
            Ok(Arc::new(self.frame.clone()))
        }
        async fn send_commands(&mut self, commands: Vec<Command>) -> Result<Vec<CommandId>> {
            let n = commands.len();
            for command in commands {
                match command {
                    Command::Click { fields } => {
                        let at = |k: &str| fields[k].as_i64().unwrap() as usize / 2;
                        self.color = pixel(&self.frame, at("x"), at("y"));
                    }
                    Command::Stroke { points, .. } => {
                        self.strokes += 1;
                        self.undo = self.frame.rgb.to_vec();
                        let points: Vec<(f64, f64)> = points
                            .iter()
                            .map(|p| p.split_once(',').unwrap())
                            .map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap()))
                            .collect();
                        if self.guides {
                            self.block(100..540, 200..202, [40, 90, 200]);
                            continue;
                        }
                        let Some(brush) = self.brush else { continue };
                        for p in points.windows(2) {
                            for i in 0..=200 {
                                let t = f64::from(i) / 200.;
                                let x = (p[0].0 + (p[1].0 - p[0].0) * t) as i64 / 2;
                                let y = (p[0].1 + (p[1].1 - p[0].1) * t) as i64 / 2;
                                for (dx, dy) in (-brush..=brush)
                                    .flat_map(|a| (-brush..=brush).map(move |b| (a, b)))
                                {
                                    let (px, py) = (x + dx, y + dy);
                                    assert!(
                                        (90..550).contains(&px) && (10..350).contains(&py),
                                        "a stroke left the canvas"
                                    );
                                    if dx * dx + dy * dy <= brush * brush
                                        && (100..540).contains(&px)
                                        && (20..340).contains(&py)
                                    {
                                        self.block(
                                            px as usize..px as usize + 1,
                                            py as usize..py as usize + 1,
                                            self.color,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Command::Text { text } if self.thins => {
                        let steps = text.matches('[').count() as i64;
                        self.brush = self.brush.map(|b| (b - steps / 4).max(1));
                    }
                    other => {
                        if matches!(other, Command::Hotkey { .. }) {
                            self.frame.rgb.copy_from_slice(&self.undo);
                        }
                        self.ink.push(other);
                    }
                }
            }
            Ok((0..n).map(|i| i.to_string()).collect())
        }
        async fn wait_results(&mut self, ids: &[CommandId]) -> Result<Vec<CommandResult>> {
            Ok(ids
                .iter()
                .map(|id| CommandResult {
                    command_id: id.clone(),
                    status: "succeeded".into(),
                    timestamp: 0,
                    code: None,
                })
                .collect())
        }
        fn windows(&self) -> Option<Vec<DesktopWindow>> {
            let app = if self.strokes >= self.distracted_after {
                "chat"
            } else {
                &self.app
            };
            Some(vec![DesktopWindow {
                app_id: app.into(),
                title: "untitled".into(),
                focused: true,
            }])
        }
        async fn confirm(&mut self, _: &str) -> Result<bool> {
            Ok(false)
        }
        async fn send_event(&mut self, _: ServerEvent) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    struct Written(&'static str);
    #[async_trait::async_trait]
    impl Drawer for Written {
        async fn draw(&mut self, _: &str) -> Result<tokio::sync::mpsc::Receiver<Result<Shape>>> {
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            for shape in shapes(self.0)? {
                tx.try_send(Ok(shape)).unwrap();
            }
            Ok(rx)
        }
    }
    static BALL: Written = Written(
        r##"<svg viewBox="0 0 1000 1000"><rect width="1000" height="1000" fill="#fff"/><rect x="100" y="700" width="800" height="200" fill="#1fa030"/><circle cx="500" cy="450" r="250" fill="#e01010"/></svg>"##,
    );

    #[tokio::test(start_paused = true)]
    async fn paints_the_right_colours_in_the_right_places() {
        let mut desk = Desk::new();
        let easel = desk.easel(CANVAS).unwrap();
        assert_eq!(
            easel
                .draw(&mut { BALL }, "a ball", &mut desk)
                .await
                .unwrap(),
            Outcome::Drawn
        );
        // Middle of the ball, of the grass, and of the sky.
        assert_eq!(pixel(&desk.frame, 320, 164), PALETTE[2]);
        assert_eq!(pixel(&desk.frame, 220, 300), PALETTE[3]);
        assert_eq!(pixel(&desk.frame, 180, 40), PALETTE[1]);
        let red = desk
            .frame
            .rgb
            .chunks(3)
            .filter(|p| **p == PALETTE[2])
            .count() as f64;
        let ball = std::f64::consts::PI * (0.25 * 0.96 * 320.0f64).powi(2);
        assert!((red / ball - 1.).abs() < 0.06, "{red} of {ball}");
    }

    #[test]
    fn finds_the_page_when_the_box_is_wrong() {
        let desk = Desk::new();
        let right = desk.easel(CANVAS).unwrap();
        for wrong in [
            [0., 0., 1000., 1000.],
            [150., 0., 500., 400.],
            [50., 300., 400., 700.],
        ] {
            let easel = desk.easel(wrong).unwrap();
            assert_eq!(
                (easel.left, easel.top),
                (right.left, right.top),
                "{wrong:?}"
            );
        }
        let mut small = Desk::new();
        small.block(100..540, 20..340, [120; 3]);
        small.block(250..320, 150..220, [255; 3]);
        assert!(matches!(small.easel(CANVAS), Err(e) if e.contains("too small")));
    }

    #[test]
    fn finds_colours_next_to_the_palette_box() {
        let desk = Desk::new();
        let part = Area::new([150., 890., 200., 950.], (640, 400));
        assert_eq!(swatches(&desk.frame, part).len(), PALETTE.len());
        let mut wheel = Desk::new();
        for x in 0..200 {
            let red = 40 + x as u8;
            wheel.block(100 + x..101 + x, 355..380, [red, 30, 30]);
        }
        let all = Area::new([150., 880., 480., 960.], (640, 400));
        assert!(swatches(&wheel.frame, all).len() < 4);
        let nowhere = Area::new([150., 100., 200., 150.], (640, 400));
        assert!(swatches(&desk.frame, nowhere).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn says_so_when_the_brush_is_not_selected() {
        let mut desk = Desk::new();
        desk.brush = None;
        let easel = desk.easel(CANVAS).unwrap();
        let outcome = easel
            .draw(&mut { BALL }, "a ball", &mut desk)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::NotReady(m) if m.contains("brush")));
        assert_eq!(desk.strokes, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_guide_line_is_not_paint() {
        let mut desk = Desk::new();
        desk.guides = true;
        let easel = desk.easel(CANVAS).unwrap();
        let outcome = easel
            .draw(&mut { BALL }, "a ball", &mut desk)
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::NotReady(m) if m.contains("brush")));
        assert_eq!(desk.strokes, 1);
    }

    #[test]
    fn finds_a_short_row_of_colours_on_a_dark_toolbar() {
        let mut desk = Desk::new();
        desk.block(0..640, 340..400, [12, 14, 18]);
        let row = [
            [255, 255, 255],
            [8, 10, 14],
            [153, 193, 241],
            [26, 95, 180],
            [38, 162, 105],
            [245, 194, 17],
            [230, 97, 0],
            [165, 29, 45],
        ];
        for (i, c) in row.into_iter().enumerate() {
            desk.block(100 + i * 21..118 + i * 21, 350..368, c);
        }
        // The box begins just below the middle of the row.
        let low = Area::new([200., 902., 380., 960.], (640, 400));
        let found = swatches(&desk.frame, low);
        assert_eq!(found.len(), 8);
        assert_eq!(found[7].0, [8, 10, 14], "the melted black one");
        assert!(found[7].1.0.abs_diff(130) <= 2);
        let nowhere = Area::new([200., 100., 380., 150.], (640, 400));
        assert_eq!(swatches(&desk.frame, nowhere).len(), 8);
    }

    #[tokio::test(start_paused = true)]
    async fn asks_once_for_a_thinner_brush_when_there_are_no_colours() {
        for picky in [true, false] {
            let mut desk = Desk::new();
            desk.brush = Some(8);
            let mut easel = Easel::on_canvas(&desk.frame, CANVAS, [0.; 4], (1280, 800)).unwrap();
            easel.picky = picky;
            let outcome = easel
                .draw(&mut { BALL }, "a ball", &mut desk)
                .await
                .unwrap();
            let undone = desk.ink.iter().any(|c| matches!(c, Command::Hotkey { .. }));
            assert_eq!(undone, picky);
            match outcome {
                Outcome::NotReady(m) => assert!(picky && m.starts_with(TOO_THICK)),
                Outcome::Drawn => assert!(!picky && desk.strokes > 1),
            }
        }
    }

    #[test]
    fn finds_a_palette_far_from_the_box() {
        let mut desk = Desk::new();
        for i in 0..12 {
            let (on, off) = (255 - 12 * i as u8, 20 * i as u8);
            let color = [[on, off, 0], [0, on, off], [off, 0, on]][i % 3];
            desk.block(100 + i * 20..116 + i * 20, 360..376, color);
        }
        let wrong = Area::new([150., 100., 200., 150.], (640, 400));
        assert_eq!(swatches(&desk.frame, wrong).len(), 12);
    }

    #[tokio::test(start_paused = true)]
    async fn starts_with_something_visible() {
        static SNOW: Written = Written(
            r##"<svg viewBox="0 0 1000 1000"><rect x="50" y="500" width="900" height="400" fill="#f8f8f8" stroke="#fff"/><circle cx="500" cy="450" r="250" fill="#e01010" stroke="#fff" stroke-width="20"/></svg>"##,
        );
        let mut desk = Desk::new();
        let easel = desk.easel(CANVAS).unwrap();
        let outcome = easel.draw(&mut { SNOW }, "a ball", &mut desk).await;
        assert_eq!(outcome.unwrap(), Outcome::Drawn);
        assert_eq!(pixel(&desk.frame, 320, 164), PALETTE[2]);
    }

    #[tokio::test(start_paused = true)]
    async fn white_shapes_have_an_edge() {
        static SAIL: Written = Written(
            r##"<svg viewBox="0 0 1000 1000"><rect width="1000" height="1000" fill="#87ceeb"/><rect x="300" y="300" width="400" height="400" fill="#fff"/></svg>"##,
        );
        let mut desk = Desk::new();
        let easel = desk.easel(CANVAS).unwrap();
        let outcome = easel.draw(&mut { SAIL }, "a sail", &mut desk).await;
        assert_eq!(outcome.unwrap(), Outcome::Drawn);
        let page = (20..340).flat_map(|y| (100..540).map(move |x| (x, y)));
        let marked = page.filter(|(x, y)| pixel(&desk.frame, *x, *y) != [255; 3]);
        assert!((1000..6000).contains(&marked.count()));
        assert_eq!(pixel(&desk.frame, 320, 180), [255; 3]);
    }

    #[test]
    fn pale_tints_stay_visible() {
        let colors: Vec<_> = [
            [255, 255, 255],
            [0, 0, 0],
            [128, 132, 255],
            [255, 255, 130],
            [0, 128, 128],
            [255, 0, 0],
        ]
        .map(|c| (c, (0, 0)))
        .into();
        let pick = |c| swatch(&colors, c).unwrap().0;
        assert_eq!(pick([200, 225, 255]), [128, 132, 255]);
        assert_eq!(pick([255, 250, 215]), [255, 255, 130]);
        assert_eq!(pick([135, 206, 235]), [128, 132, 255]);
        assert_eq!(pick([250, 250, 250]), [255, 255, 255]);
        assert_eq!(pick([40, 40, 40]), [0, 0, 0]);
        assert_eq!(pick([190, 20, 20]), [255, 0, 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn makes_a_thick_brush_thinner_by_itself() {
        let mut desk = Desk::new();
        (desk.brush, desk.thins) = (Some(8), true);
        let mut easel = Easel::on_canvas(&desk.frame, CANVAS, [0.; 4], (1280, 800)).unwrap();
        easel.picky = true;
        let outcome = easel.draw(&mut { BALL }, "a ball", &mut desk).await;
        assert_eq!(outcome.unwrap(), Outcome::Drawn);
        assert!(desk.brush < Some(4) && desk.strokes > 3);
    }

    #[tokio::test(start_paused = true)]
    async fn stops_when_another_window_takes_the_focus() {
        let mut desk = Desk::new();
        desk.distracted_after = 3;
        let easel = desk.easel(CANVAS).unwrap();
        assert!(
            easel
                .draw(&mut { BALL }, "a ball", &mut desk)
                .await
                .is_err()
        );
        assert_eq!(desk.strokes, 3);
    }

    #[test]
    fn a_page_of_two_almost_equal_whites_is_empty() {
        let mut desk = Desk::new();
        desk.block(100..540, 20..340, [251; 3]);
        for y in (20..340).step_by(2) {
            desk.block(100..540, y..y + 1, [253; 3]);
        }
        assert!(desk.easel(CANVAS).is_ok());
    }

    #[test]
    fn paints_beside_panels_that_float_on_the_page() {
        let mut desk = Desk::new();
        desk.block(100..540, 60..61, [205; 3]);
        desk.block(400..401, 20..340, [205; 3]);
        desk.block(104..124, 120..240, [12, 14, 18]);
        desk.block(130..180, 100..180, [20, 26, 34]);
        desk.block(260..420, 24..44, [12, 14, 18]);
        let area = canvas(&desk.frame, Area::new(CANVAS, (640, 400))).unwrap();
        assert!(area.left >= 180 && area.right <= 540, "{}", area.left);
        assert!(area.top >= 44 && area.height() >= 270, "{}", area.top);
    }

    #[test]
    fn refuses_a_canvas_with_something_on_it() {
        let mut desk = Desk::new();
        desk.block(200..400, 100..200, [10, 10, 200]);
        assert!(desk.easel(CANVAS).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_drawing_over_the_screen_grows_in_small_steps() {
        let mut desk = Desk::new();
        let easel = Easel::over_screen([300., 100., 700., 900.], (1280, 800));
        easel
            .draw(&mut { BALL }, "a ball", &mut desk)
            .await
            .unwrap();
        assert_eq!(desk.strokes, 0, "the mouse was used");
        assert!(desk.ink.len() > 60, "{}", desk.ink.len());
        for ink in &desk.ink {
            let Command::Ink { points, .. } = ink else {
                panic!("{ink:?}")
            };
            for p in points {
                let (x, y) = p.split_once(',').unwrap();
                assert!((357..=923).contains(&x.parse::<i64>().unwrap()));
                assert!((117..=683).contains(&y.parse::<i64>().unwrap()));
            }
        }
    }

    #[test]
    fn finds_colours_that_compression_speckled() {
        let mut desk = Desk::new();
        desk.block(0..640, 340..400, [12, 14, 18]);
        let row = [
            [153, 193, 241],
            [26, 95, 180],
            [38, 162, 105],
            [245, 194, 17],
            [230, 97, 0],
            [165, 29, 45],
        ];
        for (i, c) in row.into_iter().enumerate() {
            for (x, y) in (0..18).flat_map(|x| (0..18).map(move |y| (x, y))) {
                let noise = ((x / 3 * 7 + y / 3 * 5) % 4) as u8 * 6;
                let x = 100 + i * 21 + x;
                desk.block(
                    x..x + 1,
                    350 + y..351 + y,
                    c.map(|v: u8| v.saturating_add(noise)),
                );
            }
        }
        let guess = Area::new([150., 870., 360., 930.], (640, 400));
        assert_eq!(swatches(&desk.frame, guess).len(), row.len());
    }
}
