use gpui_kit::component::{
    ActiveTheme,
    plot::{
        AxisText, Curve, Grid, PathCaches, Plot, PlotAxis, PlotElement, PlotLabel, TooltipState,
        axis_gutter,
        label::{TEXT_GAP, TEXT_SIZE, Text, measure_text_width},
        scale::{Scale, ScaleLinear},
        shape::Line,
        tooltip::{CrossLine, Dot, Tooltip},
    },
};
use gpui_kit::*;

use crate::channel_accent;
use crate::kapok::{KapokChannel, KapokSnapshot};

const MIN_TIME_AXIS_SECS: f64 = 60.0;
const DEFAULT_TEMP_MIN_C: f64 = 0.0;
const DEFAULT_TEMP_MAX_C: f64 = 300.0;
const TEMP_STEP_C: f64 = 50.0;
const X_TICK_COUNT: usize = 5;

const MIN_Y_AXIS_GUTTER: f32 = 36.0;
const PLOT_TOP_PAD: f32 = 10.0;
const PLOT_RIGHT_PAD: f32 = 16.0;
const HOVER_DOT_SIZE: Pixels = px(8.0);
const HOVER_HALO_SIZE: Pixels = px(18.0);

/// A single timestamped 3-channel temperature sample recorded during a roast.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RoastSample {
    /// Elapsed roast time in seconds since "Start Roast" was clicked (`0.0`, `3.0`, `6.0`, ...).
    pub elapsed_secs: f64,
    pub et: Option<f64>,
    pub bt: Option<f64>,
    pub inlet: Option<f64>,
}

impl RoastSample {
    pub(crate) fn from_snapshot(elapsed_secs: f64, snapshot: &KapokSnapshot) -> Self {
        let finite_ok = |res: &Result<f64, String>| res.as_ref().ok().copied().filter(|v| v.is_finite());
        Self {
            elapsed_secs,
            et: finite_ok(&snapshot.et),
            bt: finite_ok(&snapshot.bt),
            inlet: finite_ok(&snapshot.inlet),
        }
    }

    pub(crate) fn reading(&self, channel: KapokChannel) -> Option<f64> {
        match channel {
            KapokChannel::Et => self.et,
            KapokChannel::Bt => self.bt,
            KapokChannel::Inlet => self.inlet,
        }
    }

    pub(crate) fn has_any_reading(&self) -> bool {
        self.et.is_some() || self.bt.is_some() || self.inlet.is_some()
    }
}

/// Formats elapsed roast seconds as `MM:SS` for the X-axis and hover tooltip.
pub(crate) fn format_roast_time(seconds: f64) -> String {
    let total_secs = if seconds.is_finite() && seconds > 0.0 {
        seconds.round() as u64
    } else {
        0
    };
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

/// Formats a temperature tick on the Y-axis.
pub(crate) fn format_temp_tick(temp_c: f64) -> SharedString {
    format!("{temp_c:.0}°").into()
}

/// Selects a clean X-axis upper bound (in seconds) divisible into 4 whole-second intervals.
pub(crate) fn compute_time_axis_max(samples: &[RoastSample]) -> f64 {
    let max_elapsed = samples
        .iter()
        .map(|s| s.elapsed_secs)
        .filter(|t| t.is_finite())
        .fold(0.0_f64, f64::max);

    for horizon in [MIN_TIME_AXIS_SECS, 120.0, 240.0, 480.0, 720.0] {
        if max_elapsed <= horizon {
            return horizon;
        }
    }

    (max_elapsed / 240.0).ceil() * 240.0
}

/// Evenly spaced X-axis tick values (in seconds) across `0..=x_max`.
pub(crate) fn time_axis_ticks(x_max: f64) -> [f64; X_TICK_COUNT] {
    let x_max = x_max.max(MIN_TIME_AXIS_SECS);
    [
        0.0,
        x_max * 0.25,
        x_max * 0.5,
        x_max * 0.75,
        x_max,
    ]
}

/// Computes the `(min_c, max_c)` Y-axis temperature domain, defaulting to `0..=300 °C`
/// and expanding in 50 °C increments if readings go below 0 °C or near/above 300 °C.
pub(crate) fn compute_temp_axis_domain(samples: &[RoastSample]) -> (f64, f64) {
    let mut min_seen = f64::INFINITY;
    let mut max_seen = f64::NEG_INFINITY;

    for sample in samples {
        for ch in KapokChannel::ALL {
            if let Some(temp) = sample.reading(ch).filter(|v| v.is_finite()) {
                min_seen = min_seen.min(temp);
                max_seen = max_seen.max(temp);
            }
        }
    }

    if !min_seen.is_finite() || !max_seen.is_finite() {
        return (DEFAULT_TEMP_MIN_C, DEFAULT_TEMP_MAX_C);
    }

    let mut y_min = if min_seen < DEFAULT_TEMP_MIN_C {
        (min_seen / TEMP_STEP_C).floor() * TEMP_STEP_C
    } else {
        DEFAULT_TEMP_MIN_C
    };
    let mut y_max = (max_seen.max(DEFAULT_TEMP_MAX_C) / TEMP_STEP_C).ceil() * TEMP_STEP_C;

    if (y_max - y_min) > 400.0 {
        y_min = (y_min / 100.0).floor() * 100.0;
        y_max = (y_max / 100.0).ceil() * 100.0;
    }

    (y_min, y_max)
}

/// Evenly spaced Y-axis temperature tick values from `y_min` to `y_max`.
pub(crate) fn temp_axis_ticks(y_min: f64, y_max: f64) -> Vec<f64> {
    let span = (y_max - y_min).max(TEMP_STEP_C);
    let step = if span <= 400.0 { TEMP_STEP_C } else { 100.0 };
    let count = ((span / step).round() as usize).max(1);
    (0..=count).map(|i| y_min + step * i as f64).collect()
}

/// Splits a channel's valid readings into contiguous `(elapsed_secs, temp_c)` segments
/// so sensor dropouts leave an honest gap instead of interpolating across missing data.
pub(crate) fn channel_segments(
    samples: &[RoastSample],
    channel: KapokChannel,
) -> Vec<Vec<(f64, f64)>> {
    let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();

    for sample in samples {
        if let Some(temp) = sample
            .reading(channel)
            .filter(|v| v.is_finite() && sample.elapsed_secs.is_finite())
        {
            current.push((sample.elapsed_secs, temp));
        } else if !current.is_empty() {
            segments.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        segments.push(current);
    }

    segments
}

#[derive(Clone)]
struct PlotGeometry {
    plot_left: f32,
    plot_right: f32,
    plot_top: f32,
    plot_bottom: f32,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    x_scale: ScaleLinear<f64>,
    y_scale: ScaleLinear<f64>,
}

impl PlotGeometry {
    fn compute(bounds: Bounds<Pixels>, y_gutter: f32, samples: &[RoastSample]) -> Option<Self> {
        let total_w = bounds.size.width.as_f32();
        let total_h = bounds.size.height.as_f32();
        let x_gutter = axis_gutter(px(TEXT_SIZE)) + 2.0;

        let plot_left = y_gutter.max(MIN_Y_AXIS_GUTTER);
        let plot_right = total_w - PLOT_RIGHT_PAD;
        let plot_top = PLOT_TOP_PAD;
        let plot_bottom = total_h - x_gutter;

        if plot_right <= plot_left + 8.0 || plot_bottom <= plot_top + 8.0 {
            return None;
        }

        let x_max = compute_time_axis_max(samples);
        let (y_min, y_max) = compute_temp_axis_domain(samples);

        let x_scale = ScaleLinear::new([0.0, x_max], [plot_left, plot_right]);
        let y_scale = ScaleLinear::new([y_min, y_max], [plot_bottom, plot_top]);

        Some(Self {
            plot_left,
            plot_right,
            plot_top,
            plot_bottom,
            x_max,
            y_min,
            y_max,
            x_scale,
            y_scale,
        })
    }

    fn plot_width(&self) -> f32 {
        self.plot_right - self.plot_left
    }

    fn plot_height(&self) -> f32 {
        self.plot_bottom - self.plot_top
    }

    fn plot_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            bounds.origin + point(px(self.plot_left), px(self.plot_top)),
            size(px(self.plot_width()), px(self.plot_height())),
        )
    }
}

/// Interactive multi-series GPUI plot rendering ET, BT, and Inlet temperatures vs. roast time.
pub(crate) struct RoastProfilePlot {
    samples: Vec<RoastSample>,
    y_label_gutter: f32,
}

impl RoastProfilePlot {
    pub(crate) fn new(samples: Vec<RoastSample>) -> Self {
        Self {
            samples,
            y_label_gutter: MIN_Y_AXIS_GUTTER,
        }
    }
}

impl IntoElement for RoastProfilePlot {
    type Element = PlotElement<Self>;

    fn into_element(self) -> Self::Element {
        PlotElement::new(self)
    }
}

impl Plot for RoastProfilePlot {
    fn id(&self) -> Option<ElementId> {
        Some("roast-profile-plot".into())
    }

    fn prepaint(
        &mut self,
        _bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        let (y_min, y_max) = compute_temp_axis_domain(&self.samples);
        self.y_label_gutter = temp_axis_ticks(y_min, y_max)
            .into_iter()
            .map(format_temp_tick)
            .map(|label| measure_text_width(&label, px(TEXT_SIZE), window) + TEXT_GAP * 4.0)
            .fold(MIN_Y_AXIS_GUTTER, f32::max);
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(geom) = PlotGeometry::compute(bounds, self.y_label_gutter, &self.samples) else {
            return;
        };

        let plot_rect = geom.plot_bounds(bounds);
        let x_ticks = time_axis_ticks(geom.x_max);
        let y_ticks = temp_axis_ticks(geom.y_min, geom.y_max);

        // 1. Dashed interior grid lines at X (time) and Y (temperature) ticks.
        let x_grid: Vec<Pixels> = x_ticks
            .iter()
            .skip(1)
            .filter_map(|t| geom.x_scale.tick(t))
            .map(|x_px| px(x_px - geom.plot_left))
            .collect();
        let y_grid: Vec<Pixels> = y_ticks
            .iter()
            .skip(1)
            .filter_map(|temp| geom.y_scale.tick(temp))
            .map(|y_px| px(y_px - geom.plot_top))
            .collect();

        Grid::new()
            .x(x_grid)
            .y(y_grid)
            .stroke(cx.theme().chart_grid)
            .dash_array(&[px(4.0), px(2.0)])
            .paint(&plot_rect, window);

        // 2. X-axis (roast time) and Y-axis (temperature) lines + tick labels.
        let muted = cx.theme().muted_foreground;
        let x_labels: Vec<AxisText> = x_ticks
            .iter()
            .enumerate()
            .filter_map(|(idx, &secs)| {
                let x_px = geom.x_scale.tick(&secs)?;
                let align = if idx + 1 == x_ticks.len() {
                    TextAlign::Right
                } else {
                    TextAlign::Center
                };
                Some(
                    AxisText::new(format_roast_time(secs), px(x_px - geom.plot_left), muted)
                        .align(align),
                )
            })
            .collect();

        PlotAxis::new()
            .stroke(cx.theme().border)
            .x(px(geom.plot_height()))
            .x_axis(true)
            .x_label(x_labels)
            .y(px(0.0))
            .y_axis(true)
            .paint(&plot_rect, window, cx);

        let y_labels: Vec<Text> = y_ticks
            .into_iter()
            .filter_map(|temp| {
                let y_px = geom.y_scale.tick(&temp)?;
                let label_y = (y_px - TEXT_SIZE * 0.5).max(0.0);
                Some(
                    Text::new(
                        format_temp_tick(temp),
                        point(px(geom.plot_left - TEXT_GAP * 3.0), px(label_y)),
                        muted,
                    )
                    .align(TextAlign::Right),
                )
            })
            .collect();
        PlotLabel::new(y_labels).paint(&bounds, window, cx);

        // 3. Multi-channel temperature curves (ET, BT, Inlet).
        let show_dots = self.samples.len() <= 80;
        let dot_size = if self.samples.len() <= 30 {
            px(6.0)
        } else {
            px(4.5)
        };
        let bleed = px(4.0);
        let clip_mask = ContentMask {
            bounds: Bounds::from_corners(
                plot_rect.origin - point(bleed, bleed),
                point(plot_rect.right() + bleed, plot_rect.bottom() + bleed),
            ),
        };

        let mut prepared_lines: Vec<Line<(f32, f32)>> = Vec::new();
        for channel in KapokChannel::ALL {
            let accent = channel_accent(channel, cx);
            for segment in channel_segments(&self.samples, channel) {
                let projected: Vec<(f32, f32)> = segment
                    .into_iter()
                    .filter_map(|(secs, temp)| {
                        let x = geom.x_scale.tick(&secs)?;
                        let y = geom.y_scale.tick(&temp)?;
                        (x.is_finite() && y.is_finite()).then_some((x, y))
                    })
                    .collect();

                if projected.is_empty() {
                    continue;
                }

                let should_dot = show_dots || projected.len() == 1;
                let mut line = Line::new()
                    .data(projected)
                    .x(|(x, _)| Some(*x))
                    .y(|(_, y)| Some(*y))
                    .stroke(accent)
                    .stroke_width(px(2.0))
                    .curve(Curve::Linear);

                if should_dot {
                    line = line
                        .dot()
                        .dot_size(dot_size)
                        .dot_fill(accent)
                        .dot_stroke(cx.theme().background);
                }

                prepared_lines.push(line);
            }
        }

        if !prepared_lines.is_empty() {
            window.with_content_mask(Some(clip_mask), |window| {
                let caches = PathCaches::for_paint("roast-profile-lines", window, cx);
                caches.update(cx, |caches, _| {
                    for (slot_ix, line) in prepared_lines.iter().enumerate() {
                        line.paint_cached(&bounds, caches.slot(slot_ix), window);
                    }
                });
            });
        }
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _cx: &App,
    ) -> Option<TooltipState> {
        if self.samples.is_empty() {
            return None;
        }
        let geom = PlotGeometry::compute(bounds, self.y_label_gutter, &self.samples)?;
        let px_x = position.x.as_f32();
        let px_y = position.y.as_f32();

        if px_x < geom.plot_left
            || px_x > geom.plot_right
            || px_y < geom.plot_top
            || px_y > geom.plot_bottom
        {
            return None;
        }

        let ratio = ((px_x - geom.plot_left) / geom.plot_width()).clamp(0.0, 1.0) as f64;
        let target_secs = ratio * geom.x_max;

        let (nearest_ix, sample) = self
            .samples
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (a.elapsed_secs - target_secs)
                    .abs()
                    .total_cmp(&(b.elapsed_secs - target_secs).abs())
            })?;

        let sample_x = geom.x_scale.tick(&sample.elapsed_secs)?;
        let dots: Vec<Point<Pixels>> = KapokChannel::ALL
            .into_iter()
            .filter_map(|ch| {
                let temp = sample.reading(ch)?;
                let y = geom.y_scale.tick(&temp)?;
                Some(point(px(sample_x), px(y)))
            })
            .collect();

        Some(TooltipState::new(
            nearest_ix,
            point(px(sample_x), position.y),
            dots,
        ))
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let sample = self.samples.get(state.index)?;
        let geom = PlotGeometry::compute(bounds, self.y_label_gutter, &self.samples)?;

        let dots: Vec<Dot> = KapokChannel::ALL
            .into_iter()
            .filter_map(|ch| {
                let temp = sample.reading(ch)?;
                let x = geom.x_scale.tick(&sample.elapsed_secs)?;
                let y = geom.y_scale.tick(&temp)?;
                let accent = channel_accent(ch, cx);
                Some(
                    Dot::new(point(px(x), px(y)))
                        .size(HOVER_DOT_SIZE)
                        .halo(HOVER_HALO_SIZE)
                        .stroke(cx.theme().background)
                        .fill(accent),
                )
            })
            .collect();

        let mut tooltip = Tooltip::new(cursor, bounds.size)
            .gap(px(10.0))
            .cross_line(
                CrossLine::new(state.cross_line).span(geom.plot_top, geom.plot_height()),
            )
            .dots(dots)
            .title(format!("Roast Time · {}", format_roast_time(sample.elapsed_secs)));

        for ch in KapokChannel::ALL {
            let value_text = match sample.reading(ch) {
                Some(temp) => format!("{temp:.1} °C"),
                None => "--.- °C".to_string(),
            };
            tooltip = tooltip.row(channel_accent(ch, cx), ch.label(), value_text);
        }

        Some(tooltip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn formats_roast_time_mm_ss() {
        assert_eq!(format_roast_time(-5.0), "00:00");
        assert_eq!(format_roast_time(0.0), "00:00");
        assert_eq!(format_roast_time(3.0), "00:03");
        assert_eq!(format_roast_time(59.6), "01:00");
        assert_eq!(format_roast_time(90.0), "01:30");
        assert_eq!(format_roast_time(600.0), "10:00");
        assert_eq!(format_roast_time(754.0), "12:34");
    }

    #[::core::prelude::v1::test]
    fn scales_time_and_temperature_domains_cleanly() {
        assert_eq!(compute_time_axis_max(&[]), 60.0);
        assert_eq!(time_axis_ticks(60.0), [0.0, 15.0, 30.0, 45.0, 60.0]);
        assert_eq!(compute_temp_axis_domain(&[]), (0.0, 300.0));
        assert_eq!(
            temp_axis_ticks(0.0, 300.0),
            vec![0.0, 50.0, 100.0, 150.0, 200.0, 250.0, 300.0]
        );

        let samples = [
            RoastSample {
                elapsed_secs: 0.0,
                et: Some(28.5),
                bt: Some(-12.0),
                inlet: Some(31.0),
            },
            RoastSample {
                elapsed_secs: 150.0,
                et: Some(215.0),
                bt: Some(198.0),
                inlet: Some(312.0),
            },
        ];
        assert_eq!(compute_time_axis_max(&samples), 240.0);
        assert_eq!(compute_temp_axis_domain(&samples), (-50.0, 350.0));
    }

    #[::core::prelude::v1::test]
    fn splits_channel_segments_around_sensor_errors() {
        let samples = [
            RoastSample {
                elapsed_secs: 0.0,
                et: Some(150.0),
                bt: Some(120.0),
                inlet: Some(200.0),
            },
            RoastSample {
                elapsed_secs: 3.0,
                et: Some(160.0),
                bt: Some(130.0),
                inlet: None,
            },
            RoastSample {
                elapsed_secs: 6.0,
                et: Some(170.0),
                bt: Some(140.0),
                inlet: Some(220.0),
            },
        ];

        let et_segments = channel_segments(&samples, KapokChannel::Et);
        assert_eq!(
            et_segments,
            vec![vec![(0.0, 150.0), (3.0, 160.0), (6.0, 170.0)]]
        );

        let inlet_segments = channel_segments(&samples, KapokChannel::Inlet);
        assert_eq!(
            inlet_segments,
            vec![vec![(0.0, 200.0)], vec![(6.0, 220.0)]]
        );
    }

    #[::core::prelude::v1::test]
    fn plot_geometry_maps_roast_time_to_x_and_temperature_to_y() {
        let samples = [
            RoastSample {
                elapsed_secs: 0.0,
                et: Some(0.0),
                bt: Some(150.0),
                inlet: Some(300.0),
            },
            RoastSample {
                elapsed_secs: 30.0,
                et: Some(150.0),
                bt: Some(150.0),
                inlet: Some(300.0),
            },
            RoastSample {
                elapsed_secs: 60.0,
                et: Some(300.0),
                bt: Some(200.0),
                inlet: Some(300.0),
            },
        ];

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(452.0), px(330.0)));
        let geom = PlotGeometry::compute(bounds, 36.0, &samples).expect("valid plot geometry");

        // X-axis increases monotonically from left (t=0s) to right (t=60s).
        let x0 = geom.x_scale.tick(&0.0).unwrap();
        let x30 = geom.x_scale.tick(&30.0).unwrap();
        let x60 = geom.x_scale.tick(&60.0).unwrap();
        assert!((x0 - geom.plot_left).abs() < 1e-3);
        assert!((x30 - (geom.plot_left + geom.plot_width() * 0.5)).abs() < 1e-3);
        assert!((x60 - geom.plot_right).abs() < 1e-3);

        // Y-axis increases upward from bottom (0 °C) to top (300 °C).
        let y0 = geom.y_scale.tick(&0.0).unwrap();
        let y150 = geom.y_scale.tick(&150.0).unwrap();
        let y300 = geom.y_scale.tick(&300.0).unwrap();
        assert!((y0 - geom.plot_bottom).abs() < 1e-3);
        assert!((y150 - (geom.plot_top + geom.plot_height() * 0.5)).abs() < 1e-3);
        assert!((y300 - geom.plot_top).abs() < 1e-3);
    }
}
