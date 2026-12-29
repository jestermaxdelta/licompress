//! One display list that the rasteriser, the SVG writer and the halo all read, so the three
//! cannot disagree about what Loaf looks like or where it is.

use std::fmt::Write as _;

use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Stroke};

pub(crate) type P = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rgb(pub u8, pub u8, pub u8);

/// An affine map in SVG order: x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Xf {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Xf {
    pub(crate) const ID: Xf = Xf { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub(crate) fn translate(x: f32, y: f32) -> Xf {
        Xf { e: x, f: y, ..Xf::ID }
    }

    pub(crate) fn scale(sx: f32, sy: f32) -> Xf {
        Xf { a: sx, d: sy, ..Xf::ID }
    }

    /// The linear map x' = a x + c y, y' = b x + d y.
    pub(crate) fn linear(a: f32, b: f32, c: f32, d: f32) -> Xf {
        Xf { a, b, c, d, e: 0.0, f: 0.0 }
    }

    pub(crate) fn rotate(rad: f32) -> Xf {
        let (s, c) = rad.sin_cos();
        Xf { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 }
    }

    /// `inner` applied about the point `p`.
    pub(crate) fn about(p: P, inner: Xf) -> Xf {
        Xf::translate(p.0, p.1).then(inner).then(Xf::translate(-p.0, -p.1))
    }

    /// `self` after `inner`: `inner` is applied first.
    pub(crate) fn then(self, inner: Xf) -> Xf {
        Xf {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    pub(crate) fn apply(self, p: P) -> P {
        (self.a * p.0 + self.c * p.1 + self.e, self.b * p.0 + self.d * p.1 + self.f)
    }

    /// The largest factor by which this map stretches a length.
    pub(crate) fn max_scale(self) -> f32 {
        let (a, b, c, d) = (self.a, self.b, self.c, self.d);
        let s = a * a + b * b + c * c + d * d;
        let det = a * d - b * c;
        ((s + (s * s - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt()
    }

    fn skia(self) -> tiny_skia::Transform {
        tiny_skia::Transform::from_row(self.a, self.b, self.c, self.d, self.e, self.f)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Cmd {
    Move(P),
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
    Close,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Style {
    /// Colour and opacity.
    Fill(Rgb, f32),
    /// Colour, opacity and width. Every stroke has round caps and joins.
    Stroke(Rgb, f32, f32),
}

#[derive(Clone, Copy, Debug)]
struct Op {
    start: usize,
    end: usize,
    xf: Xf,
    style: Style,
    /// Part of the outer silhouette the halo is measured from.
    sil: bool,
}

/// Margin of the halo beyond the silhouette, in canvas units. Half a unit more than
/// `HALO_UNITS` covers the anti-aliased rim and the flattening of curves.
pub(crate) const HALO_REACH: f32 = crate::HALO_UNITS + 0.5;

/// Segments per curve when flattening for the halo.
const FLAT_STEPS: usize = 8;

#[derive(Default)]
pub(crate) struct Scene {
    cmds: Vec<Cmd>,
    ops: Vec<Op>,
    path_start: usize,
    /// The pill as a stadium in scene units: centre, half width, half height (outline included).
    pub(crate) pill: Option<(P, f32, f32)>,
    /// A disc that belongs to the silhouette although only its rim is painted: centre and radius.
    pub(crate) disc: Option<(P, f32)>,
}

impl Scene {
    pub(crate) fn new() -> Scene {
        Scene { cmds: Vec::with_capacity(512), ops: Vec::with_capacity(96), ..Scene::default() }
    }

    /// Starts a new path; the paint calls that follow use everything added after it.
    pub(crate) fn path(&mut self) {
        self.path_start = self.cmds.len();
    }

    pub(crate) fn m(&mut self, x: f32, y: f32) {
        self.cmds.push(Cmd::Move((x, y)));
    }

    pub(crate) fn l(&mut self, x: f32, y: f32) {
        self.cmds.push(Cmd::Line((x, y)));
    }

    pub(crate) fn q(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.cmds.push(Cmd::Quad((x1, y1), (x, y)));
    }

    pub(crate) fn c(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.cmds.push(Cmd::Cubic((x1, y1), (x2, y2), (x, y)));
    }

    pub(crate) fn z(&mut self) {
        self.cmds.push(Cmd::Close);
    }

    pub(crate) fn poly(&mut self, pts: &[P]) {
        for (i, p) in pts.iter().enumerate() {
            if i == 0 {
                self.m(p.0, p.1);
            } else {
                self.l(p.0, p.1);
            }
        }
        self.z();
    }

    /// An elliptical arc from angle `a0` to `a1` (radians, clockwise on screen), continuing the
    /// current subpath, or starting one with `start`.
    pub(crate) fn arc(&mut self, c: P, r: P, a0: f32, a1: f32, start: bool) {
        let pieces = ((a1 - a0).abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0) as usize;
        let step = (a1 - a0) / pieces as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let pt = |a: f32| {
            let (s, cs) = a.sin_cos();
            ((c.0 + r.0 * cs, c.1 + r.1 * s), (-r.0 * s, r.1 * cs))
        };
        let (mut p0, mut d0) = pt(a0);
        if start {
            self.m(p0.0, p0.1);
        }
        for i in 1..=pieces {
            let (p1, d1) = pt(a0 + step * i as f32);
            self.c(p0.0 + k * d0.0, p0.1 + k * d0.1, p1.0 - k * d1.0, p1.1 - k * d1.1, p1.0, p1.1);
            (p0, d0) = (p1, d1);
        }
    }

    pub(crate) fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        self.arc((cx, cy), (rx, ry), 0.0, std::f32::consts::TAU, true);
        self.z();
    }

    pub(crate) fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
        let (rx, ry) = (rx.min(w / 2.0), ry.min(h / 2.0));
        let (r, b) = (x + w, y + h);
        use std::f32::consts::{FRAC_PI_2, PI};
        self.m(x + rx, y);
        self.l(r - rx, y);
        self.arc((r - rx, y + ry), (rx, ry), -FRAC_PI_2, 0.0, false);
        self.l(r, b - ry);
        self.arc((r - rx, b - ry), (rx, ry), 0.0, FRAC_PI_2, false);
        self.l(x + rx, b);
        self.arc((x + rx, b - ry), (rx, ry), FRAC_PI_2, PI, false);
        self.l(x, y + ry);
        self.arc((x + rx, y + ry), (rx, ry), PI, PI + FRAC_PI_2, false);
        self.z();
    }

    fn push(&mut self, xf: Xf, style: Style, sil: bool) {
        self.ops.push(Op { start: self.path_start, end: self.cmds.len(), xf, style, sil });
    }

    pub(crate) fn fill(&mut self, xf: Xf, rgb: Rgb) {
        self.push(xf, Style::Fill(rgb, 1.0), false);
    }

    pub(crate) fn fill_alpha(&mut self, xf: Xf, rgb: Rgb, alpha: f32) {
        self.push(xf, Style::Fill(rgb, alpha), false);
    }

    pub(crate) fn fill_if(&mut self, xf: Xf, rgb: Rgb, sil: bool) {
        self.push(xf, Style::Fill(rgb, 1.0), sil);
    }

    pub(crate) fn stroke(&mut self, xf: Xf, rgb: Rgb, width: f32) {
        self.push(xf, Style::Stroke(rgb, 1.0, width), false);
    }

    pub(crate) fn stroke_if(&mut self, xf: Xf, rgb: Rgb, width: f32, sil: bool) {
        self.push(xf, Style::Stroke(rgb, 1.0, width), sil);
    }

    /// A fill that is part of the outer silhouette.
    pub(crate) fn fill_sil(&mut self, xf: Xf, rgb: Rgb) {
        self.push(xf, Style::Fill(rgb, 1.0), true);
    }

    /// A stroke that is part of the outer silhouette.
    pub(crate) fn stroke_sil(&mut self, xf: Xf, rgb: Rgb, width: f32) {
        self.push(xf, Style::Stroke(rgb, 1.0, width), true);
    }

    fn skia_path(&self, op: &Op) -> Option<tiny_skia::Path> {
        let mut pb = PathBuilder::with_capacity(op.end - op.start, (op.end - op.start) * 3);
        for cmd in &self.cmds[op.start..op.end] {
            match *cmd {
                Cmd::Move(p) => pb.move_to(p.0, p.1),
                Cmd::Line(p) => pb.line_to(p.0, p.1),
                Cmd::Quad(a, p) => pb.quad_to(a.0, a.1, p.0, p.1),
                Cmd::Cubic(a, b, p) => pb.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1),
                Cmd::Close => pb.close(),
            }
        }
        pb.finish()
    }

    /// Paints every operation; `base` maps scene units to pixels. When `swap_rb` is set, R and B
    /// channels are swapped in the paint colour so the output is premultiplied BGRA directly.
    pub(crate) fn raster(&self, pixmap: &mut PixmapMut, base: Xf, swap_rb: bool) {
        let mut cached: Option<(usize, usize, tiny_skia::Path)> = None;
        for op in &self.ops {
            let reuse = matches!(&cached, Some((s, e, _)) if *s == op.start && *e == op.end);
            if !reuse {
                cached = self.skia_path(op).map(|p| (op.start, op.end, p));
            }
            let Some((_, _, path)) = &cached else {
                continue;
            };
            let ts = base.then(op.xf).skia();
            let (rgb, alpha) = match op.style {
                Style::Fill(rgb, a) | Style::Stroke(rgb, a, _) => (rgb, a),
            };
            let (r, g, b) = if swap_rb { (rgb.2, rgb.1, rgb.0) } else { (rgb.0, rgb.1, rgb.2) };
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            paint.set_color(
                Color::from_rgba(
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                    alpha.clamp(0.0, 1.0),
                )
                .unwrap_or(Color::BLACK),
            );
            match op.style {
                Style::Fill(..) => pixmap.fill_path(path, &paint, FillRule::Winding, ts, None),
                Style::Stroke(_, _, width) => {
                    let stroke = Stroke {
                        width,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(path, &paint, &stroke, ts, None);
                }
            }
        }
    }

    /// The same drawing as a standalone SVG document, `size` px square, `view` scene units across.
    pub(crate) fn svg(&self, size: u32, view: f32) -> String {
        let mut out = String::with_capacity(256 + self.cmds.len() * 40);
        let _ = write!(
            out,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" viewBox=\"0 0 {} {}\">",
            Num(view),
            Num(view)
        );
        for op in &self.ops {
            out.push_str("<path d=\"");
            for (i, cmd) in self.cmds[op.start..op.end].iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                match *cmd {
                    Cmd::Move(p) => {
                        let _ = write!(out, "M{} {}", Num(p.0), Num(p.1));
                    }
                    Cmd::Line(p) => {
                        let _ = write!(out, "L{} {}", Num(p.0), Num(p.1));
                    }
                    Cmd::Quad(a, p) => {
                        let _ = write!(out, "Q{} {} {} {}", Num(a.0), Num(a.1), Num(p.0), Num(p.1));
                    }
                    Cmd::Cubic(a, b, p) => {
                        let _ = write!(
                            out,
                            "C{} {} {} {} {} {}",
                            Num(a.0),
                            Num(a.1),
                            Num(b.0),
                            Num(b.1),
                            Num(p.0),
                            Num(p.1)
                        );
                    }
                    Cmd::Close => out.push('Z'),
                }
            }
            out.push('"');
            if op.xf != Xf::ID {
                let x = op.xf;
                let _ = write!(
                    out,
                    " transform=\"matrix({} {} {} {} {} {})\"",
                    Num(x.a),
                    Num(x.b),
                    Num(x.c),
                    Num(x.d),
                    Num(x.e),
                    Num(x.f)
                );
            }
            match op.style {
                Style::Fill(Rgb(r, g, b), a) => {
                    let _ = write!(out, " fill=\"#{r:02X}{g:02X}{b:02X}\"");
                    if a < 1.0 {
                        let _ = write!(out, " fill-opacity=\"{}\"", Num(a));
                    }
                }
                Style::Stroke(Rgb(r, g, b), a, w) => {
                    let _ = write!(
                        out,
                        " fill=\"none\" stroke=\"#{r:02X}{g:02X}{b:02X}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"",
                        Num(w)
                    );
                    if a < 1.0 {
                        let _ = write!(out, " stroke-opacity=\"{}\"", Num(a));
                    }
                }
            }
            out.push_str("/>");
        }
        out.push_str("</svg>");
        out
    }

    /// How many paint operations the scene holds; `fit` and `bounds` count from such a mark.
    pub(crate) fn mark(&self) -> usize {
        self.ops.len()
    }

    /// Moves what was painted from `first` on by the least amount that keeps it `margin` inside
    /// the square `0..=side` (the top left wins when it cannot fit at all).
    pub(crate) fn fit(&mut self, first: usize, side: f32, margin: f32) {
        // Every Bezier curve lies inside its control points' convex hull, so skip flattening when
        // all transformed control points (+ stroke pad) already lie within the margin.
        let (lo_ok, hi_ok) = (margin + 1e-4, side - margin - 1e-4);
        let fits = self.ops[first..].iter().all(|op| {
            let pad = match op.style {
                Style::Fill(..) => 0.0,
                Style::Stroke(_, _, w) => w / 2.0 * op.xf.max_scale(),
            };
            let ok = |p: P| {
                let q = op.xf.apply(p);
                q.0 - pad >= lo_ok && q.0 + pad <= hi_ok && q.1 - pad >= lo_ok && q.1 + pad <= hi_ok
            };
            self.cmds[op.start..op.end].iter().all(|cmd| match *cmd {
                Cmd::Move(p) | Cmd::Line(p) => ok(p),
                Cmd::Quad(a, p) => ok(a) && ok(p),
                Cmd::Cubic(a, b, p) => ok(a) && ok(b) && ok(p),
                Cmd::Close => true,
            })
        });
        if fits {
            return;
        }
        let (x0, y0, x1, y1) = self.bounds(first);
        let shift = |lo: f32, hi: f32| {
            if lo < margin {
                margin - lo
            } else if hi > side - margin {
                (side - margin - hi).max(margin - lo)
            } else {
                0.0
            }
        };
        let (dx, dy) = (shift(x0, x1), shift(y0, y1));
        if dx != 0.0 || dy != 0.0 {
            for op in &mut self.ops[first..] {
                op.xf = Xf::translate(dx, dy).then(op.xf);
            }
        }
    }

    /// Bounds of everything painted from operation `first` on, strokes included, in scene units.
    pub(crate) fn bounds(&self, first: usize) -> (f32, f32, f32, f32) {
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut pts = Vec::with_capacity(64);
        for op in &self.ops[first..] {
            let pad = match op.style {
                Style::Fill(..) => 0.0,
                Style::Stroke(_, _, w) => w / 2.0 * op.xf.max_scale(),
            };
            self.flatten(op, &mut pts, |pts, _| {
                for p in pts {
                    b = (
                        b.0.min(p.0 - pad),
                        b.1.min(p.1 - pad),
                        b.2.max(p.0 + pad),
                        b.3.max(p.1 + pad),
                    );
                }
            });
        }
        b
    }

    /// Calls `each` with every subpath of `op` as a polyline in scene units, and whether it was
    /// closed. `pts` is scratch space.
    fn flatten(&self, op: &Op, pts: &mut Vec<P>, mut each: impl FnMut(&[P], bool)) {
        pts.clear();
        let mut closed = false;
        let mut flush = |pts: &mut Vec<P>, closed: bool| {
            if !pts.is_empty() {
                each(pts, closed);
                pts.clear();
            }
        };
        for cmd in &self.cmds[op.start..op.end] {
            let last = pts.last().copied().unwrap_or((0.0, 0.0));
            match *cmd {
                Cmd::Move(p) => {
                    flush(pts, closed);
                    closed = false;
                    pts.push(op.xf.apply(p));
                }
                Cmd::Line(p) => pts.push(op.xf.apply(p)),
                Cmd::Quad(a, p) => {
                    let (a, p) = (op.xf.apply(a), op.xf.apply(p));
                    for i in 1..=FLAT_STEPS {
                        let t = i as f32 / FLAT_STEPS as f32;
                        let u = 1.0 - t;
                        pts.push((
                            u * u * last.0 + 2.0 * u * t * a.0 + t * t * p.0,
                            u * u * last.1 + 2.0 * u * t * a.1 + t * t * p.1,
                        ));
                    }
                }
                Cmd::Cubic(a, b, p) => {
                    let (a, b, p) = (op.xf.apply(a), op.xf.apply(b), op.xf.apply(p));
                    for i in 1..=FLAT_STEPS {
                        let t = i as f32 / FLAT_STEPS as f32;
                        let u = 1.0 - t;
                        let (w0, w1, w2, w3) =
                            (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                        pts.push((
                            w0 * last.0 + w1 * a.0 + w2 * b.0 + w3 * p.0,
                            w0 * last.1 + w1 * a.1 + w2 * b.1 + w3 * p.1,
                        ));
                    }
                }
                Cmd::Close => {
                    closed = true;
                    flush(pts, true);
                }
            }
        }
        flush(pts, closed);
    }

    /// The outer silhouette, ready for row queries. Only what can reach the outside is kept: a
    /// fill whose own path is also stroked adds its inside but no rim, and nothing that lies
    /// wholly inside the disc is listed beside it.
    pub(crate) fn silhouette(&self) -> Silhouette {
        let mut sil = Silhouette {
            capsules: Vec::with_capacity(256),
            edges: Vec::with_capacity(256),
            polys: Vec::with_capacity(16),
        };
        let disc = self.disc.map(|(c, r)| (c, r + HALO_REACH));
        if let Some((c, r)) = disc {
            sil.capsules.push(Capsule::new(c, c, r));
        }
        // Everything within `reach` of `p` lies inside the disc.
        let hidden =
            |p: P, reach: f32| disc.is_some_and(|(c, r)| (p.0 - c.0).hypot(p.1 - c.1) + reach <= r);
        let mut pts = Vec::with_capacity(64);
        for (i, op) in self.ops.iter().enumerate().filter(|(_, op)| op.sil) {
            let (reach, filled) = match op.style {
                Style::Fill(..) => (HALO_REACH, true),
                Style::Stroke(_, _, w) => (w / 2.0 * op.xf.max_scale() + HALO_REACH, false),
            };
            let stroked = filled
                && [i.wrapping_sub(1), i + 1].into_iter().any(|j| {
                    self.ops.get(j).is_some_and(|o| {
                        o.sil
                            && matches!(o.style, Style::Stroke(..))
                            && (o.start, o.end, o.xf) == (op.start, op.end, op.xf)
                    })
                });
            self.flatten(op, &mut pts, |pts, closed| {
                let n = pts.len();
                let edges = if closed || filled { n } else { n.saturating_sub(1) };
                let mut rim = |p0: P, p1: P| {
                    if !(hidden(p0, reach) && hidden(p1, reach)) {
                        sil.capsules.push(Capsule::new(p0, p1, reach));
                    }
                };
                if n == 1 && !stroked {
                    rim(pts[0], pts[0]);
                }
                let inside = filled && !pts.iter().all(|&p| hidden(p, 0.0));
                for i in 0..edges {
                    let (p0, p1) = (pts[i], pts[(i + 1) % n]);
                    // The stroke of the same path has every edge but the one that closes an
                    // open subpath for the fill.
                    if !stroked || (!closed && i + 1 == n) {
                        rim(p0, p1);
                    }
                    if inside {
                        sil.edges.push((p0, p1));
                    }
                }
                if inside {
                    let (y0, y1) = pts
                        .iter()
                        .fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
                    sil.polys.push((sil.edges.len(), y0, y1));
                }
            });
        }
        sil.capsules.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
        sil
    }
}

/// A segment thickened by `r`.
#[derive(Clone, Copy, Debug)]
struct Capsule {
    p0: P,
    p1: P,
    r2: f32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    /// The normal of the segment, `r` long: the two long sides run from `p0 + n` and `p0 - n`.
    n: P,
    /// Those sides' dx/dy and 1/dy; `None` when they are level, or the segment is a point.
    side: Option<(f32, f32)>,
}

impl Capsule {
    fn new(p0: P, p1: P, r: f32) -> Capsule {
        let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
        let len = dx.hypot(dy);
        let sloped = len > 1e-6 && dy.abs() > 1e-6;
        Capsule {
            p0,
            p1,
            r2: r * r,
            x0: p0.0.min(p1.0) - r,
            x1: p0.0.max(p1.0) + r,
            y0: p0.1.min(p1.1) - r,
            y1: p0.1.max(p1.1) + r,
            n: if sloped { (-dy / len * r, dx / len * r) } else { (0.0, 0.0) },
            side: sloped.then_some((dx / dy, 1.0 / dy)),
        }
    }

    /// The x interval of this capsule on the horizontal line at `y`.
    fn span(&self, y: f32) -> Option<(f32, f32)> {
        if y < self.y0 || y > self.y1 {
            return None;
        }
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for (i, p) in [self.p0, self.p1].into_iter().enumerate() {
            if i == 1 && self.p1 == self.p0 {
                break;
            }
            let dy = y - p.1;
            let h2 = self.r2 - dy * dy;
            if h2 >= 0.0 {
                let h = h2.sqrt();
                lo = lo.min(p.0 - h);
                hi = hi.max(p.0 + h);
            }
        }
        if let Some((slope, inv)) = self.side {
            for s in [1.0, -1.0] {
                let (ax, ay) = (self.p0.0 + self.n.0 * s, self.p0.1 + self.n.1 * s);
                if (0.0..=1.0).contains(&((y - ay) * inv)) {
                    let x = ax + (y - ay) * slope;
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            }
        }
        (lo <= hi).then_some((lo, hi))
    }
}

/// Crossings of one row with one polygon that `inside` keeps. No shape of the silhouette comes
/// near it (a star or a heart has four); a row with more gets no inside from that polygon, for
/// the halo and for `hit` alike.
const MAX_CROSSINGS: usize = 8;

/// The x intervals inside the polygon `edges` on the horizontal line at `y`, into `out`; returns
/// how many there are.
fn inside(edges: &[(P, P)], y: f32, out: &mut [(f32, f32); MAX_CROSSINGS / 2]) -> usize {
    let mut xs = [0.0f32; MAX_CROSSINGS];
    let mut n = 0;
    for &(a, b) in edges {
        if (a.1 <= y) != (b.1 <= y) {
            if n == MAX_CROSSINGS {
                return 0;
            }
            xs[n] = a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1);
            n += 1;
        }
    }
    xs[..n].sort_unstable_by(f32::total_cmp);
    for (o, w) in out.iter_mut().zip(xs[..n].as_chunks::<2>().0) {
        *o = (w[0], w[1]);
    }
    n / 2
}

/// Everything within `HALO_REACH` of the outer silhouette, queried one row at a time.
pub(crate) struct Silhouette {
    /// Sorted by `y0`, so a row stops at the first capsule that begins below it.
    capsules: Vec<Capsule>,
    /// Edges of the filled polygons, back to back.
    edges: Vec<(P, P)>,
    /// Each polygon: its end index in `edges`, and the lowest and highest y of its corners.
    polys: Vec<(usize, f32, f32)>,
}

impl Silhouette {
    /// Lowest and highest y covered by any polygon or capsule.
    pub(crate) fn y_bounds(&self) -> (f32, f32) {
        self.polys
            .iter()
            .map(|&(_, y0, y1)| (y0, y1))
            .chain(self.capsules.iter().map(|c| (c.y0, c.y1)))
            .fold((f32::MAX, f32::MIN), |(lo, hi), (y0, y1)| (lo.min(y0), hi.max(y1)))
    }

    /// Visits every x interval on row `y`: polygon insides first, then capsules not skipped by
    /// `skip(x0, x1)`. Stops early if `each` returns `false`.
    fn visit_row(
        &self,
        y: f32,
        mut skip: impl FnMut(f32, f32) -> bool,
        mut each: impl FnMut(f32, f32) -> bool,
    ) -> bool {
        let mut start = 0;
        let mut out = [(0.0, 0.0); MAX_CROSSINGS / 2];
        for &(end, y0, y1) in &self.polys {
            if y0 <= y && y <= y1 {
                let n = inside(&self.edges[start..end], y, &mut out);
                for &(a, b) in &out[..n] {
                    if !each(a, b) {
                        return false;
                    }
                }
            }
            start = end;
        }
        for c in self.capsules.iter().take_while(|c| c.y0 <= y) {
            if y <= c.y1
                && !skip(c.x0, c.x1)
                && let Some((a, b)) = c.span(y)
                && !each(a, b)
            {
                return false;
            }
        }
        true
    }

    /// Calls `each(a, b)` for every x interval on row `y`, skipping capsules wholly inside the
    /// `(run_a, run_b)` interval returned by `each`.
    pub(crate) fn row(&self, y: f32, mut each: impl FnMut(f32, f32) -> (f32, f32)) {
        let run = std::cell::Cell::new((f32::MAX, f32::MIN));
        self.visit_row(
            y,
            |x0, x1| {
                let (a, b) = run.get();
                a <= x0 && x1 <= b
            },
            |a, b| {
                run.set(each(a, b));
                true
            },
        );
    }

    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        !self.visit_row(y, |x0, x1| x < x0 || x > x1, |a, b| !(a <= x && x <= b))
    }
}

/// A short decimal formatted without heap allocation: at most three places, no trailing zeros.
struct Num(f32);

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::io::Write;
        let v = if self.0.abs() < 0.0005 { 0.0 } else { self.0 };
        let mut buf = [0u8; 32];
        let mut cur = std::io::Cursor::new(&mut buf[..]);
        let _ = write!(cur, "{v:.3}");
        let n = cur.position() as usize;
        let s = std::str::from_utf8(&buf[..n]).unwrap_or("0");
        f.write_str(if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s })
    }
}
