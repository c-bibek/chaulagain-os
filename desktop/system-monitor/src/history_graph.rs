// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The last minute of a measurement: a filled curve over a grid, and an
//! optional second series as a line.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::geometry::{PointF, RectF};
use danphe_ui::path::{LineCap, LineJoin, LinearGradient, Path};
use danphe_ui::{Color, Painter, View, ViewCore, new_view};

/// A cubic segment of a drawn series.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Segment {
    pub control1: PointF,
    pub control2: PointF,
    pub end: PointF,
}

pub struct HistoryGraph {
    core: ViewCore,
    values: RefCell<Vec<f64>>,
    secondary_values: RefCell<Vec<f64>>,
    timestamps: RefCell<Vec<i64>>,
    duration: Cell<i64>,
    color: Cell<Color>,
    secondary_color: Cell<Color>,
    grid_color: Cell<Option<Color>>,
    maximum: Cell<f64>,
    scale_floor: Cell<f64>,
    curved: Cell<bool>,
    line_width: Cell<f64>,
}

impl HistoryGraph {
    pub fn new() -> Rc<HistoryGraph> {
        new_view(|core| HistoryGraph {
            core,
            values: RefCell::new(Vec::new()),
            secondary_values: RefCell::new(Vec::new()),
            timestamps: RefCell::new(Vec::new()),
            duration: Cell::new(60000),
            color: Cell::new(Color::TRANSPARENT),
            secondary_color: Cell::new(Color::TRANSPARENT),
            grid_color: Cell::new(None),
            maximum: Cell::new(100.0),
            scale_floor: Cell::new(1024.0),
            curved: Cell::new(false),
            line_width: Cell::new(1.5),
        })
    }

    pub fn set_values(&self, values: Vec<f64>) {
        *self.values.borrow_mut() = values;
        self.core.request_paint();
    }

    pub fn set_secondary_values(&self, values: Vec<f64>) {
        *self.secondary_values.borrow_mut() = values;
        self.core.request_paint();
    }

    /// Milliseconds; the newest sample is at the right edge.
    pub fn set_timestamps(&self, timestamps: Vec<i64>) {
        *self.timestamps.borrow_mut() = timestamps;
        self.core.request_paint();
    }

    pub fn set_duration(&self, duration: i64) {
        if duration <= 0 || duration == self.duration.get() {
            return;
        }
        self.duration.set(duration);
        self.core.request_paint();
    }

    pub fn set_color(&self, color: Color) {
        self.color.set(color);
        self.core.request_paint();
    }

    pub fn set_secondary_color(&self, color: Color) {
        self.secondary_color.set(color);
        self.core.request_paint();
    }

    /// Unset: no grid.
    pub fn set_grid_color(&self, color: Option<Color>) {
        self.grid_color.set(color);
        self.core.request_paint();
    }

    /// Positive: a fixed full scale; 0 picks the next power of two above
    /// the peak.
    pub fn set_maximum(&self, maximum: f64) {
        self.maximum.set(maximum);
        self.core.request_paint();
    }

    /// The smallest full scale an automatic maximum may pick.
    pub fn set_scale_floor(&self, floor: f64) {
        self.scale_floor.set(floor);
        self.core.request_paint();
    }

    pub fn set_curved(&self, curved: bool) {
        self.curved.set(curved);
        self.core.request_paint();
    }

    /// Logical pixels.
    pub fn set_line_width(&self, width: f64) {
        self.line_width.set(width);
        self.core.request_paint();
    }

    pub fn effective_maximum(&self) -> f64 {
        if self.maximum.get() > 0.0 {
            return self.maximum.get();
        }
        let mut peak = self.scale_floor.get();
        for series in [&self.values, &self.secondary_values] {
            for &value in series.borrow().iter() {
                peak = peak.max(value);
            }
        }
        2f64.powf(peak.log2().ceil())
    }

    /// Monotone cubic interpolation: the curve passes through every sample
    /// and never overshoots between them, so it shows no peak or dip that
    /// was not measured. The series as drawn in the rect: its first point,
    /// then cubic segments.
    pub fn curve(points: &[PointF], curved: bool) -> Vec<Segment> {
        let count = points.len();
        if !curved || count < 3 {
            return (1..count).map(|i| Segment { control1: points[i - 1], control2: points[i], end: points[i] }).collect();
        }

        let slopes: Vec<f64> = (0..count - 1)
            .map(|i| {
                let dx = points[i + 1].x - points[i].x;
                if dx > 0.0 { (points[i + 1].y - points[i].y) / dx } else { 0.0 }
            })
            .collect();

        let mut tangents = vec![0.0; count];
        tangents[0] = slopes[0];
        tangents[count - 1] = slopes[count - 2];
        for i in 1..count - 1 {
            let before = slopes[i - 1];
            let after = slopes[i];
            if before * after <= 0.0 {
                tangents[i] = 0.0;
                continue;
            }
            let h0 = points[i].x - points[i - 1].x;
            let h1 = points[i + 1].x - points[i].x;
            let average = (before * h1 + after * h0) / (h0 + h1);
            let sign = if before > 0.0 { 1.0 } else { -1.0 };
            tangents[i] = sign * (before.abs().min(after.abs()) * 2.0).min(average.abs());
        }

        (0..count - 1)
            .map(|i| {
                let third = (points[i + 1].x - points[i].x) / 3.0;
                Segment {
                    control1: PointF::new(points[i].x + third, points[i].y + tangents[i] * third),
                    control2: PointF::new(points[i + 1].x - third, points[i + 1].y - tangents[i + 1] * third),
                    end: points[i + 1],
                }
            })
            .collect()
    }

    fn points(&self, values: &[f64], area: RectF, filled: bool) -> Vec<PointF> {
        let mut result = Vec::new();
        if values.is_empty() && !filled {
            return result;
        }

        // History before the first sample is drawn as idle: flat along the
        // bottom, rising to the first sample over one sampling interval. An
        // empty primary series is just that baseline.
        let scale = self.effective_maximum();
        let timestamps = self.timestamps.borrow();
        let timed = timestamps.len() == values.len();
        let duration = self.duration.get() as f64;
        for (i, &value) in values.iter().enumerate() {
            let age =
                if timed { timestamps[timestamps.len() - 1] - timestamps[i] } else { (values.len() - 1 - i) as i64 * 1000 };
            let x = area.right() - area.width * age as f64 / duration;
            let y = area.bottom() - area.height * (value / scale).clamp(0.0, 1.0);
            result.push(PointF::new(x, y));
        }
        if result.is_empty() {
            result = vec![PointF::new(area.x, area.bottom()), PointF::new(area.right(), area.bottom())];
        } else if result[0].x > area.x {
            let step = if result.len() > 1 { result[1].x - result[0].x } else { area.width * 1000.0 / duration };
            let ramp_start = area.x.max(result[0].x - step);
            if ramp_start > area.x {
                result.insert(0, PointF::new(ramp_start, area.bottom()));
            }
            result.insert(0, PointF::new(area.x, area.bottom()));
        }
        result
    }

    fn draw(&self, painter: &mut Painter, values: &[f64], color: Color, filled: bool, area: RectF) {
        let points = self.points(values, area, filled);
        let Some(&first) = points.first() else { return };
        let mut line = Path::new();
        line.move_to(first);
        for segment in HistoryGraph::curve(&points, self.curved.get()) {
            line.cubic_to(segment.control1, segment.control2, segment.end);
        }
        if filled {
            let last = points[points.len() - 1];
            let mut fill = line.clone();
            fill.line_to(PointF::new(last.x, area.bottom()));
            fill.line_to(PointF::new(first.x, area.bottom()));
            fill.close();
            painter.fill_path_with_gradient(
                &fill,
                &LinearGradient::vertical(area, color.with_alpha(0.18), color.with_alpha(0.02)),
            );
        }
        painter.stroke_path(&line, color, self.line_width.get(), LineCap::Round, LineJoin::Round);
    }
}

impl View for HistoryGraph {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        let geometry = self.core.geometry();
        let area = RectF::new(1.0, 2.0, (geometry.width - 2.0).max(0.0), (geometry.height - 4.0).max(0.0));
        if area.width <= 0.0 || area.height <= 0.0 {
            return;
        }
        if let Some(grid) = self.grid_color.get() {
            for i in 0..=4 {
                let y = area.y + area.height * f64::from(i) / 4.0;
                let mut line = Path::new();
                line.move_to(PointF::new(area.x, y));
                line.line_to(PointF::new(area.right(), y));
                painter.stroke_path(&line, grid, 1.0, LineCap::Square, LineJoin::Bevel);
            }
        }

        painter.save();
        painter.clip(self.core.local_rect());
        let values = self.values.borrow().clone();
        let secondary = self.secondary_values.borrow().clone();
        self.draw(painter, &values, self.color.get(), true, area);
        self.draw(painter, &secondary, self.secondary_color.get(), false, area);
        painter.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_and_monotone_curves() {
        let points = [PointF::new(0.0, 10.0), PointF::new(10.0, 0.0), PointF::new(20.0, 10.0)];
        let straight = HistoryGraph::curve(&points, false);
        assert_eq!(straight.len(), 2);
        assert_eq!(straight[0], Segment { control1: points[0], control2: points[1], end: points[1] });
        // A peak gets a flat tangent: the curve does not overshoot it.
        let curved = HistoryGraph::curve(&points, true);
        assert_eq!(curved[0].control2.y, 0.0);
        assert_eq!(curved[1].control1.y, 0.0);
        assert!(HistoryGraph::curve(&points[..1], true).is_empty());
    }
}
