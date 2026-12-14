//! Squarified treemap layout (Bruls, Huizing, van Wijk): items become rectangles whose areas
//! are proportional to their weights and whose shapes stay as close to squares as possible.
//!
//! Adapted from `rustyfiles` (`crates/rf-core/src/treemap.rs`, MIT).

/// Axis-aligned rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left X coordinate.
    pub x: f32,
    /// Top Y coordinate.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Creates a rectangle at `(x, y)` with size `(w, h)`.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Area (`w * h`).
    pub fn area(self) -> f32 {
        self.w * self.h
    }

    /// Rectangle shrunk by `d` on every side (clamped to `>= 0`).
    #[must_use]
    pub fn inset(self, d: f32) -> Self {
        let w = (self.w - 2.0 * d).max(0.0);
        let h = (self.h - 2.0 * d).max(0.0);
        Self {
            x: self.x + (self.w - w) / 2.0,
            y: self.y + (self.h - h) / 2.0,
            w,
            h,
        }
    }
}

fn worst(row: &[f64], sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 {
        return f64::MAX;
    }
    let (mut min, mut max) = (f64::MAX, 0.0f64);
    for &a in row {
        min = min.min(a);
        max = max.max(a);
    }
    let s2 = side * side;
    ((s2 * max) / (sum * sum)).max((sum * sum) / (s2 * min))
}

/// Lays `weights` out inside `bounds` without overlap.
///
/// `weights` should be sorted descending for optimal aspect ratios; zero weights receive an empty
/// rectangle.
pub fn squarify(weights: &[u64], bounds: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::new(bounds.x, bounds.y, 0.0, 0.0); weights.len()];
    let total: f64 = weights.iter().map(|&w| w as f64).sum();
    if total <= 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return out;
    }
    let scale = f64::from(bounds.area()) / total;
    let (mut x, mut y, mut w, mut h) = (
        f64::from(bounds.x),
        f64::from(bounds.y),
        f64::from(bounds.w),
        f64::from(bounds.h),
    );
    let areas: Vec<f64> = weights.iter().map(|&v| v as f64 * scale).collect();
    let n = areas.iter().position(|&a| a <= 0.0).unwrap_or(areas.len());
    let mut i = 0;
    while i < n {
        let side = w.min(h);
        let mut j = i + 1;
        let mut sum = areas[i];
        while j < n {
            let next = sum + areas[j];
            if worst(&areas[i..=j], next, side) <= worst(&areas[i..j], sum, side) {
                sum = next;
                j += 1;
            } else {
                break;
            }
        }
        let last = j == n;
        if w >= h {
            let cw = if last { w } else { (sum / h).min(w) };
            let mut cy = y;
            for k in i..j {
                let ch = if k + 1 == j {
                    (y + h - cy).max(0.0)
                } else {
                    (areas[k] / cw).max(0.0)
                };
                out[k] = Rect::new(x as f32, cy as f32, cw as f32, ch as f32);
                cy += ch;
            }
            x += cw;
            w = (w - cw).max(0.0);
        } else {
            let ch = if last { h } else { (sum / w).min(h) };
            let mut cx = x;
            for k in i..j {
                let cw = if k + 1 == j {
                    (x + w - cx).max(0.0)
                } else {
                    (areas[k] / ch).max(0.0)
                };
                out[k] = Rect::new(cx as f32, y as f32, cw as f32, ch as f32);
                cx += cw;
            }
            y += ch;
            h = (h - ch).max(0.0);
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squarify_tiles_bounds_without_overflow() {
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let rects = squarify(&[600, 300, 200, 100, 50, 0], bounds);
        assert_eq!(rects.len(), 6);
        assert_eq!(rects[5].area(), 0.0);
        let sum_area: f32 = rects.iter().map(|r| r.area()).sum();
        assert!((sum_area - bounds.area()).abs() < 1.0);
    }
}
