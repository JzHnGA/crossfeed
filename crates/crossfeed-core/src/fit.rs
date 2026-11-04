//! Least-squares line fitting used by every clock estimator in the engine.
//!
//! Absolute nanosecond timestamps are large (~1e15), so points are stored
//! relative to a reference and the fit is done on centred `f64` values.

use std::collections::VecDeque;

/// `y = y0 + slope * (x - x0)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub x0: i64,
    pub y0: f64,
    pub slope: f64,
}

impl Line {
    #[inline]
    pub fn eval(&self, x: f64) -> f64 {
        self.y0 + self.slope * (x - self.x0 as f64)
    }

    #[inline]
    pub fn eval_i(&self, x: i64) -> f64 {
        self.y0 + self.slope * (x - self.x0) as f64
    }

    /// Inverse mapping: the `x` at which the line reaches `y`.
    #[inline]
    pub fn inverse(&self, y: f64) -> f64 {
        self.x0 as f64 + (y - self.y0) / self.slope
    }
}

/// Fit a line through `points`. If the points span less than `min_span` in
/// `x` (or there is only one), the slope is fixed to `default_slope` and only
/// the intercept is estimated – a short window gives a wildly noisy slope.
pub fn fit<'a, I>(points: I, min_span: i64, default_slope: f64) -> Option<Line>
where
    I: IntoIterator<Item = &'a (i64, f64)>,
    I::IntoIter: Clone,
{
    let iter = points.into_iter();
    let mut it = iter.clone();
    let &(xr, yr) = it.next()?;

    let (mut n, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64);
    let (mut xmin, mut xmax) = (xr, xr);
    for &(x, y) in iter.clone() {
        n += 1.0;
        sx += (x - xr) as f64;
        sy += y - yr;
        xmin = xmin.min(x);
        xmax = xmax.max(x);
    }
    let mx = sx / n;
    let my = sy / n;

    let slope = if xmax - xmin >= min_span && n >= 2.0 {
        let (mut sxx, mut sxy) = (0.0f64, 0.0f64);
        for &(x, y) in iter {
            let dx = (x - xr) as f64 - mx;
            let dy = (y - yr) - my;
            sxx += dx * dx;
            sxy += dx * dy;
        }
        if sxx > 0.0 {
            sxy / sxx
        } else {
            default_slope
        }
    } else {
        default_slope
    };

    Some(Line { x0: xr, y0: yr + my - slope * mx, slope })
}

/// A sliding-window line fit, e.g. "frame counter → presentation time".
#[derive(Clone, Debug)]
pub struct WindowFit {
    points: VecDeque<(i64, f64)>,
    cap: usize,
    min_span: i64,
    default_slope: f64,
    line: Option<Line>,
}

impl WindowFit {
    pub fn new(cap: usize, min_span: i64, default_slope: f64) -> Self {
        Self { points: VecDeque::with_capacity(cap), cap, min_span, default_slope, line: None }
    }

    /// Add a point; returns the residual of the point against the previous
    /// fit (useful to detect clock jumps), or `None` for the first point.
    pub fn push(&mut self, x: i64, y: f64) -> Option<f64> {
        let residual = self.line.map(|l| y - l.eval_i(x));
        if self.points.len() == self.cap {
            self.points.pop_front();
        }
        self.points.push_back((x, y));
        self.line = fit(&self.points, self.min_span, self.default_slope);
        residual
    }

    pub fn line(&self) -> Option<Line> {
        self.line
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn clear(&mut self) {
        self.points.clear();
        self.line = None;
    }

    pub fn set_default_slope(&mut self, slope: f64) {
        self.default_slope = slope;
        self.line = fit(&self.points, self.min_span, self.default_slope);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_line_recovered_with_huge_offsets() {
        let pts: Vec<(i64, f64)> =
            (0..100).map(|i| (1_000_000_000_000_000 + i * 10_000_000, 7e14 + i as f64 * 10_000_400.0)).collect();
        let l = fit(&pts, 0, 1.0).unwrap();
        assert!((l.slope - 1.00004).abs() < 1e-12);
        let x = 1_000_000_000_000_000 + 55 * 10_000_000;
        assert!((l.eval_i(x) - (7e14 + 55.0 * 10_000_400.0)).abs() < 1.0);
    }

    #[test]
    fn short_span_uses_default_slope() {
        let pts = [(0i64, 5.0), (10, 15.0)];
        let l = fit(&pts, 100, 0.5).unwrap();
        assert_eq!(l.slope, 0.5);
        assert!((l.eval_i(5) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn window_drops_old_points() {
        let mut w = WindowFit::new(4, 0, 1.0);
        for i in 0..10 {
            w.push(i, if i < 6 { 1000.0 } else { 2.0 * i as f64 });
        }
        assert_eq!(w.len(), 4);
        assert!((w.line().unwrap().slope - 2.0).abs() < 1e-9);
    }
}
