//! **Splines**: a path through anchors, with a pair of handles at each one
//! that shape the curve either side of it. Cubic Bezier segments, joined so the
//! path never kinks: an anchor's two handles always lie on one line through it,
//! though their lengths are free (a long in-handle and a short out-handle give a
//! long, open entry and a tight exit).
//!
//! An anchor's handles are **auto** until something sets them: worked out from
//! the neighbouring anchors so a row of anchors gives a smooth curve through
//! them with no handle work. Where the turn is even, an auto curve is a true
//! circular arc. **Shaped** handles are the caller's own.
//!
//! [`Spline`] is the shape; [`SplinePath`] measures it: points, tangents,
//! normals and curvature by distance along the path, the nearest point to a
//! given one, and a value per anchor eased along the path between them.
//!
//! The maths is `f64` and uses only `+ - * /` and `sqrt`, which IEEE 754 rounds
//! the same on every platform, so a path built here comes out bit-identical on
//! Windows, Linux and macOS. A simulation may be built on it.

use glam::DVec2;

/// An anchor's handles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Handles {
    /// Worked out from the neighbours.
    Auto,
    /// Set by hand: the line the handles lie on (a unit vector, pointing along
    /// the path) and how far each handle reaches along it.
    Shaped { dir: DVec2, len_in: f64, len_out: f64 },
}

/// A point the path goes through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: DVec2,
    pub handles: Handles,
    /// A value carried at this anchor, if it has one: a road's width, a
    /// river's. [`SplinePath::value_at`] eases between them.
    pub value: Option<f64>,
}

impl Anchor {
    pub fn new(pos: DVec2) -> Self {
        Self { pos, handles: Handles::Auto, value: None }
    }
}

/// A position on a path by anchor: `seg + t`, the segment from anchor `seg` to
/// the next and how far along it (`0..1`, by the curve's parameter). It stays
/// with the same stretch of path when anchors move, which a distance would not.
pub type PathParam = f64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spline {
    pub anchors: Vec<Anchor>,
    /// Whether the last anchor joins back to the first.
    pub closed: bool,
}

/// A unit vector, or zero for a vector too short to have a direction.
fn unit(v: DVec2) -> DVec2 {
    let len = v.length();
    if len > 1e-12 { v / len } else { DVec2::ZERO }
}

/// How far a handle reaches over a chord of length `chord`, for a curve
/// leaving at `cos_phi` to the chord. A circular arc's handle is
/// `chord * 2 / (3 * (1 + cos phi))` (from `4/3 * r * tan(phi/2)` and
/// `chord = 2r sin phi`), so an even turn comes out round; held to two thirds
/// of the chord at most, so a turn past a right angle does not loop.
fn arc_handle(chord: f64, cos_phi: f64) -> f64 {
    chord * 2.0 / (3.0 * (1.0 + cos_phi.max(0.0)))
}

impl Spline {
    pub fn new(anchors: Vec<Anchor>, closed: bool) -> Self {
        Self { anchors, closed }
    }

    /// A spline through `points`, every anchor auto.
    pub fn through(points: impl IntoIterator<Item = DVec2>, closed: bool) -> Self {
        Self::new(points.into_iter().map(Anchor::new).collect(), closed)
    }

    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    /// How many curve segments there are: one per anchor on a closed path, one
    /// fewer on an open one.
    pub fn segment_count(&self) -> usize {
        match (self.anchors.len(), self.closed) {
            (0 | 1, _) => 0,
            (2, true) => 1,
            (n, true) => n,
            (n, false) => n - 1,
        }
    }

    fn prev(&self, i: usize) -> Option<usize> {
        let n = self.anchors.len();
        match i {
            0 if self.closed && n > 2 => Some(n - 1),
            0 => None,
            _ => Some(i - 1),
        }
    }

    fn next(&self, i: usize) -> Option<usize> {
        let n = self.anchors.len();
        if i + 1 < n {
            Some(i + 1)
        } else if self.closed && n > 2 {
            Some(0)
        } else {
            None
        }
    }

    /// Anchor `i`'s handles as resolved: the direction they lie along, and the
    /// in and out lengths. Auto handles are worked out here.
    pub fn resolved(&self, i: usize) -> (DVec2, f64, f64) {
        let a = self.anchors[i];
        if let Handles::Shaped { dir, len_in, len_out } = a.handles {
            return (dir, len_in, len_out);
        }
        let prev = self.prev(i).map(|j| self.anchors[j].pos);
        let next = self.next(i).map(|j| self.anchors[j].pos);
        match (prev, next) {
            (Some(p), Some(n)) => {
                let (to_prev, to_next) = (a.pos - p, n - a.pos);
                let (cin, cout) = (to_prev.length(), to_next.length());
                // Bisect the two chords' directions, so a short chord on one
                // side does not swing the tangent the way a plain
                // `next - prev` would.
                let mut dir = unit(unit(to_prev) + unit(to_next));
                if dir == DVec2::ZERO {
                    // The path doubles straight back: leave square to it.
                    let u = unit(to_next);
                    dir = DVec2::new(-u.y, u.x);
                }
                let len_in = arc_handle(cin, dir.dot(unit(to_prev)));
                let len_out = arc_handle(cout, dir.dot(unit(to_next)));
                (dir, len_in, len_out)
            }
            (None, Some(n)) => {
                let chord = n - a.pos;
                (unit(chord), 0.0, chord.length() / 3.0)
            }
            (Some(p), None) => {
                let chord = a.pos - p;
                (unit(chord), chord.length() / 3.0, 0.0)
            }
            (None, None) => (DVec2::X, 0.0, 0.0),
        }
    }

    /// Where anchor `i`'s in and out handles are.
    pub fn handle_points(&self, i: usize) -> (DVec2, DVec2) {
        let pos = self.anchors[i].pos;
        let (dir, len_in, len_out) = self.resolved(i);
        (pos - dir * len_in, pos + dir * len_out)
    }

    /// Put anchor `i`'s out-handle at `at`. The in-handle swings round to stay
    /// in line and keeps its length; the anchor becomes shaped.
    pub fn set_handle_out(&mut self, i: usize, at: DVec2) {
        let (dir, len_in, _) = self.resolved(i);
        let reach = at - self.anchors[i].pos;
        let dir = if reach.length() > 1e-9 { unit(reach) } else { dir };
        self.anchors[i].handles = Handles::Shaped { dir, len_in, len_out: reach.length() };
    }

    /// Put anchor `i`'s in-handle at `at`, as [`Self::set_handle_out`].
    pub fn set_handle_in(&mut self, i: usize, at: DVec2) {
        let (dir, _, len_out) = self.resolved(i);
        let reach = self.anchors[i].pos - at;
        let dir = if reach.length() > 1e-9 { unit(reach) } else { dir };
        self.anchors[i].handles = Handles::Shaped { dir, len_in: reach.length(), len_out };
    }

    /// Hand anchor `i`'s handles back to the neighbours.
    pub fn set_auto(&mut self, i: usize) {
        self.anchors[i].handles = Handles::Auto;
    }

    /// Segment `k`'s four control points: anchor, its out-handle, the next
    /// anchor's in-handle, the next anchor.
    pub fn segment(&self, k: usize) -> [DVec2; 4] {
        let j = (k + 1) % self.anchors.len();
        let (_, out) = self.handle_points(k);
        let (inn, _) = self.handle_points(j);
        [self.anchors[k].pos, out, inn, self.anchors[j].pos]
    }

    /// The point at `u` ([`PathParam`]), straight from the curve.
    pub fn point_at_param(&self, u: PathParam) -> DVec2 {
        let (k, t) = self.split_param(u);
        bezier(&self.segment(k), t).0
    }

    /// `u` as a segment and a `t` in it, held to the path.
    pub fn split_param(&self, u: PathParam) -> (usize, f64) {
        let segs = self.segment_count();
        if segs == 0 {
            return (0, 0.0);
        }
        let u = if self.closed { u.rem_euclid(segs as f64) } else { u.clamp(0.0, segs as f64) };
        let k = (u.floor() as usize).min(segs - 1);
        (k, u - k as f64)
    }
}

/// A cubic Bezier's point, first and second derivatives at `t`.
fn bezier(c: &[DVec2; 4], t: f64) -> (DVec2, DVec2, DVec2) {
    let s = 1.0 - t;
    let p = c[0] * (s * s * s) + c[1] * (3.0 * s * s * t) + c[2] * (3.0 * s * t * t) + c[3] * (t * t * t);
    let d1 = (c[1] - c[0]) * (3.0 * s * s) + (c[2] - c[1]) * (6.0 * s * t) + (c[3] - c[2]) * (3.0 * t * t);
    let d2 = (c[2] - c[1] * 2.0 + c[0]) * (6.0 * s) + (c[3] - c[2] * 2.0 + c[1]) * (6.0 * t);
    (p, d1, d2)
}

/// One point of a measured path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplinePoint {
    /// Distance along the path from anchor 0.
    pub s: f64,
    pub param: PathParam,
    pub pos: DVec2,
    /// Unit, pointing along the path.
    pub tangent: DVec2,
    /// Unit, the tangent turned a quarter to the left.
    pub normal: DVec2,
    /// One over the radius, positive where the path turns left.
    pub curvature: f64,
}

/// A fine flattening of the curve, to turn distances into curve parameters.
#[derive(Clone, Copy, Debug)]
struct Fine {
    s: f64,
    param: PathParam,
    pos: DVec2,
}

/// A spline measured by distance along it.
#[derive(Clone, Debug)]
pub struct SplinePath {
    segments: Vec<[DVec2; 4]>,
    values: Vec<Option<f64>>,
    closed: bool,
    fine: Vec<Fine>,
    anchor_s: Vec<f64>,
    length: f64,
}

impl SplinePath {
    /// Measure `spline`, flattening it into pieces no longer than `max_step`
    /// (world units) along the control polygon. A step of a hundredth of the
    /// tightest radius you care about measures lengths to well under a part in
    /// ten thousand.
    pub fn new(spline: &Spline, max_step: f64) -> Self {
        let segs = spline.segment_count();
        let segments: Vec<[DVec2; 4]> = (0..segs).map(|k| spline.segment(k)).collect();
        let mut fine = Vec::new();
        let mut anchor_s = Vec::with_capacity(spline.len());
        let mut s = 0.0;
        let step = max_step.max(1e-6);
        for (k, c) in segments.iter().enumerate() {
            anchor_s.push(s);
            let reach = (c[1] - c[0]).length() + (c[2] - c[1]).length() + (c[3] - c[2]).length();
            let n = ((reach / step).ceil() as usize).clamp(8, 1 << 16);
            let mut last = c[0];
            if k == 0 {
                fine.push(Fine { s, param: 0.0, pos: last });
            }
            for i in 1..=n {
                let t = i as f64 / n as f64;
                let pos = bezier(c, t).0;
                s += (pos - last).length();
                last = pos;
                fine.push(Fine { s, param: k as f64 + t, pos });
            }
        }
        if !spline.closed && spline.len() > segs {
            anchor_s.push(s);
        }
        if anchor_s.is_empty() && !spline.is_empty() {
            anchor_s.push(0.0);
        }
        if fine.is_empty() {
            if let Some(a) = spline.anchors.first() {
                fine.push(Fine { s: 0.0, param: 0.0, pos: a.pos });
            }
        }
        Self {
            segments,
            values: spline.anchors.iter().map(|a| a.value).collect(),
            closed: spline.closed,
            fine,
            anchor_s,
            length: s,
        }
    }

    pub fn length(&self) -> f64 {
        self.length
    }

    pub fn closed(&self) -> bool {
        self.closed
    }

    /// The distance along the path at each anchor.
    pub fn anchor_s(&self) -> &[f64] {
        &self.anchor_s
    }

    /// `s` held to the path: wrapped round a closed one, clamped to an open one.
    pub fn wrap(&self, s: f64) -> f64 {
        if self.length <= 0.0 {
            0.0
        } else if self.closed {
            s.rem_euclid(self.length)
        } else {
            s.clamp(0.0, self.length)
        }
    }

    /// The curve parameter at distance `s`.
    pub fn param_at(&self, s: f64) -> PathParam {
        let s = self.wrap(s);
        let i = self.fine.partition_point(|f| f.s < s);
        if i == 0 {
            return self.fine.first().map_or(0.0, |f| f.param);
        }
        if i >= self.fine.len() {
            return self.fine.last().map_or(0.0, |f| f.param);
        }
        let (a, b) = (self.fine[i - 1], self.fine[i]);
        let span = b.s - a.s;
        let f = if span > 0.0 { (s - a.s) / span } else { 0.0 };
        a.param + (b.param - a.param) * f
    }

    /// The distance along the path at curve parameter `u`.
    pub fn s_at_param(&self, u: PathParam) -> f64 {
        let segs = self.segments.len();
        if segs == 0 {
            return 0.0;
        }
        let u = if self.closed { u.rem_euclid(segs as f64) } else { u.clamp(0.0, segs as f64) };
        let i = self.fine.partition_point(|f| f.param < u);
        if i == 0 {
            return 0.0;
        }
        if i >= self.fine.len() {
            return self.length;
        }
        let (a, b) = (self.fine[i - 1], self.fine[i]);
        let span = b.param - a.param;
        let f = if span > 0.0 { (u - a.param) / span } else { 0.0 };
        a.s + (b.s - a.s) * f
    }

    fn point_from(&self, s: f64, u: PathParam) -> SplinePoint {
        let segs = self.segments.len();
        if segs == 0 {
            let pos = self.fine.first().map_or(DVec2::ZERO, |f| f.pos);
            return SplinePoint { s, param: 0.0, pos, tangent: DVec2::X, normal: DVec2::Y, curvature: 0.0 };
        }
        let k = (u.floor() as usize).min(segs - 1);
        let t = (u - k as f64).clamp(0.0, 1.0);
        let (pos, d1, d2) = bezier(&self.segments[k], t);
        let speed = d1.length();
        let (tangent, curvature) = if speed > 1e-12 {
            (d1 / speed, d1.perp_dot(d2) / (speed * speed * speed))
        } else {
            // A handle of zero length stalls the curve at its anchor: take the
            // direction it leaves in.
            let along = unit(d2);
            (if along == DVec2::ZERO { DVec2::X } else { along }, 0.0)
        };
        SplinePoint { s, param: u, pos, tangent, normal: tangent.perp(), curvature }
    }

    /// The path at distance `s` along it.
    pub fn at(&self, s: f64) -> SplinePoint {
        let s = self.wrap(s);
        self.point_from(s, self.param_at(s))
    }

    /// The path at curve parameter `u`.
    pub fn at_param(&self, u: PathParam) -> SplinePoint {
        self.point_from(self.s_at_param(u), u)
    }

    /// Points `step` apart (as near as divides the path evenly), from anchor 0.
    /// A closed path does not repeat its first point at the end; an open one
    /// ends on its last anchor.
    pub fn sample(&self, step: f64) -> Vec<SplinePoint> {
        if self.length <= 0.0 {
            return vec![self.at(0.0)];
        }
        let n = ((self.length / step.max(1e-6)).round() as usize).max(if self.closed { 3 } else { 1 });
        let gap = self.length / n as f64;
        let count = if self.closed { n } else { n + 1 };
        (0..count).map(|i| self.at(i as f64 * gap)).collect()
    }

    /// The point on the path nearest `p`.
    pub fn nearest(&self, p: DVec2) -> SplinePoint {
        let mut best = (f64::INFINITY, 0.0);
        for w in self.fine.windows(2) {
            let (a, b) = (w[0], w[1]);
            let ab = b.pos - a.pos;
            let len2 = ab.length_squared();
            let f = if len2 > 0.0 { ((p - a.pos).dot(ab) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a.pos + ab * f - p).length_squared();
            if d < best.0 {
                best = (d, a.s + (b.s - a.s) * f);
            }
        }
        self.at(best.1)
    }

    /// The anchors' values eased along the path: smoothstep from each anchor
    /// to the next, an anchor without one counting as `default`.
    pub fn value_at(&self, s: f64, default: f64) -> f64 {
        let n = self.anchor_s.len().min(self.values.len());
        if n == 0 {
            return default;
        }
        let value = |i: usize| self.values[i].unwrap_or(default);
        if n == 1 || self.length <= 0.0 {
            return value(0);
        }
        let s = self.wrap(s);
        let i = self.anchor_s[..n].partition_point(|at| *at <= s);
        let (from, to, span, into) = if i >= n {
            if !self.closed {
                return value(n - 1);
            }
            // The closing stretch, from the last anchor round to the first.
            (value(n - 1), value(0), self.length - self.anchor_s[n - 1], s - self.anchor_s[n - 1])
        } else if i == 0 {
            return value(0);
        } else {
            (value(i - 1), value(i), self.anchor_s[i] - self.anchor_s[i - 1], s - self.anchor_s[i - 1])
        };
        let f = if span > 0.0 { (into / span).clamp(0.0, 1.0) } else { 0.0 };
        from + (to - from) * (f * f * (3.0 - 2.0 * f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(r: f64, n: usize) -> Spline {
        // Anchors on a circle, laid out with exact quarter-turn coordinates for
        // n = 4 so the test needs no trig.
        assert_eq!(n, 4);
        Spline::through([DVec2::new(r, 0.0), DVec2::new(0.0, r), DVec2::new(-r, 0.0), DVec2::new(0.0, -r)], true)
    }

    #[test]
    fn four_auto_anchors_on_a_circle_make_a_circle() {
        let path = SplinePath::new(&circle(100.0, 4), 0.5);
        let len = path.length();
        assert!((len - std::f64::consts::TAU * 100.0).abs() < 0.2, "length {len}");
        for p in path.sample(5.0) {
            assert!((p.pos.length() - 100.0).abs() < 0.03, "off the circle at {}: {}", p.s, p.pos.length());
            assert!((p.curvature - 0.01).abs() < 0.0003, "curvature {} at {}", p.curvature, p.s);
            // Counter-clockwise, so the normal points in.
            assert!(p.normal.dot(-p.pos.normalize()) > 0.999);
        }
    }

    #[test]
    fn a_shaped_handle_stays_in_line_and_keeps_the_other_length() {
        let mut sp = circle(50.0, 4);
        let (inn, _) = sp.handle_points(1);
        let in_len = (sp.anchors[1].pos - inn).length();
        sp.set_handle_out(1, DVec2::new(-60.0, 70.0));
        let (inn2, out2) = sp.handle_points(1);
        let a = sp.anchors[1].pos;
        assert!(((a - inn2).length() - in_len).abs() < 1e-9);
        assert!(unit(out2 - a).dot(unit(a - inn2)) > 1.0 - 1e-12, "handles out of line");
        sp.set_auto(1);
        assert_eq!(sp.anchors[1].handles, Handles::Auto);
    }

    #[test]
    fn distance_and_parameter_round_trip() {
        let sp = Spline::through([DVec2::ZERO, DVec2::new(80.0, 10.0), DVec2::new(90.0, 70.0), DVec2::new(-20.0, 40.0)], true);
        let path = SplinePath::new(&sp, 0.5);
        for i in 0..40 {
            let s = path.length() * i as f64 / 40.0;
            let back = path.s_at_param(path.param_at(s));
            assert!((back - s).abs() < 1e-6, "{s} came back as {back}");
        }
        assert_eq!(path.anchor_s().len(), 4);
        assert_eq!(path.anchor_s()[0], 0.0);
    }

    #[test]
    fn nearest_finds_the_point_on_the_path() {
        let path = SplinePath::new(&circle(100.0, 4), 0.5);
        let hit = path.nearest(DVec2::new(0.0, 130.0));
        assert!((hit.pos - DVec2::new(0.0, 100.0)).length() < 0.05, "{:?}", hit.pos);
        assert!((hit.param - 1.0).abs() < 0.01);
    }

    #[test]
    fn values_ease_from_anchor_to_anchor_and_unset_ones_are_the_default() {
        let mut sp = circle(100.0, 4);
        sp.anchors[0].value = Some(10.0);
        sp.anchors[2].value = Some(20.0);
        let path = SplinePath::new(&sp, 0.5);
        let q = path.length() / 4.0;
        assert_eq!(path.value_at(0.0, 4.0), 10.0);
        // Anchor 1 has none, so it is the default.
        assert!((path.value_at(q, 4.0) - 4.0).abs() < 1e-9);
        assert!((path.value_at(2.0 * q, 4.0) - 20.0).abs() < 1e-9);
        // Halfway from anchor 0 to anchor 1, by symmetry of the smoothstep.
        assert!((path.value_at(q / 2.0, 4.0) - 7.0).abs() < 1e-6);
        // And round the back, from anchor 3 (default) across anchor 0.
        assert!((path.value_at(3.5 * q, 4.0) - 7.0).abs() < 1e-6);
        assert_eq!(SplinePath::new(&circle(100.0, 4), 1.0).value_at(3.0, 7.5), 7.5);
    }

    #[test]
    fn an_open_path_ends_on_its_anchors() {
        let sp = Spline::through([DVec2::ZERO, DVec2::new(50.0, 0.0), DVec2::new(50.0, 50.0)], false);
        let path = SplinePath::new(&sp, 0.5);
        let pts = path.sample(4.0);
        assert!(pts[0].pos.length() < 1e-9);
        assert!((pts.last().unwrap().pos - DVec2::new(50.0, 50.0)).length() < 1e-9);
        assert_eq!(path.anchor_s().len(), 3);
    }
}
