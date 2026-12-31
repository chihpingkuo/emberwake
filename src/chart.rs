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

pub(crate) const DEFAULT_X_MIN_MINS: f64 = -1.0;
pub(crate) const DEFAULT_X_MAX_MINS: f64 = 15.0;
pub(crate) const DEFAULT_Y_MIN_C: f64 = 0.0;
pub(crate) const DEFAULT_Y_MAX_C: f64 = 380.0;
pub(crate) const DEFAULT_ROR_MIN_C_PER_MIN: f64 = 0.0;
pub(crate) const DEFAULT_ROR_MAX_C_PER_MIN: f64 = 25.0;

/// Default target Bean Temperature (°C) for automatic `Dry End` detection.
pub(crate) const DEFAULT_DRY_END_TARGET_C: f64 = 150.0;
pub(crate) const MIN_DRY_END_TARGET_C: f64 = 0.1;
pub(crate) const MAX_DRY_END_TARGET_C: f64 = 500.0;

/// Minimum Bean Temperature drop (°C) from the recent local peak to auto-detect `Charge`.
pub(crate) const SUDDEN_BT_DROP_THRESHOLD_C: f64 = 3.0;
/// Lookback time window (seconds) across multiple samples for automatic `Charge` detection.
pub(crate) const AUTO_CHARGE_DROP_WINDOW_SECS: f64 = 10.0;

/// Minimum Bean Temperature drop (°C) from the recent post-`1st Crack` peak to auto-detect `Drop`.
pub(crate) const AUTO_DROP_BT_THRESHOLD_C: f64 = 2.5;
/// Lookback time window (seconds) across multiple samples for automatic `Drop` detection.
pub(crate) const AUTO_DROP_WINDOW_SECS: f64 = 16.0;

/// Maximum time gap (seconds) between two adjacent valid BT samples in a drop sequence
/// before treating the gap as a sensor dropout discontinuity (scales with `poll_interval`).
const MAX_SUDDEN_DROP_STEP_GAP_SECS: f64 = 7.5;

/// Small upward bounce tolerance (°C) while scanning a downward BT drop so `0.1–0.2 °C`
/// thermocouple quantization noise does not split a continuous cooling slope.
const DROP_DESCENT_NOISE_TOLERANCE_C: f64 = 0.3;

/// Canonical roast event name auto-generated when post-Charge Bean Temperature stops declining and starts rising.
pub(crate) const TURNING_POINT_EVENT_NAME: &str = "Turning Point";

const SECS_PER_MIN: f64 = 60.0;
const MIN_X_SPAN_SECS: f64 = 1.0;
const MIN_Y_SPAN_C: f64 = 0.1;
const MIN_ROR_SPAN_C_PER_MIN: f64 = 0.1;

const MIN_Y_AXIS_GUTTER: f32 = 36.0;
const MIN_ROR_AXIS_GUTTER: f32 = 32.0;
const PLOT_TOP_PAD: f32 = 10.0;
const HOVER_DOT_SIZE: Pixels = px(8.0);
const HOVER_HALO_SIZE: Pixels = px(18.0);
const EVENT_DOT_SIZE: f32 = 8.0;

/// Returns the accent color used for the Bean Temperature Rate of Rise (RoR) curve, axis, and readout.
pub(crate) fn ror_accent(cx: &App) -> Hsla {
    cx.theme().magenta
}

/// Returns the accent color used for roast milestone event markers and labels on the chart.
pub(crate) fn event_accent(cx: &App) -> Hsla {
    cx.theme().chart_4
}

/// Returns the theme accent color associated with a coffee roasting phase.
pub(crate) fn phase_accent(phase: RoastPhase, cx: &App) -> Hsla {
    match phase {
        RoastPhase::Dry => cx.theme().success,
        RoastPhase::Maillard => cx.theme().warning,
        RoastPhase::Develop => cx.theme().chart_5,
    }
}

/// The three canonical coffee roasting phases defined by start and end milestone events:
/// - Dry: `[Charge to Dry End]`
/// - Maillard: `[Dry End to 1st Crack]`
/// - Develop: `[1st Crack to Drop]`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoastPhase {
    Dry,
    Maillard,
    Develop,
}

impl RoastPhase {
    pub const ALL: [Self; 3] = [Self::Dry, Self::Maillard, Self::Develop];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dry => "Dry",
            Self::Maillard => "Maillard",
            Self::Develop => "Develop",
        }
    }

    pub const fn start_preset(self) -> RoastEventPreset {
        match self {
            Self::Dry => RoastEventPreset::Charge,
            Self::Maillard => RoastEventPreset::DryEnd,
            Self::Develop => RoastEventPreset::FirstCrack,
        }
    }

    pub const fn end_preset(self) -> RoastEventPreset {
        match self {
            Self::Dry => RoastEventPreset::DryEnd,
            Self::Maillard => RoastEventPreset::FirstCrack,
            Self::Develop => RoastEventPreset::Drop,
        }
    }

    pub const fn card_id(self) -> &'static str {
        match self {
            Self::Dry => "phase-card-dry",
            Self::Maillard => "phase-card-maillard",
            Self::Develop => "phase-card-develop",
        }
    }

    pub const fn name_id(self) -> &'static str {
        match self {
            Self::Dry => "phase-name-dry",
            Self::Maillard => "phase-name-maillard",
            Self::Develop => "phase-name-develop",
        }
    }

    pub const fn time_id(self) -> &'static str {
        match self {
            Self::Dry => "phase-time-dry",
            Self::Maillard => "phase-time-maillard",
            Self::Develop => "phase-time-develop",
        }
    }

    pub const fn pct_id(self) -> &'static str {
        match self {
            Self::Dry => "phase-pct-dry",
            Self::Maillard => "phase-pct-maillard",
            Self::Develop => "phase-pct-develop",
        }
    }

    pub const fn temp_diff_id(self) -> &'static str {
        match self {
            Self::Dry => "phase-temp-dry",
            Self::Maillard => "phase-temp-maillard",
            Self::Develop => "phase-temp-develop",
        }
    }
}

/// Calculated metrics for a single roasting phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RoastPhaseMetrics {
    /// Phase duration in seconds (`end_time_secs - start_time_secs`).
    pub duration_secs: f64,
    /// Phase share of total roast duration (`0.0..=100.0`).
    pub percentage: f64,
    /// Temperature difference (`end_temp_c - start_temp_c`) in °C, when end temperature is known.
    pub temp_diff_c: Option<f64>,
    /// True when the ending event does not exist yet and current roast time/temperature are used.
    pub is_live: bool,
}

/// Finds a marked roasting event matching `preset` (case-insensitive, trimmed).
pub(crate) fn find_preset_event(
    events: &[RoastEvent],
    preset: RoastEventPreset,
) -> Option<&RoastEvent> {
    let target = preset.label();
    events
        .iter()
        .find(|ev| {
            ev.name.trim().eq_ignore_ascii_case(target)
                && ev.time_secs.is_finite()
                && ev.temperature_c.is_finite()
        })
}

/// Finds a marked `'Turning Point'` roasting event (case-insensitive, trimmed).
pub(crate) fn find_turning_point_event(events: &[RoastEvent]) -> Option<&RoastEvent> {
    events.iter().find(|ev| {
        ev.name
            .trim()
            .eq_ignore_ascii_case(TURNING_POINT_EVENT_NAME)
            && ev.time_secs.is_finite()
            && ev.temperature_c.is_finite()
    })
}

/// Computes `[Dry, Maillard, Develop]` phase metrics from marked events, falling back to
/// `current_time_secs` and `current_temp_c` whenever a started phase's ending event does not exist yet.
pub(crate) fn compute_roast_phases(
    events: &[RoastEvent],
    current_time_secs: f64,
    current_temp_c: Option<f64>,
) -> [Option<RoastPhaseMetrics>; 3] {
    #[derive(Clone, Copy)]
    struct RawPhaseSpan {
        start_secs: f64,
        end_secs: f64,
        temp_diff_c: Option<f64>,
        is_live: bool,
    }

    let valid_current_time = current_time_secs.is_finite().then_some(current_time_secs);
    let valid_current_temp = current_temp_c.filter(|v| v.is_finite());

    let raw_spans: [Option<RawPhaseSpan>; 3] = RoastPhase::ALL.map(|phase| {
        let start = find_preset_event(events, phase.start_preset())?;
        if let Some(end) = find_preset_event(events, phase.end_preset()) {
            if end.time_secs < start.time_secs {
                return None;
            }
            Some(RawPhaseSpan {
                start_secs: start.time_secs,
                end_secs: end.time_secs,
                temp_diff_c: Some(end.temperature_c - start.temperature_c),
                is_live: false,
            })
        } else {
            let end_secs = valid_current_time?;
            if end_secs < start.time_secs {
                return None;
            }
            Some(RawPhaseSpan {
                start_secs: start.time_secs,
                end_secs,
                temp_diff_c: valid_current_temp.map(|temp| temp - start.temperature_c),
                is_live: true,
            })
        }
    });

    let Some(earliest_start) = raw_spans
        .iter()
        .flatten()
        .map(|s| s.start_secs)
        .reduce(f64::min)
    else {
        return [None, None, None];
    };
    let latest_end = raw_spans
        .iter()
        .flatten()
        .map(|s| s.end_secs)
        .reduce(f64::max)
        .unwrap_or(earliest_start);

    let roast_start_secs = find_preset_event(events, RoastEventPreset::Charge)
        .map_or_else(|| 0.0_f64.min(earliest_start), |ev| ev.time_secs);
    let roast_end_secs = match find_preset_event(events, RoastEventPreset::Drop) {
        Some(drop_ev) => drop_ev.time_secs.max(latest_end),
        None => valid_current_time.map_or(latest_end, |now| now.max(latest_end)),
    };
    let total_roast_secs = (roast_end_secs - roast_start_secs).max(0.0);

    raw_spans.map(|opt_span| {
        let span = opt_span?;
        let duration_secs = (span.end_secs - span.start_secs).max(0.0);
        let percentage = if total_roast_secs > 0.0 {
            ((duration_secs / total_roast_secs) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        Some(RoastPhaseMetrics {
            duration_secs,
            percentage,
            temp_diff_c: span.temp_diff_c,
            is_live: span.is_live,
        })
    })
}

/// Formats a phase's duration as `MM:SS` or `--:--` when the phase has not started.
pub(crate) fn format_phase_time(metrics: Option<&RoastPhaseMetrics>) -> String {
    match metrics {
        Some(m) => format_roast_time(m.duration_secs),
        None => "--:--".to_string(),
    }
}

/// Formats a phase's percentage of total roast time as `XX.X%` or `--.-%` when inactive.
pub(crate) fn format_phase_percentage(metrics: Option<&RoastPhaseMetrics>) -> String {
    match metrics {
        Some(m) if m.percentage.is_finite() => {
            let normalized = if m.percentage.abs() < 0.05 {
                0.0
            } else {
                m.percentage
            };
            format!("{normalized:.1}%")
        }
        _ => "--.-%".to_string(),
    }
}

/// Formats a phase's signed temperature difference (`+44.4 °C`, `-22.6 °C`, `0.0 °C`, or `--.- °C`).
pub(crate) fn format_phase_temp_diff(metrics: Option<&RoastPhaseMetrics>) -> String {
    match metrics.and_then(|m| m.temp_diff_c) {
        Some(diff) if diff.is_finite() => {
            let rounded = (diff * 10.0).round() / 10.0;
            if rounded > 0.0 {
                format!("+{rounded:.1} °C")
            } else if rounded < 0.0 {
                format!("{rounded:.1} °C")
            } else {
                "0.0 °C".to_string()
            }
        }
        _ => "--.- °C".to_string(),
    }
}

/// Standard coffee roasting milestone buttons arranged along the bottom event bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoastEventPreset {
    Charge,
    DryEnd,
    FirstCrack,
    FirstCrackEnd,
    SecondCrack,
    SecondCrackEnd,
    Drop,
}

impl RoastEventPreset {
    pub const ALL: [Self; 7] = [
        Self::Charge,
        Self::DryEnd,
        Self::FirstCrack,
        Self::FirstCrackEnd,
        Self::SecondCrack,
        Self::SecondCrackEnd,
        Self::Drop,
    ];

    pub const fn button_id(self) -> &'static str {
        match self {
            Self::Charge => "event-btn-charge",
            Self::DryEnd => "event-btn-dry-end",
            Self::FirstCrack => "event-btn-1st-crack",
            Self::FirstCrackEnd => "event-btn-1st-crack-end",
            Self::SecondCrack => "event-btn-2nd-crack",
            Self::SecondCrackEnd => "event-btn-2nd-crack-end",
            Self::Drop => "event-btn-drop",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Charge => "Charge",
            Self::DryEnd => "Dry End",
            Self::FirstCrack => "1st Crack",
            Self::FirstCrackEnd => "1st Crack End",
            Self::SecondCrack => "2nd Crack",
            Self::SecondCrackEnd => "2nd Crack End",
            Self::Drop => "Drop",
        }
    }
}

/// A marked coffee roasting event with `(name, time, temperature)`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RoastEvent {
    pub name: String,
    /// Roast time in seconds (`MM:SS`, may be negative for pre-charge events).
    pub time_secs: f64,
    /// Event temperature in °C.
    pub temperature_c: f64,
}

impl RoastEvent {
    pub(crate) fn new(name: impl Into<String>, time_secs: f64, temperature_c: f64) -> Self {
        Self {
            name: name.into(),
            time_secs,
            temperature_c,
        }
    }

    pub(crate) fn chart_label(&self) -> SharedString {
        format!(
            "{} · {} · {:.1}°C",
            self.name,
            format_roast_time(self.time_secs),
            self.temperature_c
        )
        .into()
    }
}

/// Scans post-`Charge` Bean Temperature samples and returns `(time_secs, min_bt_c)` once Bean
/// Temperature has declined after `charge_event` and then stopped declining and started rising.
pub(crate) fn detect_turning_point(
    samples: &[RoastSample],
    charge_event: &RoastEvent,
) -> Option<(f64, f64)> {
    if !charge_event.time_secs.is_finite() || !charge_event.temperature_c.is_finite() {
        return None;
    }

    let mut ref_bt = charge_event.temperature_c;
    let mut has_declined = false;
    let mut min_point: Option<(f64, f64)> = None;

    for sample in samples {
        if !sample.elapsed_secs.is_finite() || sample.elapsed_secs < charge_event.time_secs {
            continue;
        }
        let Some(bt) = sample.bt.filter(|v| v.is_finite()) else {
            continue;
        };

        if (sample.elapsed_secs - charge_event.time_secs).abs() < 1e-9 {
            ref_bt = bt;
            continue;
        }

        if !has_declined {
            if bt < ref_bt {
                has_declined = true;
                min_point = Some((sample.elapsed_secs, bt));
            } else {
                ref_bt = bt;
            }
        } else if let Some((min_secs, min_bt)) = min_point {
            if bt < min_bt {
                min_point = Some((sample.elapsed_secs, bt));
            } else if bt > min_bt {
                return Some((min_secs, min_bt));
            }
        }
    }

    None
}

/// Pre-drop Bean Temperature peak identified by [`detect_sudden_bt_drop`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SuddenBtDrop {
    pub peak_time_secs: f64,
    pub peak_bt_c: f64,
}

/// Detects a sudden Bean Temperature drop ending at the latest sample in `samples`,
/// accumulating temperature loss across multiple consecutive samples within `base_window_secs`
/// (scaled up for long `poll_interval_secs`) so detection works reliably at `2s`, `1s`, `0.5s`,
/// `3s`, and custom polling intervals even when each individual sample step drops by `< 3.0 °C`.
///
/// When `after_event` is provided (e.g. `1st Crack` for `Drop` detection), only temperature
/// drops occurring at or after `after_event.time_secs` are considered, returning the exact
/// pre-drop local peak `(peak_time_secs, peak_bt_c)` where the discharge descent began.
pub(crate) fn detect_sudden_bt_drop(
    samples: &[RoastSample],
    poll_interval_secs: f64,
    base_window_secs: f64,
    threshold_c: f64,
    after_event: Option<&RoastEvent>,
) -> Option<SuddenBtDrop> {
    let (curr_idx, curr_sample) = samples.iter().enumerate().next_back()?;
    let curr_time_secs = curr_sample.elapsed_secs;
    let curr_bt = curr_sample.bt.filter(|v| v.is_finite())?;
    if !curr_time_secs.is_finite() {
        return None;
    }

    if let Some(ev) = after_event
        && (!ev.time_secs.is_finite()
            || !ev.temperature_c.is_finite()
            || curr_time_secs <= ev.time_secs)
    {
        return None;
    }

    let step_poll_secs = if poll_interval_secs.is_finite() && poll_interval_secs > 0.0 {
        poll_interval_secs
    } else {
        2.0
    };
    let max_window_secs = base_window_secs.max(step_poll_secs * 2.5);
    let max_step_gap_secs = MAX_SUDDEN_DROP_STEP_GAP_SECS.max(step_poll_secs * 2.5);

    let mut saw_immediate_prev = false;
    let mut peak: Option<(f64, f64)> = None;
    let mut next_later_time = curr_time_secs;

    for sample in samples[..curr_idx].iter().rev() {
        if !sample.elapsed_secs.is_finite() {
            continue;
        }
        let Some(bt) = sample.bt.filter(|v| v.is_finite()) else {
            continue;
        };
        let t = sample.elapsed_secs;
        if t >= next_later_time {
            continue;
        }
        if next_later_time - t > max_step_gap_secs || curr_time_secs - t > max_window_secs {
            break;
        }
        if let Some(ev) = after_event
            && t < ev.time_secs
        {
            break;
        }

        if !saw_immediate_prev {
            if curr_bt >= bt {
                return None;
            }
            saw_immediate_prev = true;
            peak = Some((t, bt));
        } else if let Some((_, peak_bt)) = peak {
            // Stop walking backward once we cross onto an earlier rising slope where BT was
            // more than quantization noise below the peak already found.
            if bt + DROP_DESCENT_NOISE_TOLERANCE_C < peak_bt {
                break;
            }
            if bt > peak_bt {
                peak = Some((t, bt));
            }
        }

        next_later_time = t;
    }

    // If `after_event` (e.g. `1st Crack`) was marked between polls within the active window,
    // allow the event itself to serve as the start-of-drop anchor without counting any drop
    // prior to `after_event`.
    if let Some(ev) = after_event
        && ev.time_secs < next_later_time
        && next_later_time - ev.time_secs <= max_step_gap_secs
        && curr_time_secs - ev.time_secs <= max_window_secs
    {
        if !saw_immediate_prev {
            if curr_bt < ev.temperature_c {
                peak = Some((ev.time_secs, ev.temperature_c));
            }
        } else if let Some((_, peak_bt)) = peak
            && ev.temperature_c + DROP_DESCENT_NOISE_TOLERANCE_C >= peak_bt
            && ev.temperature_c > peak_bt
        {
            peak = Some((ev.time_secs, ev.temperature_c));
        }
    }

    let (peak_time_secs, peak_bt_c) = peak?;
    ((peak_bt_c - curr_bt) >= threshold_c).then_some(SuddenBtDrop {
        peak_time_secs,
        peak_bt_c,
    })
}

/// User-configurable X-axis (roast time in minutes), left Y-axis (temperature in °C),
/// and right Y-axis (Rate of Rise in °C/min) ranges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChartAxisConfig {
    pub x_min_mins: f64,
    pub x_max_mins: f64,
    pub y_min_c: f64,
    pub y_max_c: f64,
    pub ror_min_c_per_min: f64,
    pub ror_max_c_per_min: f64,
}

impl Default for ChartAxisConfig {
    fn default() -> Self {
        Self {
            x_min_mins: DEFAULT_X_MIN_MINS,
            x_max_mins: DEFAULT_X_MAX_MINS,
            y_min_c: DEFAULT_Y_MIN_C,
            y_max_c: DEFAULT_Y_MAX_C,
            ror_min_c_per_min: DEFAULT_ROR_MIN_C_PER_MIN,
            ror_max_c_per_min: DEFAULT_ROR_MAX_C_PER_MIN,
        }
    }
}

impl ChartAxisConfig {
    pub(crate) fn from_inputs(
        x_min_str: &str,
        x_max_str: &str,
        y_min_str: &str,
        y_max_str: &str,
        ror_min_str: &str,
        ror_max_str: &str,
    ) -> Result<Self, String> {
        let parse_finite = |raw: &str, label: &str| -> Result<f64, String> {
            raw.trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("Enter a valid number for {label}."))
        };

        let candidate = Self {
            x_min_mins: parse_finite(x_min_str, "X-axis minimum (minutes)")?,
            x_max_mins: parse_finite(x_max_str, "X-axis maximum (minutes)")?,
            y_min_c: parse_finite(y_min_str, "Y-axis minimum (°C)")?,
            y_max_c: parse_finite(y_max_str, "Y-axis maximum (°C)")?,
            ror_min_c_per_min: parse_finite(ror_min_str, "RoR axis minimum (°C/min)")?,
            ror_max_c_per_min: parse_finite(ror_max_str, "RoR axis maximum (°C/min)")?,
        };
        candidate.validate()
    }

    pub(crate) fn validate(self) -> Result<Self, String> {
        let x_min_secs = self.x_min_mins * SECS_PER_MIN;
        let x_max_secs = self.x_max_mins * SECS_PER_MIN;
        if !self.x_min_mins.is_finite()
            || !self.x_max_mins.is_finite()
            || !x_min_secs.is_finite()
            || !x_max_secs.is_finite()
        {
            return Err("X-axis range must be finite.".to_string());
        }
        if self.x_max_mins <= self.x_min_mins {
            return Err("X-axis minimum must be less than maximum.".to_string());
        }
        if (x_max_secs - x_min_secs) < MIN_X_SPAN_SECS {
            return Err("X-axis span must be at least 1 second.".to_string());
        }

        if !self.y_min_c.is_finite() || !self.y_max_c.is_finite() {
            return Err("Y-axis range must be finite.".to_string());
        }
        if self.y_max_c <= self.y_min_c {
            return Err("Y-axis minimum must be less than maximum.".to_string());
        }
        if (self.y_max_c - self.y_min_c) < MIN_Y_SPAN_C {
            return Err("Y-axis span must be at least 0.1 °C.".to_string());
        }

        if !self.ror_min_c_per_min.is_finite() || !self.ror_max_c_per_min.is_finite() {
            return Err("RoR axis range must be finite.".to_string());
        }
        if self.ror_max_c_per_min <= self.ror_min_c_per_min {
            return Err("RoR axis minimum must be less than maximum.".to_string());
        }
        if (self.ror_max_c_per_min - self.ror_min_c_per_min) < MIN_ROR_SPAN_C_PER_MIN {
            return Err("RoR axis span must be at least 0.1 °C/min.".to_string());
        }

        Ok(self)
    }

    pub(crate) fn x_domain_secs(self) -> (f64, f64) {
        if self.validate().is_ok() {
            (
                self.x_min_mins * SECS_PER_MIN,
                self.x_max_mins * SECS_PER_MIN,
            )
        } else {
            (
                DEFAULT_X_MIN_MINS * SECS_PER_MIN,
                DEFAULT_X_MAX_MINS * SECS_PER_MIN,
            )
        }
    }

    pub(crate) fn y_domain_c(self) -> (f64, f64) {
        if self.validate().is_ok() {
            (self.y_min_c, self.y_max_c)
        } else {
            (DEFAULT_Y_MIN_C, DEFAULT_Y_MAX_C)
        }
    }

    pub(crate) fn ror_domain_c_per_min(self) -> (f64, f64) {
        if self.validate().is_ok() {
            (self.ror_min_c_per_min, self.ror_max_c_per_min)
        } else {
            (DEFAULT_ROR_MIN_C_PER_MIN, DEFAULT_ROR_MAX_C_PER_MIN)
        }
    }

    pub(crate) fn summary_text(self) -> String {
        format!(
            "X: {} to {} min · Y: {} to {} °C · RoR: {} to {} °C/min",
            format_minutes_value(self.x_min_mins),
            format_minutes_value(self.x_max_mins),
            format_temp_value(self.y_min_c),
            format_temp_value(self.y_max_c),
            format_temp_value(self.ror_min_c_per_min),
            format_temp_value(self.ror_max_c_per_min),
        )
    }
}

/// User-configurable automatic phase milestone event detection settings (`Config -> Phases...`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PhasesConfig {
    pub auto_charge: bool,
    pub auto_dry_end: bool,
    pub dry_end_temp_c: f64,
    pub auto_drop: bool,
}

impl Default for PhasesConfig {
    fn default() -> Self {
        Self {
            auto_charge: true,
            auto_dry_end: true,
            dry_end_temp_c: DEFAULT_DRY_END_TARGET_C,
            auto_drop: true,
        }
    }
}

impl PhasesConfig {
    pub(crate) fn from_inputs(
        auto_charge: bool,
        auto_dry_end: bool,
        dry_end_temp_str: &str,
        auto_drop: bool,
    ) -> Result<Self, String> {
        let dry_end_temp_c = dry_end_temp_str
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| "Enter a valid number for target Dry End temperature (°C).".to_string())?;

        if !(MIN_DRY_END_TARGET_C..=MAX_DRY_END_TARGET_C).contains(&dry_end_temp_c) {
            return Err(format!(
                "Target Dry End temperature must be between {} and {} °C.",
                format_temp_value(MIN_DRY_END_TARGET_C),
                format_temp_value(MAX_DRY_END_TARGET_C),
            ));
        }

        Ok(Self {
            auto_charge,
            auto_dry_end,
            dry_end_temp_c,
            auto_drop,
        })
    }
}

/// Formats a minutes value cleanly for inputs and summaries (e.g. `-1.0`, `15.0`, `2.25`).
pub(crate) fn format_minutes_value(mins: f64) -> String {
    let normalized = if mins.abs() < 1e-9 { 0.0 } else { mins };
    if ((normalized * 10.0) - (normalized * 10.0).round()).abs() < 1e-6 {
        format!("{normalized:.1}")
    } else {
        let formatted = format!("{normalized:.2}");
        formatted.trim_end_matches('0').to_string()
    }
}

/// Formats a temperature bound cleanly for inputs and summaries (e.g. `0`, `300`, `225.5`).
pub(crate) fn format_temp_value(temp_c: f64) -> String {
    let normalized = if temp_c.abs() < 1e-9 { 0.0 } else { temp_c };
    if (normalized - normalized.round()).abs() < 1e-6 {
        format!("{normalized:.0}")
    } else {
        format!("{normalized:.1}")
    }
}

/// A single timestamped 3-channel temperature sample recorded during a roast.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RoastSample {
    /// Elapsed roast time in seconds since "Start" was clicked (`0.0`, `3.0`, `6.0`, ...).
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

/// Formats roast seconds (including negative pre-charge seconds) as `MM:SS` or `-MM:SS`.
pub(crate) fn format_roast_time(seconds: f64) -> String {
    if !seconds.is_finite() {
        return "00:00".to_string();
    }
    let rounded = seconds.round() as i64;
    let abs_secs = rounded.unsigned_abs();
    let mins = abs_secs / 60;
    let secs = abs_secs % 60;
    if rounded < 0 {
        format!("-{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Parses a user-entered event time string in `MM:SS` / `-MM:SS` (e.g. `01:30`, `-00:15`, `9:05.5`)
/// or plain numeric seconds (e.g. `90`, `-15`, `105.5`) into finite seconds.
pub(crate) fn parse_roast_time_input(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("enter a valid time (MM:SS or seconds).".to_string());
    }

    if let Some((mins_part, secs_part)) = trimmed.split_once(':') {
        if secs_part.contains(':') {
            return Err("enter a valid time (MM:SS or seconds).".to_string());
        }
        let mins_trimmed = mins_part.trim();
        let (sign, mins_digits) = if let Some(rest) = mins_trimmed.strip_prefix('-') {
            (-1.0, rest)
        } else if let Some(rest) = mins_trimmed.strip_prefix('+') {
            (1.0, rest)
        } else {
            (1.0, mins_trimmed)
        };

        if mins_digits.is_empty() || !mins_digits.chars().all(|c| c.is_ascii_digit()) {
            return Err("enter a valid time (MM:SS or seconds).".to_string());
        }
        let mins: f64 = mins_digits
            .parse::<u64>()
            .map(|v| v as f64)
            .map_err(|_| "enter a valid time (MM:SS or seconds).".to_string())?;

        let secs_trimmed = secs_part.trim();
        if secs_trimmed.is_empty()
            || secs_trimmed.starts_with('-')
            || secs_trimmed.starts_with('+')
        {
            return Err("enter a valid time (MM:SS or seconds).".to_string());
        }
        let secs: f64 = secs_trimmed
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| "enter a valid time (MM:SS or seconds).".to_string())?;
        if secs >= SECS_PER_MIN {
            return Err("seconds in MM:SS must be less than 60.".to_string());
        }

        let total = sign * (mins * SECS_PER_MIN + secs);
        if !total.is_finite() {
            return Err("time must be finite.".to_string());
        }
        Ok(if total.abs() < 1e-9 { 0.0 } else { total })
    } else {
        let secs = trimmed
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| "enter a valid time (MM:SS or seconds).".to_string())?;
        Ok(if secs.abs() < 1e-9 { 0.0 } else { secs })
    }
}

/// Formats an event temperature value for input fields (`185.0`, `196.5`).
pub(crate) fn format_event_temp_value(temp_c: f64) -> String {
    let normalized = if !temp_c.is_finite() || temp_c.abs() < 1e-9 {
        0.0
    } else {
        temp_c
    };
    format!("{normalized:.1}")
}

/// Formats a temperature tick on the Y-axis.
pub(crate) fn format_temp_tick(temp_c: f64) -> SharedString {
    let normalized = if temp_c.abs() < 1e-9 { 0.0 } else { temp_c };
    if (normalized - normalized.round()).abs() < 1e-6 {
        format!("{normalized:.0}°").into()
    } else if ((normalized * 10.0) - (normalized * 10.0).round()).abs() < 1e-6 {
        format!("{normalized:.1}°").into()
    } else {
        format!("{normalized:.2}°").into()
    }
}

/// Formats a Rate of Rise (`°C/min`) tick on the secondary right Y-axis.
pub(crate) fn format_ror_tick(ror_c_per_min: f64) -> SharedString {
    let normalized = if ror_c_per_min.abs() < 1e-9 {
        0.0
    } else {
        ror_c_per_min
    };
    if (normalized - normalized.round()).abs() < 1e-6 {
        format!("{normalized:.0}").into()
    } else if ((normalized * 10.0) - (normalized * 10.0).round()).abs() < 1e-6 {
        format!("{normalized:.1}").into()
    } else {
        format!("{normalized:.2}").into()
    }
}

/// Formats a Bean Temperature Rate of Rise (`°C/min`) value for live display and tooltips.
pub(crate) fn format_ror(ror_c_per_min: Option<f64>) -> String {
    match ror_c_per_min {
        Some(ror) if ror.is_finite() => {
            let rounded = (ror * 10.0).round() / 10.0;
            let normalized = if rounded.abs() < 1e-9 { 0.0 } else { rounded };
            format!("{normalized:.1} °C/min")
        }
        _ => "--.- °C/min".to_string(),
    }
}

/// Computes Bean Temperature Rate of Rise (`°C/min`) between two consecutive finite BT readings
/// separated by `dt_secs > 0.0`.
#[cfg(test)]
pub(crate) fn compute_bt_ror_c_per_min(
    prev_bt_c: f64,
    curr_bt_c: f64,
    dt_secs: f64,
) -> Option<f64> {
    if !prev_bt_c.is_finite()
        || !curr_bt_c.is_finite()
        || !dt_secs.is_finite()
        || dt_secs <= 0.0
    {
        return None;
    }
    let rate = ((curr_bt_c - prev_bt_c) / dt_secs) * SECS_PER_MIN;
    rate.is_finite()
        .then_some(if rate.abs() < 1e-9 { 0.0 } else { rate })
}

/// Computes the Bean Temperature Rate of Rise (`°C/min`) at `samples[index]` using the immediately
/// preceding sample `samples[index - 1]`. Returns `None` at index `0` or across BT sensor dropouts.
#[cfg(test)]
pub(crate) fn sample_bt_ror_at(samples: &[RoastSample], index: usize) -> Option<f64> {
    if index == 0 || index >= samples.len() {
        return None;
    }
    let prev = &samples[index - 1];
    let curr = &samples[index];
    if !prev.elapsed_secs.is_finite() || !curr.elapsed_secs.is_finite() {
        return None;
    }
    compute_bt_ror_c_per_min(prev.bt?, curr.bt?, curr.elapsed_secs - prev.elapsed_secs)
}

/// Computes per-sample Bean Temperature Rate of Rise (`°C/min`) aligned 1:1 with `samples`.
#[cfg(test)]
pub(crate) fn sample_bt_ror_values(samples: &[RoastSample]) -> Vec<Option<f64>> {
    (0..samples.len())
        .map(|ix| sample_bt_ror_at(samples, ix))
        .collect()
}

/// Returns the Bean Temperature Rate of Rise (`°C/min`) at the most recent recorded sample,
/// or `None` when fewer than 2 contiguous valid BT samples exist at the tail.
#[cfg(test)]
pub(crate) fn latest_bt_ror(samples: &[RoastSample]) -> Option<f64> {
    samples
        .len()
        .checked_sub(1)
        .and_then(|last_ix| sample_bt_ror_at(samples, last_ix))
}

/// Clean round X-axis tick values (in seconds) across `x_min_secs..=x_max_secs`.
pub(crate) fn time_axis_ticks(x_min_secs: f64, x_max_secs: f64) -> Vec<f64> {
    if !x_min_secs.is_finite() || !x_max_secs.is_finite() || x_max_secs <= x_min_secs {
        return vec![0.0, 180.0, 360.0, 540.0, 720.0, 900.0];
    }
    let span = x_max_secs - x_min_secs;
    const NICE_TIME_STEPS: [f64; 14] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 180.0, 300.0, 600.0, 900.0, 1800.0, 3600.0,
    ];
    let step = NICE_TIME_STEPS
        .into_iter()
        .find(|&s| span / s <= 6.0)
        .unwrap_or_else(|| ((span / 5.0) / 3600.0).ceil().max(1.0) * 3600.0);

    let first_idx = ((x_min_secs - 1e-9) / step).ceil() as i64;
    let last_idx = ((x_max_secs + 1e-9) / step).floor() as i64;

    let ticks: Vec<f64> = (first_idx..=last_idx)
        .map(|i| {
            let v = i as f64 * step;
            if v.abs() < 1e-9 { 0.0 } else { v }
        })
        .collect();

    if ticks.len() >= 2 {
        ticks
    } else {
        vec![x_min_secs, (x_min_secs + x_max_secs) * 0.5, x_max_secs]
    }
}

/// Selects a clean Y-axis temperature tick step across `y_min..=y_max`.
fn temp_axis_step(y_min: f64, y_max: f64) -> f64 {
    let span = (y_max - y_min).abs().max(MIN_Y_SPAN_C);
    const NICE_TEMP_STEPS: [f64; 13] = [
        0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0,
    ];
    NICE_TEMP_STEPS
        .into_iter()
        .find(|&s| span / s <= 7.0)
        .unwrap_or_else(|| ((span / 6.0) / 1000.0).ceil().max(1.0) * 1000.0)
}

/// Clean round Y-axis temperature tick values from `y_min` to `y_max`.
pub(crate) fn temp_axis_ticks(y_min: f64, y_max: f64) -> Vec<f64> {
    if !y_min.is_finite() || !y_max.is_finite() || y_max <= y_min {
        return vec![0.0, 50.0, 100.0, 150.0, 200.0, 250.0, 300.0];
    }
    let step = temp_axis_step(y_min, y_max);
    let first_idx = ((y_min - 1e-9) / step).ceil() as i64;
    let last_idx = ((y_max + 1e-9) / step).floor() as i64;

    let ticks: Vec<f64> = (first_idx..=last_idx)
        .map(|i| {
            let v = i as f64 * step;
            if v.abs() < 1e-9 { 0.0 } else { v }
        })
        .collect();

    if ticks.len() >= 2 {
        ticks
    } else {
        vec![y_min, (y_min + y_max) * 0.5, y_max]
    }
}

/// Clean round secondary right Y-axis RoR tick values (`°C/min`) from `ror_min` to `ror_max`.
pub(crate) fn ror_axis_ticks(ror_min: f64, ror_max: f64) -> Vec<f64> {
    if !ror_min.is_finite() || !ror_max.is_finite() || ror_max <= ror_min {
        return vec![0.0, 5.0, 10.0, 15.0, 20.0, 25.0];
    }
    temp_axis_ticks(ror_min, ror_max)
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

/// Splits Bean Temperature Rate of Rise (`°C/min`) points into contiguous `(elapsed_secs, ror)`
/// segments so BT sensor dropouts leave an honest gap instead of interpolating across missing data.
#[cfg(test)]
pub(crate) fn bt_ror_segments(samples: &[RoastSample]) -> Vec<Vec<(f64, f64)>> {
    let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();

    for (ix, sample) in samples.iter().enumerate() {
        if let Some(ror) = sample_bt_ror_at(samples, ix) {
            current.push((sample.elapsed_secs, ror));
        } else if !current.is_empty() {
            segments.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        segments.push(current);
    }

    segments
}

const ROR_CAUSAL_OLS_SIGMA_SECS: f64 = 18.0;
const ROR_CAUSAL_OLS_WINDOW_SECS: f64 = 54.0;
const ROR_CAUSAL_EMA_TAU_SECS: f64 = 12.0;

/// Computes the causal half-Gaussian weighted least-squares (WLS) slope (`°C/min`) at the last
/// point of `bt_history` (`&(secs, bt_c)` sorted in strictly increasing time), looking back up
/// to `ROR_CAUSAL_OLS_WINDOW_SECS` (`54s`, `sigma = 18s`).
fn causal_wls_bt_slope_c_per_min(bt_history: &[(f64, f64)]) -> Option<f64> {
    if bt_history.len() < 2 {
        return None;
    }
    let &(target_secs, _) = bt_history.last()?;
    if !target_secs.is_finite() {
        return None;
    }

    let inv_two_sigma_sq = 0.5 / (ROR_CAUSAL_OLS_SIGMA_SECS * ROR_CAUSAL_OLS_SIGMA_SECS);
    let mut s0 = 0.0;
    let mut s1 = 0.0;
    let mut s2 = 0.0;
    let mut y0 = 0.0;
    let mut y1 = 0.0;

    for &(past_secs, past_bt) in bt_history.iter().rev() {
        let age_secs = target_secs - past_secs;
        if !age_secs.is_finite() || !past_bt.is_finite() || age_secs < 0.0 {
            continue;
        }
        if age_secs > ROR_CAUSAL_OLS_WINDOW_SECS {
            break;
        }
        let dt = -age_secs;
        let w = (-age_secs * age_secs * inv_two_sigma_sq).exp();
        s0 += w;
        s1 += w * dt;
        s2 += w * dt * dt;
        y0 += w * past_bt;
        y1 += w * dt * past_bt;
    }

    if s0 <= 0.0 {
        return None;
    }
    let mean_dt = s1 / s0;
    let mean_bt = y0 / s0;
    let var_dt = s2 - s1 * mean_dt;
    if !var_dt.is_finite() || var_dt <= 1e-12 {
        return None;
    }
    let cov_dt_bt = y1 - mean_bt * s1;
    let ols_ror = (cov_dt_bt / var_dt) * SECS_PER_MIN;
    ols_ror.is_finite().then_some(ols_ror)
}

/// Advances a causal time-aware Exponential Moving Average (`tau = 12s`) with a new `ols_ror`
/// sample at `target_secs`, returning the normalized smoothed RoR (`°C/min`).
fn advance_causal_ror_ema(
    ema_state: &mut Option<(f64, f64)>,
    target_secs: f64,
    ols_ror: f64,
) -> f64 {
    let smoothed = match *ema_state {
        None => {
            *ema_state = Some((target_secs, ols_ror));
            ols_ror
        }
        Some((prev_secs, prev_ema)) => {
            let step_secs = (target_secs - prev_secs).max(0.0);
            let alpha = if step_secs > 0.0 {
                (1.0 - (-step_secs / ROR_CAUSAL_EMA_TAU_SECS).exp()).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let next_ema = prev_ema + alpha * (ols_ror - prev_ema);
            *ema_state = Some((target_secs, next_ema));
            next_ema
        }
    };
    if smoothed.abs() < 1e-9 { 0.0 } else { smoothed }
}

/// Computes a causally smoothed `(elapsed_secs, ror_c_per_min)` curve segment from contiguous
/// Bean Temperature readings `(elapsed_secs, bt_c)`:
/// 1. Causal half-Gaussian weighted least-squares (WLS) linear regression of `BT(t)` over past
///    samples (`0 <= t_i - t_j <= 54s`, `sigma = 18s`).
/// 2. Causal time-aware Exponential Moving Average (`tau = 12s`) over the WLS slopes.
///
/// When `emit_after_secs` is `Some(tp_secs)`, output points are emitted strictly for
/// `elapsed_secs > tp_secs`.
fn causal_smooth_bt_segment(
    bt_points: &[(f64, f64)],
    emit_after_secs: Option<f64>,
) -> Vec<(f64, f64)> {
    if bt_points.len() < 2 {
        return Vec::new();
    }

    let mut plotted = Vec::with_capacity(bt_points.len().saturating_sub(1));
    let mut ema_state: Option<(f64, f64)> = None;

    for ix in 1..bt_points.len() {
        let (target_secs, _) = bt_points[ix];
        if emit_after_secs.is_some_and(|min_secs| target_secs <= min_secs) {
            continue;
        }
        let Some(ols_ror) = causal_wls_bt_slope_c_per_min(&bt_points[..=ix]) else {
            continue;
        };
        let normalized = advance_causal_ror_ema(&mut ema_state, target_secs, ols_ror);
        plotted.push((target_secs, normalized));
    }

    plotted
}

fn trim_bt_segment_from_tp(
    bt_seg: Vec<(f64, f64)>,
    tp_time_secs: f64,
    tp_temp_c: f64,
) -> Vec<(f64, f64)> {
    let started_at_or_before_tp = bt_seg
        .first()
        .is_some_and(|&(secs, _)| secs <= tp_time_secs + 1e-9);

    let mut post_tp_bt: Vec<(f64, f64)> = Vec::new();
    for (secs, bt) in bt_seg {
        if secs < tp_time_secs - 1e-9 {
            continue;
        }
        if post_tp_bt
            .last()
            .is_none_or(|&(prev_secs, _)| secs > prev_secs)
        {
            post_tp_bt.push((secs, bt));
        }
    }

    if started_at_or_before_tp
        && let Some(&(first_secs, _)) = post_tp_bt.first()
        && first_secs > tp_time_secs + 1e-9
    {
        post_tp_bt.insert(0, (tp_time_secs, tp_temp_c));
    }

    post_tp_bt
}

/// Returns the causally smoothed Bean Temperature RoR (`°C/min`) segments to draw on the chart:
/// empty until a `'Turning Point'` event exists, and restricted strictly to samples after
/// `'Turning Point'` (`elapsed_secs > tp.time_secs`) using only post-TP Bean Temperature history.
pub(crate) fn chart_bt_ror_segments(
    samples: &[RoastSample],
    events: &[RoastEvent],
) -> Vec<Vec<(f64, f64)>> {
    let Some(tp) = find_turning_point_event(events) else {
        return Vec::new();
    };
    let tp_time_secs = tp.time_secs;
    let tp_temp_c = tp.temperature_c;

    channel_segments(samples, KapokChannel::Bt)
        .into_iter()
        .filter_map(|bt_seg| {
            let post_tp_bt = trim_bt_segment_from_tp(bt_seg, tp_time_secs, tp_temp_c);
            let smoothed = causal_smooth_bt_segment(&post_tp_bt, Some(tp_time_secs));
            (!smoothed.is_empty()).then_some(smoothed)
        })
        .collect()
}

/// Returns the plotted (post-`'Turning Point'`, smoothed) Bean Temperature RoR (`°C/min`)
/// at `samples[index]`, or `None` when no RoR curve is drawn at that sample.
pub(crate) fn chart_bt_ror_at(
    samples: &[RoastSample],
    events: &[RoastEvent],
    index: usize,
) -> Option<f64> {
    let sample = samples.get(index)?;
    if !sample.elapsed_secs.is_finite() {
        return None;
    }
    let tp = find_turning_point_event(events)?;
    if sample.elapsed_secs <= tp.time_secs {
        return None;
    }
    chart_bt_ror_segments(samples, events)
        .into_iter()
        .flatten()
        .find_map(|(secs, ror)| ((secs - sample.elapsed_secs).abs() < 1e-9).then_some(ror))
}

/// Returns the causally smoothed Bean Temperature RoR (`°C/min`) for the most recent recorded
/// sample so `ror-card` matches the smoothed RoR curve in the roast chart:
/// - Once `'Turning Point'` exists, returns the exact plotted smoothed RoR at `samples.last()`.
/// - Before `'Turning Point'` exists, applies the same causal WLS + EMA smoother to the latest
///   contiguous Bean Temperature segment.
/// - Returns `None` if `samples.last()` has no valid Bean Temperature reading.
pub(crate) fn latest_smoothed_bt_ror(
    samples: &[RoastSample],
    events: &[RoastEvent],
) -> Option<f64> {
    let last_ix = samples.len().checked_sub(1)?;
    let last = &samples[last_ix];
    if !last.elapsed_secs.is_finite() || !last.bt.is_some_and(f64::is_finite) {
        return None;
    }

    if find_turning_point_event(events).is_some() {
        return chart_bt_ror_at(samples, events, last_ix);
    }

    let mut strictly_increasing_bt = Vec::new();
    if let Some(bt_seg) = channel_segments(samples, KapokChannel::Bt).pop() {
        for (secs, bt) in bt_seg {
            if strictly_increasing_bt
                .last()
                .is_none_or(|&(prev_secs, _)| secs > prev_secs)
            {
                strictly_increasing_bt.push((secs, bt));
            }
        }
    }
    causal_smooth_bt_segment(&strictly_increasing_bt, None)
        .last()
        .map(|&(_, ror)| ror)
}

/// Bounded-memory causal Bean Temperature RoR tracker for live `Connected` polling,
/// using the exact same causal WLS (`sigma = 18s`, `window = 54s`) + EMA (`tau = 12s`)
/// smoothing pipeline as the roast chart.
#[derive(Debug, Clone, Default)]
pub(crate) struct LiveBtRorTracker {
    bt_window: Vec<(f64, f64)>,
    ema_state: Option<(f64, f64)>,
    latest_ror: Option<f64>,
}

impl LiveBtRorTracker {
    pub(crate) fn reset(&mut self) {
        self.bt_window.clear();
        self.ema_state = None;
        self.latest_ror = None;
    }

    pub(crate) fn latest_ror(&self) -> Option<f64> {
        self.latest_ror
    }

    pub(crate) fn push_poll(&mut self, elapsed_secs: f64, bt_opt: Option<f64>) -> Option<f64> {
        let Some(bt) = bt_opt.filter(|v| v.is_finite() && elapsed_secs.is_finite()) else {
            self.reset();
            return None;
        };

        if self
            .bt_window
            .last()
            .is_some_and(|&(prev_secs, _)| elapsed_secs <= prev_secs)
        {
            return self.latest_ror;
        }

        self.bt_window.push((elapsed_secs, bt));
        let cutoff_secs = elapsed_secs - (ROR_CAUSAL_OLS_WINDOW_SECS + 6.0);
        if self
            .bt_window
            .first()
            .is_some_and(|&(oldest_secs, _)| oldest_secs < cutoff_secs)
        {
            self.bt_window.retain(|&(secs, _)| secs >= cutoff_secs);
        }

        if let Some(ols_ror) = causal_wls_bt_slope_c_per_min(&self.bt_window) {
            let smoothed = advance_causal_ror_ema(&mut self.ema_state, elapsed_secs, ols_ror);
            self.latest_ror = Some(smoothed);
        } else {
            self.latest_ror = None;
        }

        self.latest_ror
    }

    /// Seeds the live `Connected` tracker from a stopped `Recording` session (re-expressed in
    /// raw elapsed seconds since `recording_started_at`) so `ror-card` preserves the final
    /// smoothed chart RoR value on `Stop` and continues smoothing smoothly on subsequent polls.
    pub(crate) fn sync_from_recording(
        &mut self,
        samples: &[RoastSample],
        events: &[RoastEvent],
        charge_offset_secs: f64,
    ) {
        self.reset();
        let Some(last) = samples.last() else {
            return;
        };
        if !last.elapsed_secs.is_finite() || !last.bt.is_some_and(f64::is_finite) {
            return;
        }

        let Some(last_bt_seg) = channel_segments(samples, KapokChannel::Bt).pop() else {
            return;
        };

        if let Some(tp) = find_turning_point_event(events) {
            let tp_time_secs = tp.time_secs;
            let post_tp = trim_bt_segment_from_tp(last_bt_seg, tp_time_secs, tp.temperature_c);
            let Some(&(anchor_secs, anchor_bt)) = post_tp.first() else {
                return;
            };
            self.bt_window
                .push((anchor_secs + charge_offset_secs, anchor_bt));
            for &(secs, bt) in &post_tp[1..] {
                if secs > tp_time_secs {
                    self.push_poll(secs + charge_offset_secs, Some(bt));
                } else {
                    self.bt_window.push((secs + charge_offset_secs, bt));
                }
            }
        } else {
            for (secs, bt) in last_bt_seg {
                self.push_poll(secs + charge_offset_secs, Some(bt));
            }
        }
    }
}

#[derive(Clone)]
struct PlotGeometry {
    plot_left: f32,
    plot_right: f32,
    plot_top: f32,
    plot_bottom: f32,
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    ror_min: f64,
    ror_max: f64,
    x_scale: ScaleLinear<f64>,
    y_scale: ScaleLinear<f64>,
    ror_scale: ScaleLinear<f64>,
}

impl PlotGeometry {
    fn compute(
        bounds: Bounds<Pixels>,
        y_gutter: f32,
        ror_gutter: f32,
        axis_config: ChartAxisConfig,
    ) -> Option<Self> {
        let total_w = bounds.size.width.as_f32();
        let total_h = bounds.size.height.as_f32();
        let x_gutter = axis_gutter(px(TEXT_SIZE)) + 2.0;

        let plot_left = y_gutter.max(MIN_Y_AXIS_GUTTER);
        let plot_right = total_w - ror_gutter.max(MIN_ROR_AXIS_GUTTER);
        let plot_top = PLOT_TOP_PAD;
        let plot_bottom = total_h - x_gutter;

        if plot_right <= plot_left + 8.0 || plot_bottom <= plot_top + 8.0 {
            return None;
        }

        let (x_min, x_max) = axis_config.x_domain_secs();
        let (y_min, y_max) = axis_config.y_domain_c();
        let (ror_min, ror_max) = axis_config.ror_domain_c_per_min();

        let x_scale = ScaleLinear::new([x_min, x_max], [plot_left, plot_right]);
        let y_scale = ScaleLinear::new([y_min, y_max], [plot_bottom, plot_top]);
        let ror_scale = ScaleLinear::new([ror_min, ror_max], [plot_bottom, plot_top]);

        Some(Self {
            plot_left,
            plot_right,
            plot_top,
            plot_bottom,
            x_min,
            x_max,
            y_min,
            y_max,
            ror_min,
            ror_max,
            x_scale,
            y_scale,
            ror_scale,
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

/// Interactive multi-series GPUI plot rendering ET, BT, and Inlet temperatures vs. roast time
/// on the left Y-axis, Bean Temperature Rate of Rise (RoR) on a secondary right Y-axis,
/// plus marked roasting milestone events `(name, time, temperature)`.
pub(crate) struct RoastProfilePlot {
    samples: Vec<RoastSample>,
    events: Vec<RoastEvent>,
    axis_config: ChartAxisConfig,
    y_label_gutter: f32,
    ror_label_gutter: f32,
}

impl RoastProfilePlot {
    pub(crate) fn new(
        samples: Vec<RoastSample>,
        events: Vec<RoastEvent>,
        axis_config: ChartAxisConfig,
    ) -> Self {
        Self {
            samples,
            events,
            axis_config,
            y_label_gutter: MIN_Y_AXIS_GUTTER,
            ror_label_gutter: MIN_ROR_AXIS_GUTTER,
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
        let (y_min, y_max) = self.axis_config.y_domain_c();
        self.y_label_gutter = temp_axis_ticks(y_min, y_max)
            .into_iter()
            .map(format_temp_tick)
            .map(|label| measure_text_width(&label, px(TEXT_SIZE), window) + TEXT_GAP * 4.0)
            .fold(MIN_Y_AXIS_GUTTER, f32::max);
        let (ror_min, ror_max) = self.axis_config.ror_domain_c_per_min();
        self.ror_label_gutter = ror_axis_ticks(ror_min, ror_max)
            .into_iter()
            .map(format_ror_tick)
            .map(|label| measure_text_width(&label, px(TEXT_SIZE), window) + TEXT_GAP * 4.0)
            .fold(MIN_ROR_AXIS_GUTTER, f32::max);
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(geom) = PlotGeometry::compute(
            bounds,
            self.y_label_gutter,
            self.ror_label_gutter,
            self.axis_config,
        ) else {
            return;
        };

        let plot_rect = geom.plot_bounds(bounds);
        let x_ticks = time_axis_ticks(geom.x_min, geom.x_max);
        let y_ticks = temp_axis_ticks(geom.y_min, geom.y_max);
        let ror_ticks = ror_axis_ticks(geom.ror_min, geom.ror_max);

        // 1. Dashed interior grid lines at X (time) and Y (temperature) ticks,
        //    omitting ticks that sit directly on top of the solid left/bottom axis lines.
        let x_grid: Vec<Pixels> = x_ticks
            .iter()
            .filter_map(|t| geom.x_scale.tick(t))
            .filter(|&x_px| (x_px - geom.plot_left).abs() > 0.5)
            .map(|x_px| px(x_px - geom.plot_left))
            .collect();
        let y_grid: Vec<Pixels> = y_ticks
            .iter()
            .filter_map(|temp| geom.y_scale.tick(temp))
            .filter(|&y_px| (y_px - geom.plot_bottom).abs() > 0.5)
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
            .filter_map(|&secs| {
                let x_px = geom.x_scale.tick(&secs)?;
                let align = if (geom.plot_right - x_px) < 16.0 {
                    TextAlign::Right
                } else if (x_px - geom.plot_left) < 16.0 {
                    TextAlign::Left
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

        // Secondary right Y-axis line for Bean Temperature RoR (°C/min).
        PlotAxis::new()
            .stroke(cx.theme().border)
            .x_axis(false)
            .y(px(geom.plot_width()))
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

        let ror_color = ror_accent(cx);
        let ror_y_labels: Vec<Text> = ror_ticks
            .into_iter()
            .filter_map(|ror| {
                let y_px = geom.ror_scale.tick(&ror)?;
                let label_y = (y_px - TEXT_SIZE * 0.5).max(0.0);
                Some(
                    Text::new(
                        format_ror_tick(ror),
                        point(px(geom.plot_right + TEXT_GAP * 3.0), px(label_y)),
                        ror_color,
                    )
                    .align(TextAlign::Left),
                )
            })
            .collect();
        PlotLabel::new(ror_y_labels).paint(&bounds, window, cx);

        // 3. Multi-channel temperature curves (ET, BT, Inlet) on left Y-axis and
        //    Bean Temperature Rate of Rise (RoR) curve on right Y-axis, clipped to the plot frame.
        const LINE_STROKE_WIDTH: Pixels = px(2.0);
        let bleed = px(1.0);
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

                let is_single_point = projected.len() == 1;
                let mut line = Line::new()
                    .data(projected)
                    .x(|(x, _)| Some(*x))
                    .y(|(_, y)| Some(*y))
                    .stroke(accent)
                    .stroke_width(LINE_STROKE_WIDTH)
                    .curve(Curve::Linear);

                if is_single_point {
                    line = line.dot().dot_size(LINE_STROKE_WIDTH).dot_fill(accent);
                }

                prepared_lines.push(line);
            }
        }

        for segment in chart_bt_ror_segments(&self.samples, &self.events) {
            let projected: Vec<(f32, f32)> = segment
                .into_iter()
                .filter_map(|(secs, ror)| {
                    let x = geom.x_scale.tick(&secs)?;
                    let y = geom.ror_scale.tick(&ror)?;
                    (x.is_finite() && y.is_finite()).then_some((x, y))
                })
                .collect();

            if projected.is_empty() {
                continue;
            }

            let is_single_point = projected.len() == 1;
            let mut line = Line::new()
                .data(projected)
                .x(|(x, _)| Some(*x))
                .y(|(_, y)| Some(*y))
                .stroke(ror_color)
                .stroke_width(LINE_STROKE_WIDTH)
                .curve(Curve::Natural);

            if is_single_point {
                line = line.dot().dot_size(LINE_STROKE_WIDTH).dot_fill(ror_color);
            }

            prepared_lines.push(line);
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

        // 4. Marked roasting events: dashed vertical time guides, (time, temp) markers, and labels.
        let mut visible_events: Vec<(&RoastEvent, f32)> = self
            .events
            .iter()
            .filter(|ev| {
                ev.time_secs.is_finite()
                    && ev.time_secs >= geom.x_min
                    && ev.time_secs <= geom.x_max
            })
            .filter_map(|ev| {
                let x_px = geom.x_scale.tick(&ev.time_secs)?;
                x_px.is_finite().then_some((ev, x_px))
            })
            .collect();
        visible_events.sort_by(|(a, _), (b, _)| a.time_secs.total_cmp(&b.time_secs));

        if !visible_events.is_empty() {
            let ev_color = event_accent(cx);
            let ev_x_offsets: Vec<Pixels> = visible_events
                .iter()
                .map(|(_, x_px)| px(*x_px - geom.plot_left))
                .collect();

            Grid::new()
                .x(ev_x_offsets)
                .stroke(ev_color.opacity(0.65))
                .dash_array(&[px(3.0), px(3.0)])
                .paint(&plot_rect, window);

            let lane_step = TEXT_SIZE + 5.0;
            let max_lanes = ((geom.plot_height() - 8.0) / lane_step)
                .floor()
                .max(1.0) as usize;
            let mut lanes: Vec<Vec<(f32, f32)>> = vec![Vec::new(); max_lanes];
            let mut event_labels: Vec<Text> = Vec::with_capacity(visible_events.len());
            let mut event_dots: Vec<PaintQuad> = Vec::new();
            let half_dot = EVENT_DOT_SIZE * 0.5;

            for (ev, x_px) in visible_events {
                if ev.temperature_c.is_finite()
                    && ev.temperature_c >= geom.y_min
                    && ev.temperature_c <= geom.y_max
                    && let Some(y_px) = geom
                        .y_scale
                        .tick(&ev.temperature_c)
                        .filter(|y| y.is_finite())
                {
                    let dot_origin = bounds.origin + point(px(x_px - half_dot), px(y_px - half_dot));
                    event_dots.push(quad(
                        Bounds::new(dot_origin, size(px(EVENT_DOT_SIZE), px(EVENT_DOT_SIZE))),
                        px(half_dot),
                        ev_color,
                        px(1.5),
                        cx.theme().background,
                        BorderStyle::default(),
                    ));
                }

                let label_text = ev.chart_label();
                let text_w = measure_text_width(&label_text, px(TEXT_SIZE), window);
                let (left_x, right_x, anchor_x, align) =
                    if x_px + 4.0 + text_w <= geom.plot_right - 2.0 {
                        let lx = x_px + 4.0;
                        (lx, lx + text_w, lx, TextAlign::Left)
                    } else if x_px - 4.0 - text_w >= geom.plot_left + 2.0 {
                        let rx = x_px - 4.0;
                        (rx - text_w, rx, rx, TextAlign::Right)
                    } else if (geom.plot_right - x_px) >= (x_px - geom.plot_left) {
                        let lx = x_px + 4.0;
                        (lx, lx + text_w, lx, TextAlign::Left)
                    } else {
                        let rx = x_px - 4.0;
                        (rx - text_w, rx, rx, TextAlign::Right)
                    };

                let chosen_lane = lanes
                    .iter()
                    .position(|intervals| {
                        intervals
                            .iter()
                            .all(|&(l, r)| right_x + 4.0 < l || left_x - 4.0 > r)
                    })
                    .unwrap_or(event_labels.len() % max_lanes);
                lanes[chosen_lane].push((left_x, right_x));

                let label_y = geom.plot_top + 4.0 + (chosen_lane as f32) * lane_step;
                event_labels.push(
                    Text::new(label_text, point(px(anchor_x), px(label_y)), ev_color)
                        .font_weight(FontWeight::SEMIBOLD)
                        .align(align),
                );
            }

            window.with_content_mask(Some(clip_mask), |window| {
                for dot_quad in event_dots {
                    window.paint_quad(dot_quad);
                }
                PlotLabel::new(event_labels).paint(&bounds, window, cx);
            });
        }
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _cx: &App,
    ) -> Option<TooltipState> {
        if self.samples.is_empty() && self.events.is_empty() {
            return None;
        }
        let geom = PlotGeometry::compute(
            bounds,
            self.y_label_gutter,
            self.ror_label_gutter,
            self.axis_config,
        )?;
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
        let target_secs = geom.x_min + ratio * (geom.x_max - geom.x_min);

        let nearest_sample = self
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.elapsed_secs >= geom.x_min && s.elapsed_secs <= geom.x_max)
            .min_by(|(_, a), (_, b)| {
                (a.elapsed_secs - target_secs)
                    .abs()
                    .total_cmp(&(b.elapsed_secs - target_secs).abs())
            })
            .and_then(|(ix, s)| {
                let sx = geom.x_scale.tick(&s.elapsed_secs)?;
                Some((ix, s, sx))
            });

        let nearest_event = self
            .events
            .iter()
            .enumerate()
            .filter(|(_, ev)| {
                ev.time_secs.is_finite()
                    && ev.time_secs >= geom.x_min
                    && ev.time_secs <= geom.x_max
            })
            .min_by(|(_, a), (_, b)| {
                (a.time_secs - target_secs)
                    .abs()
                    .total_cmp(&(b.time_secs - target_secs).abs())
            })
            .and_then(|(ix, ev)| {
                let ex = geom.x_scale.tick(&ev.time_secs)?;
                Some((ix, ev, ex))
            });

        let prefer_event = match (&nearest_sample, &nearest_event) {
            (None, Some(_)) => true,
            (Some((_, _, sx)), Some((_, _, ex))) => {
                let ev_dx = (ex - px_x).abs();
                let sample_dx = (sx - px_x).abs();
                ev_dx <= 8.0 && ev_dx + 0.5 < sample_dx
            }
            _ => false,
        };

        if prefer_event {
            let (ev_ix, ev, ev_x) = nearest_event?;
            let mut dots = Vec::new();
            if ev.temperature_c.is_finite()
                && ev.temperature_c >= geom.y_min
                && ev.temperature_c <= geom.y_max
                && let Some(y) = geom.y_scale.tick(&ev.temperature_c)
            {
                dots.push(point(px(ev_x), px(y)));
            }
            return Some(TooltipState::new(
                self.samples.len() + ev_ix,
                point(px(ev_x), position.y),
                dots,
            ));
        }

        let (nearest_ix, sample, sample_x) = nearest_sample?;
        let mut dots: Vec<Point<Pixels>> = KapokChannel::ALL
            .into_iter()
            .filter_map(|ch| {
                let temp = sample.reading(ch)?;
                if temp < geom.y_min || temp > geom.y_max {
                    return None;
                }
                let y = geom.y_scale.tick(&temp)?;
                Some(point(px(sample_x), px(y)))
            })
            .collect();

        if let Some(ror) = chart_bt_ror_at(&self.samples, &self.events, nearest_ix)
            && ror >= geom.ror_min
            && ror <= geom.ror_max
            && let Some(y) = geom.ror_scale.tick(&ror)
        {
            dots.push(point(px(sample_x), px(y)));
        }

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
        let geom = PlotGeometry::compute(
            bounds,
            self.y_label_gutter,
            self.ror_label_gutter,
            self.axis_config,
        )?;
        let ev_color = event_accent(cx);
        let ror_color = ror_accent(cx);

        if state.index >= self.samples.len() {
            let ev = self.events.get(state.index - self.samples.len())?;
            if !ev.time_secs.is_finite()
                || ev.time_secs < geom.x_min
                || ev.time_secs > geom.x_max
            {
                return None;
            }
            let x = geom.x_scale.tick(&ev.time_secs)?;
            let mut dots = Vec::new();
            if ev.temperature_c.is_finite()
                && ev.temperature_c >= geom.y_min
                && ev.temperature_c <= geom.y_max
                && let Some(y) = geom.y_scale.tick(&ev.temperature_c)
            {
                dots.push(
                    Dot::new(point(px(x), px(y)))
                        .size(HOVER_DOT_SIZE)
                        .halo(HOVER_HALO_SIZE)
                        .stroke(cx.theme().background)
                        .fill(ev_color),
                );
            }

            let tooltip = Tooltip::new(cursor, bounds.size)
                .gap(px(10.0))
                .cross_line(
                    CrossLine::new(state.cross_line).span(geom.plot_top, geom.plot_height()),
                )
                .dots(dots)
                .title(format!("Event · {}", ev.name))
                .row(ev_color, "Time", format_roast_time(ev.time_secs))
                .row(ev_color, "Temp", format!("{:.1} °C", ev.temperature_c));
            return Some(tooltip.into_any_element());
        }

        let sample = self.samples.get(state.index)?;
        if sample.elapsed_secs < geom.x_min || sample.elapsed_secs > geom.x_max {
            return None;
        }

        let mut dots: Vec<Dot> = KapokChannel::ALL
            .into_iter()
            .filter_map(|ch| {
                let temp = sample.reading(ch)?;
                if temp < geom.y_min || temp > geom.y_max {
                    return None;
                }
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

        let bt_ror = chart_bt_ror_at(&self.samples, &self.events, state.index);
        if let Some(ror) = bt_ror
            && ror >= geom.ror_min
            && ror <= geom.ror_max
            && let (Some(x), Some(y)) = (
                geom.x_scale.tick(&sample.elapsed_secs),
                geom.ror_scale.tick(&ror),
            )
        {
            dots.push(
                Dot::new(point(px(x), px(y)))
                    .size(HOVER_DOT_SIZE)
                    .halo(HOVER_HALO_SIZE)
                    .stroke(cx.theme().background)
                    .fill(ror_color),
            );
        }

        let coincidental_events: Vec<&RoastEvent> = self
            .events
            .iter()
            .filter(|ev| {
                ev.time_secs.is_finite() && (ev.time_secs - sample.elapsed_secs).abs() <= 1.5
            })
            .collect();

        for ev in &coincidental_events {
            if ev.temperature_c.is_finite()
                && ev.temperature_c >= geom.y_min
                && ev.temperature_c <= geom.y_max
                && let (Some(x), Some(y)) = (
                    geom.x_scale.tick(&ev.time_secs),
                    geom.y_scale.tick(&ev.temperature_c),
                )
            {
                dots.push(
                    Dot::new(point(px(x), px(y)))
                        .size(HOVER_DOT_SIZE)
                        .halo(HOVER_HALO_SIZE)
                        .stroke(cx.theme().background)
                        .fill(ev_color),
                );
            }
        }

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
        tooltip = tooltip.row(ror_color, "RoR", format_ror(bt_ror));

        for ev in coincidental_events {
            tooltip = tooltip.row(
                ev_color,
                ev.name.clone(),
                format!(
                    "{} · {:.1} °C",
                    format_roast_time(ev.time_secs),
                    ev.temperature_c
                ),
            );
        }

        Some(tooltip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn formats_roast_time_mm_ss_including_negative_pre_charge_minutes() {
        assert_eq!(format_roast_time(-60.0), "-01:00");
        assert_eq!(format_roast_time(-5.0), "-00:05");
        assert_eq!(format_roast_time(-0.4), "00:00");
        assert_eq!(format_roast_time(0.0), "00:00");
        assert_eq!(format_roast_time(3.0), "00:03");
        assert_eq!(format_roast_time(59.6), "01:00");
        assert_eq!(format_roast_time(90.0), "01:30");
        assert_eq!(format_roast_time(600.0), "10:00");
        assert_eq!(format_roast_time(754.0), "12:34");
        assert_eq!(format_roast_time(900.0), "15:00");
        assert_eq!(format_roast_time(f64::NAN), "00:00");
    }

    #[::core::prelude::v1::test]
    fn default_axis_config_uses_minus_one_to_fifteen_minutes_and_validates_inputs() {
        let default_cfg = ChartAxisConfig::default();
        assert_eq!(default_cfg.x_min_mins, -1.0);
        assert_eq!(default_cfg.x_max_mins, 15.0);
        assert_eq!(default_cfg.y_min_c, DEFAULT_Y_MIN_C);
        assert_eq!(default_cfg.y_max_c, DEFAULT_Y_MAX_C);
        assert_eq!(default_cfg.ror_min_c_per_min, 0.0);
        assert_eq!(default_cfg.ror_max_c_per_min, 25.0);
        assert_eq!(default_cfg.x_domain_secs(), (-60.0, 900.0));
        assert_eq!(default_cfg.y_domain_c(), (DEFAULT_Y_MIN_C, DEFAULT_Y_MAX_C));
        assert_eq!(default_cfg.ror_domain_c_per_min(), (0.0, 25.0));
        assert_eq!(
            default_cfg.summary_text(),
            "X: -1.0 to 15.0 min · Y: 0 to 380 °C · RoR: 0 to 25 °C/min"
        );

        assert_eq!(
            ChartAxisConfig::from_inputs(" -2.5 ", " 12 ", " 50 ", " 250 ", " -5 ", " 30 "),
            Ok(ChartAxisConfig {
                x_min_mins: -2.5,
                x_max_mins: 12.0,
                y_min_c: 50.0,
                y_max_c: 250.0,
                ror_min_c_per_min: -5.0,
                ror_max_c_per_min: 30.0,
            })
        );
        assert!(ChartAxisConfig::from_inputs("15", "-1", "0", "300", "0", "25").is_err());
        assert!(ChartAxisConfig::from_inputs("5", "5", "0", "300", "0", "25").is_err());
        assert!(ChartAxisConfig::from_inputs("-1", "15", "200", "100", "0", "25").is_err());
        assert!(ChartAxisConfig::from_inputs("-1", "15", "0", "380", "25", "0").is_err());
        assert!(ChartAxisConfig::from_inputs("-1", "15", "0", "380", "10", "10").is_err());
        assert!(ChartAxisConfig::from_inputs("abc", "15", "0", "300", "0", "25").is_err());
        assert!(ChartAxisConfig::from_inputs("-1", "15", "0", "380", "0", "abc").is_err());
    }

    #[::core::prelude::v1::test]
    fn generates_clean_ticks_for_default_and_custom_axis_ranges() {
        // Default -1.0..=15.0 min (-60..=900s) yields clean 3-minute ticks hitting 00:00..=15:00.
        assert_eq!(
            time_axis_ticks(-60.0, 900.0),
            vec![0.0, 180.0, 360.0, 540.0, 720.0, 900.0]
        );
        // Custom -2.0..=10.0 min (-120..=600s) yields 2-minute ticks including -02:00 and 00:00.
        assert_eq!(
            time_axis_ticks(-120.0, 600.0),
            vec![-120.0, 0.0, 120.0, 240.0, 360.0, 480.0, 600.0]
        );
        assert_eq!(
            temp_axis_ticks(0.0, 300.0),
            vec![0.0, 50.0, 100.0, 150.0, 200.0, 250.0, 300.0]
        );
        assert_eq!(
            temp_axis_ticks(50.0, 250.0),
            vec![50.0, 100.0, 150.0, 200.0, 250.0]
        );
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
    fn plot_geometry_maps_default_and_custom_axis_ranges_accurately() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(452.0), px(330.0)));

        // Default config: X = -1.0..=15.0 min (-60..=900s), Y = 0..=380 °C, RoR = -20..=50 °C/min.
        let default_geom =
            PlotGeometry::compute(bounds, 36.0, 32.0, ChartAxisConfig::default())
                .expect("valid geom");
        assert!(default_geom.plot_right <= bounds.size.width.as_f32() - MIN_ROR_AXIS_GUTTER + 1e-3);
        let x_minus_60 = default_geom.x_scale.tick(&-60.0).unwrap();
        let x_zero = default_geom.x_scale.tick(&0.0).unwrap();
        let x_900 = default_geom.x_scale.tick(&900.0).unwrap();
        assert!((x_minus_60 - default_geom.plot_left).abs() < 1e-3);
        assert!(
            (x_zero - (default_geom.plot_left + default_geom.plot_width() / 16.0)).abs() < 1e-3
        );
        assert!((x_900 - default_geom.plot_right).abs() < 1e-3);

        let y_min = default_geom.y_scale.tick(&DEFAULT_Y_MIN_C).unwrap();
        let y_mid = default_geom
            .y_scale
            .tick(&((DEFAULT_Y_MIN_C + DEFAULT_Y_MAX_C) * 0.5))
            .unwrap();
        let y_max = default_geom.y_scale.tick(&DEFAULT_Y_MAX_C).unwrap();
        assert!((y_min - default_geom.plot_bottom).abs() < 1e-3);
        assert!((y_mid - (default_geom.plot_top + default_geom.plot_height() * 0.5)).abs() < 1e-3);
        assert!((y_max - default_geom.plot_top).abs() < 1e-3);

        let ror_min = default_geom
            .ror_scale
            .tick(&DEFAULT_ROR_MIN_C_PER_MIN)
            .unwrap();
        let ror_mid = default_geom
            .ror_scale
            .tick(&((DEFAULT_ROR_MIN_C_PER_MIN + DEFAULT_ROR_MAX_C_PER_MIN) * 0.5))
            .unwrap();
        let ror_max = default_geom
            .ror_scale
            .tick(&DEFAULT_ROR_MAX_C_PER_MIN)
            .unwrap();
        assert!((ror_min - default_geom.plot_bottom).abs() < 1e-3);
        assert!(
            (ror_mid - (default_geom.plot_top + default_geom.plot_height() * 0.5)).abs() < 1e-3
        );
        assert!((ror_max - default_geom.plot_top).abs() < 1e-3);

        // Custom config: X = 0.0..=10.0 min (0..=600s), Y = 100..=200 °C, RoR = -10..=30 °C/min.
        let custom_geom = PlotGeometry::compute(
            bounds,
            36.0,
            32.0,
            ChartAxisConfig {
                x_min_mins: 0.0,
                x_max_mins: 10.0,
                y_min_c: 100.0,
                y_max_c: 200.0,
                ror_min_c_per_min: -10.0,
                ror_max_c_per_min: 30.0,
            },
        )
        .expect("valid custom geom");
        assert!((custom_geom.x_scale.tick(&300.0).unwrap()
            - (custom_geom.plot_left + custom_geom.plot_width() * 0.5))
            .abs()
            < 1e-3);
        assert!((custom_geom.y_scale.tick(&150.0).unwrap()
            - (custom_geom.plot_top + custom_geom.plot_height() * 0.5))
            .abs()
            < 1e-3);
        assert!((custom_geom.ror_scale.tick(&10.0).unwrap()
            - (custom_geom.plot_top + custom_geom.plot_height() * 0.5))
            .abs()
            < 1e-3);
    }

    #[::core::prelude::v1::test]
    fn parses_event_time_inputs_in_mm_ss_and_seconds_and_exposes_all_seven_presets() {
        assert_eq!(parse_roast_time_input("00:00"), Ok(0.0));
        assert_eq!(parse_roast_time_input(" 01:30 "), Ok(90.0));
        assert_eq!(parse_roast_time_input("9:05"), Ok(545.0));
        assert_eq!(parse_roast_time_input("-00:15"), Ok(-15.0));
        assert_eq!(parse_roast_time_input("-01:30.5"), Ok(-90.5));
        assert_eq!(parse_roast_time_input("120"), Ok(120.0));
        assert_eq!(parse_roast_time_input("-12.5"), Ok(-12.5));

        assert!(parse_roast_time_input("").is_err());
        assert!(parse_roast_time_input("01:60").is_err());
        assert!(parse_roast_time_input("01:-05").is_err());
        assert!(parse_roast_time_input("01:02:03").is_err());
        assert!(parse_roast_time_input("abc").is_err());

        let labels: Vec<&str> = RoastEventPreset::ALL.iter().map(|p| p.label()).collect();
        assert_eq!(
            labels,
            vec![
                "Charge",
                "Dry End",
                "1st Crack",
                "1st Crack End",
                "2nd Crack",
                "2nd Crack End",
                "Drop",
            ]
        );

        assert_eq!(
            RoastEvent::new("1st Crack", 525.0, 196.8)
                .chart_label()
                .as_ref(),
            "1st Crack · 08:45 · 196.8°C"
        );
        assert_eq!(
            RoastEvent::new("Charge", -15.0, 180.0)
                .chart_label()
                .as_ref(),
            "Charge · -00:15 · 180.0°C"
        );
    }

    #[::core::prelude::v1::test]
    fn computes_and_formats_roasting_phases_across_live_and_completed_milestones() {
        assert_eq!(
            RoastPhase::ALL.map(|p| (p.label(), p.start_preset(), p.end_preset())),
            [
                ("Dry", RoastEventPreset::Charge, RoastEventPreset::DryEnd),
                (
                    "Maillard",
                    RoastEventPreset::DryEnd,
                    RoastEventPreset::FirstCrack
                ),
                (
                    "Develop",
                    RoastEventPreset::FirstCrack,
                    RoastEventPreset::Drop
                ),
            ]
        );

        // 1. No events marked yet -> all phases inactive with placeholder strings.
        let empty = compute_roast_phases(&[], 45.0, Some(160.0));
        assert_eq!(empty, [None, None, None]);
        assert_eq!(format_phase_time(None), "--:--");
        assert_eq!(format_phase_percentage(None), "--.-%");
        assert_eq!(format_phase_temp_diff(None), "--.- °C");

        // 2. Only Charge marked -> Dry uses current roast time and temperature; others inactive.
        let mut events = vec![RoastEvent::new("Charge", 0.0, 180.0)];
        let at_charge = compute_roast_phases(&events, 0.0, Some(180.0));
        assert_eq!(
            at_charge,
            [
                Some(RoastPhaseMetrics {
                    duration_secs: 0.0,
                    percentage: 0.0,
                    temp_diff_c: Some(0.0),
                    is_live: true,
                }),
                None,
                None,
            ]
        );
        assert_eq!(format_phase_time(at_charge[0].as_ref()), "00:00");
        assert_eq!(format_phase_percentage(at_charge[0].as_ref()), "0.0%");
        assert_eq!(format_phase_temp_diff(at_charge[0].as_ref()), "0.0 °C");

        let mid_dry = compute_roast_phases(&events, 120.0, Some(145.5));
        assert_eq!(format_phase_time(mid_dry[0].as_ref()), "02:00");
        assert_eq!(format_phase_percentage(mid_dry[0].as_ref()), "100.0%");
        assert_eq!(format_phase_temp_diff(mid_dry[0].as_ref()), "-34.5 °C");
        assert!(mid_dry[1].is_none());
        assert!(mid_dry[2].is_none());

        // Missing sensor temperature keeps duration & percentage while formatting ΔT as "--.- °C".
        let mid_dry_no_temp = compute_roast_phases(&events, 120.0, None);
        assert_eq!(format_phase_time(mid_dry_no_temp[0].as_ref()), "02:00");
        assert_eq!(
            format_phase_percentage(mid_dry_no_temp[0].as_ref()),
            "100.0%"
        );
        assert_eq!(
            format_phase_temp_diff(mid_dry_no_temp[0].as_ref()),
            "--.- °C"
        );

        // 3. Dry End marked at 04:00 (152.4 °C), ongoing Maillard at 06:00 (178.4 °C).
        events.push(RoastEvent::new("Dry End", 240.0, 152.4));
        let mid_maillard = compute_roast_phases(&events, 360.0, Some(178.4));
        assert!(!mid_maillard[0].unwrap().is_live);
        assert!(mid_maillard[1].unwrap().is_live);
        assert!(mid_maillard[2].is_none());
        assert_eq!(format_phase_time(mid_maillard[0].as_ref()), "04:00");
        assert_eq!(format_phase_percentage(mid_maillard[0].as_ref()), "66.7%");
        assert_eq!(format_phase_temp_diff(mid_maillard[0].as_ref()), "-27.6 °C");
        assert_eq!(format_phase_time(mid_maillard[1].as_ref()), "02:00");
        assert_eq!(format_phase_percentage(mid_maillard[1].as_ref()), "33.3%");
        assert_eq!(format_phase_temp_diff(mid_maillard[1].as_ref()), "+26.0 °C");

        // 4. 1st Crack marked at 08:00 (196.8 °C), ongoing Develop at 10:00 (210.2 °C).
        events.push(RoastEvent::new("1st Crack", 480.0, 196.8));
        let mid_develop = compute_roast_phases(&events, 600.0, Some(210.2));
        assert!(!mid_develop[0].unwrap().is_live);
        assert!(!mid_develop[1].unwrap().is_live);
        assert!(mid_develop[2].unwrap().is_live);
        assert_eq!(format_phase_time(mid_develop[0].as_ref()), "04:00");
        assert_eq!(format_phase_percentage(mid_develop[0].as_ref()), "40.0%");
        assert_eq!(format_phase_temp_diff(mid_develop[0].as_ref()), "-27.6 °C");
        assert_eq!(format_phase_time(mid_develop[1].as_ref()), "04:00");
        assert_eq!(format_phase_percentage(mid_develop[1].as_ref()), "40.0%");
        assert_eq!(format_phase_temp_diff(mid_develop[1].as_ref()), "+44.4 °C");
        assert_eq!(format_phase_time(mid_develop[2].as_ref()), "02:00");
        assert_eq!(format_phase_percentage(mid_develop[2].as_ref()), "20.0%");
        assert_eq!(format_phase_temp_diff(mid_develop[2].as_ref()), "+13.4 °C");

        // 5. Drop marked at 10:00 (210.2 °C): advancing clock/cooldown temp does not alter phases.
        events.push(RoastEvent::new("Drop", 600.0, 210.2));
        let completed = compute_roast_phases(&events, 645.0, Some(130.0));
        assert!(!completed[0].unwrap().is_live);
        assert!(!completed[1].unwrap().is_live);
        assert!(!completed[2].unwrap().is_live);
        assert_eq!(format_phase_time(completed[2].as_ref()), "02:00");
        assert_eq!(format_phase_percentage(completed[2].as_ref()), "20.0%");
        assert_eq!(format_phase_temp_diff(completed[2].as_ref()), "+13.4 °C");

        // 6. Non-zero Charge offset and case-insensitive event names compute accurate ratios.
        let offset_events = vec![
            RoastEvent::new(" charge ", 30.0, 175.0),
            RoastEvent::new("dry end", 270.0, 150.0),
            RoastEvent::new("1ST CRACK", 510.0, 195.0),
            RoastEvent::new("DROP", 630.0, 208.0),
        ];
        let offset_phases = compute_roast_phases(&offset_events, 630.0, Some(208.0));
        assert_eq!(format_phase_time(offset_phases[0].as_ref()), "04:00");
        assert_eq!(format_phase_percentage(offset_phases[0].as_ref()), "40.0%");
        assert_eq!(format_phase_time(offset_phases[1].as_ref()), "04:00");
        assert_eq!(format_phase_percentage(offset_phases[1].as_ref()), "40.0%");
        assert_eq!(format_phase_time(offset_phases[2].as_ref()), "02:00");
        assert_eq!(format_phase_percentage(offset_phases[2].as_ref()), "20.0%");
    }

    #[::core::prelude::v1::test]
    fn phases_config_defaults_to_150c_and_validates_target_dry_end_temperature() {
        let defaults = PhasesConfig::default();
        assert_eq!(
            defaults,
            PhasesConfig {
                auto_charge: true,
                auto_dry_end: true,
                dry_end_temp_c: 150.0,
                auto_drop: true,
            }
        );

        assert_eq!(
            PhasesConfig::from_inputs(true, true, " 155.5 ", true),
            Ok(PhasesConfig {
                auto_charge: true,
                auto_dry_end: true,
                dry_end_temp_c: 155.5,
                auto_drop: true,
            })
        );
        assert!(PhasesConfig::from_inputs(false, true, "", false).is_err());
        assert!(PhasesConfig::from_inputs(false, true, "abc", false).is_err());
        assert!(PhasesConfig::from_inputs(false, true, "0", false).is_err());
        assert!(PhasesConfig::from_inputs(false, true, "-20", false).is_err());
        assert!(PhasesConfig::from_inputs(false, true, "600", false).is_err());
    }

    #[::core::prelude::v1::test]
    fn computes_and_formats_bt_only_ror_and_splits_segments_across_bt_dropouts() {
        assert_eq!(ChartAxisConfig::default().ror_domain_c_per_min(), (0.0, 25.0));
        assert_eq!(
            ror_axis_ticks(0.0, 25.0),
            vec![0.0, 5.0, 10.0, 15.0, 20.0, 25.0]
        );
        assert_eq!(format_ror_tick(-20.0).as_ref(), "-20");
        assert_eq!(format_ror_tick(0.0).as_ref(), "0");
        assert_eq!(format_ror_tick(12.5).as_ref(), "12.5");

        assert_eq!(format_ror(None), "--.- °C/min");
        assert_eq!(format_ror(Some(f64::NAN)), "--.- °C/min");
        assert_eq!(format_ror(Some(f64::INFINITY)), "--.- °C/min");
        assert_eq!(format_ror(Some(0.0)), "0.0 °C/min");
        assert_eq!(format_ror(Some(-0.02)), "0.0 °C/min");
        assert_eq!(format_ror(Some(14.56)), "14.6 °C/min");
        assert_eq!(format_ror(Some(-18.3)), "-18.3 °C/min");

        assert!((compute_bt_ror_c_per_min(150.0, 150.9, 3.0).unwrap() - 18.0).abs() < 1e-9);
        assert!((compute_bt_ror_c_per_min(190.0, 189.1, 3.0).unwrap() - -18.0).abs() < 1e-9);
        assert_eq!(compute_bt_ror_c_per_min(150.0, 150.0, 3.0), Some(0.0));
        assert_eq!(compute_bt_ror_c_per_min(150.0, 151.0, 0.0), None);
        assert_eq!(compute_bt_ror_c_per_min(150.0, 151.0, -3.0), None);

        assert_eq!(latest_bt_ror(&[]), None);

        // ET and Inlet swings or sensor errors do NOT affect Bean-Temperature-only RoR;
        // a BT sensor dropout leaves an honest gap without bridging across missing data.
        let samples = [
            RoastSample {
                elapsed_secs: -3.0,
                et: Some(210.0),
                bt: Some(150.0),
                inlet: Some(260.0),
            },
            RoastSample {
                elapsed_secs: 0.0,
                et: None,
                bt: Some(150.6),
                inlet: None,
            },
            RoastSample {
                elapsed_secs: 3.0,
                et: Some(180.0),
                bt: Some(151.5),
                inlet: Some(300.0),
            },
            RoastSample {
                elapsed_secs: 6.0,
                et: Some(185.0),
                bt: None,
                inlet: Some(270.0),
            },
            RoastSample {
                elapsed_secs: 9.0,
                et: Some(190.0),
                bt: Some(153.0),
                inlet: Some(275.0),
            },
            RoastSample {
                elapsed_secs: 12.0,
                et: Some(195.0),
                bt: Some(153.5),
                inlet: Some(280.0),
            },
        ];

        let ror_vals = sample_bt_ror_values(&samples);
        assert_eq!(ror_vals.len(), samples.len());
        assert_eq!(ror_vals[0], None);
        assert!((ror_vals[1].unwrap() - 12.0).abs() < 1e-6);
        assert!((ror_vals[2].unwrap() - 18.0).abs() < 1e-6);
        assert_eq!(ror_vals[3], None);
        assert_eq!(ror_vals[4], None);
        assert!((ror_vals[5].unwrap() - 10.0).abs() < 1e-6);

        let segments = bt_ror_segments(&samples);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].len(), 2);
        assert!((segments[0][0].0 - 0.0).abs() < 1e-6 && (segments[0][0].1 - 12.0).abs() < 1e-6);
        assert!((segments[0][1].0 - 3.0).abs() < 1e-6 && (segments[0][1].1 - 18.0).abs() < 1e-6);
        assert_eq!(segments[1].len(), 1);
        assert!((segments[1][0].0 - 12.0).abs() < 1e-6 && (segments[1][0].1 - 10.0).abs() < 1e-6);

        assert!((latest_bt_ror(&samples).unwrap() - 10.0).abs() < 1e-6);
        assert_eq!(latest_bt_ror(&samples[..1]), None);
        assert_eq!(latest_bt_ror(&samples[..4]), None);
        assert_eq!(latest_bt_ror(&samples[..5]), None);
    }

    #[::core::prelude::v1::test]
    fn detects_post_charge_turning_point_only_after_bt_declines_and_starts_rising() {
        let charge = RoastEvent::new("Charge", 0.0, 195.0);
        let sample = |elapsed_secs: f64, bt: Option<f64>| RoastSample {
            elapsed_secs,
            et: Some(200.0),
            bt,
            inlet: Some(250.0),
        };

        // 1. Pre-charge dip-and-rise before 00:00 is ignored; declining post-charge BT has not turned yet.
        let declining = [
            sample(-9.0, Some(160.0)),
            sample(-6.0, Some(150.0)),
            sample(-3.0, Some(195.0)),
            sample(0.0, Some(195.0)),
            sample(3.0, Some(165.0)),
            sample(6.0, Some(120.0)),
            sample(9.0, Some(102.4)),
        ];
        assert_eq!(detect_turning_point(&declining, &charge), None);

        // 2. Flat plateau at 102.4 °C still has not started rising; further dip to 102.1 °C updates minimum,
        //    and BT sensor dropout (`None`) is skipped cleanly before rising to 103.0 °C.
        let with_plateau_and_rise = [
            sample(0.0, Some(195.0)),
            sample(3.0, Some(150.0)),
            sample(6.0, Some(102.4)),
            sample(9.0, Some(102.4)),
            sample(12.0, None),
            sample(15.0, Some(102.1)),
            sample(18.0, Some(102.1)),
            sample(21.0, Some(103.0)),
        ];
        assert_eq!(
            detect_turning_point(&with_plateau_and_rise[..7], &charge),
            None
        );
        assert_eq!(
            detect_turning_point(&with_plateau_and_rise, &charge),
            Some((15.0, 102.1))
        );

        // 3. Monotonically rising BT after Charge (never declined) does NOT generate a Turning Point.
        let late_charge = RoastEvent::new("Charge", 0.0, 110.0);
        let rising_only = [
            sample(0.0, Some(110.0)),
            sample(3.0, Some(114.0)),
            sample(6.0, Some(119.5)),
        ];
        assert_eq!(detect_turning_point(&rising_only, &late_charge), None);

        // 4. Slight initial BT uptick right after Charge before beans cool probe still finds real trough.
        let uptick_then_dip = [
            sample(0.0, Some(195.0)),
            sample(3.0, Some(195.6)),
            sample(6.0, Some(160.0)),
            sample(9.0, Some(108.5)),
            sample(12.0, Some(110.2)),
        ];
        assert_eq!(
            detect_turning_point(&uptick_then_dip, &charge),
            Some((9.0, 108.5))
        );

        // 5. Manual Charge between polls (no sample at 0.0s) compares first post-charge sample against Charge temp.
        let mid_poll_charge = RoastEvent::new("Charge", 0.0, 197.0);
        let mid_poll_samples = [
            sample(-5.0, Some(196.0)),
            sample(-2.0, Some(197.0)),
            sample(1.0, Some(148.0)),
            sample(4.0, Some(151.2)),
        ];
        assert_eq!(
            detect_turning_point(&mid_poll_samples, &mid_poll_charge),
            Some((1.0, 148.0))
        );
    }

    #[::core::prelude::v1::test]
    fn chart_ror_curve_only_plots_after_turning_point_and_smooths_oscillations() {
        let sample = |elapsed_secs: f64, bt: Option<f64>| RoastSample {
            elapsed_secs,
            et: Some(210.0),
            bt,
            inlet: Some(260.0),
        };

        // Pre-TP plunge (0s..=6s: 195 -> 150 -> 105 °C => -900 °C/min), followed by post-TP rise
        // with 0.1 °C quantization sawtooth (raw RoR = [10, 12, 10, 12, 10] °C/min),
        // then a BT dropout at 24s, and recovery segment (27s -> 30s -> 33s: raw RoR = [8, 12]).
        let samples = [
            sample(-3.0, Some(194.0)),
            sample(0.0, Some(195.0)),
            sample(3.0, Some(150.0)),
            sample(6.0, Some(105.0)),
            sample(9.0, Some(105.5)),  // raw RoR = +10.0
            sample(12.0, Some(106.1)), // raw RoR = +12.0
            sample(15.0, Some(106.6)), // raw RoR = +10.0
            sample(18.0, Some(107.2)), // raw RoR = +12.0
            sample(21.0, Some(107.7)), // raw RoR = +10.0
            sample(24.0, None),        // BT dropout
            sample(27.0, Some(110.0)), // recovery start
            sample(30.0, Some(110.4)), // raw RoR = +8.0
            sample(33.0, Some(111.0)), // raw RoR = +12.0
        ];

        // 1. Without a 'Turning Point' event, the chart draws NO RoR curve at all.
        assert!(chart_bt_ror_segments(&samples, &[]).is_empty());
        let charge_only = [RoastEvent::new("Charge", 0.0, 195.0)];
        assert!(chart_bt_ror_segments(&samples, &charge_only).is_empty());
        for ix in 0..samples.len() {
            assert_eq!(chart_bt_ror_at(&samples, &charge_only, ix), None);
        }

        // 2. With 'Turning Point' at 00:06 (case-insensitive), all samples <= 00:06 are excluded
        //    and post-TP segments are smoothed without pre-TP plunge bleed.
        let events = [
            RoastEvent::new("Charge", 0.0, 195.0),
            RoastEvent::new(" turning point ", 6.0, 105.0),
        ];
        let plotted = chart_bt_ror_segments(&samples, &events);
        assert_eq!(plotted.len(), 2);

        // Segment 1 covers strictly > 6.0s: [9.0, 12.0, 15.0, 18.0, 21.0].
        let seg0_times: Vec<f64> = plotted[0].iter().map(|&(t, _)| t).collect();
        assert_eq!(seg0_times, vec![9.0, 12.0, 15.0, 18.0, 21.0]);
        for &(_, ror) in &plotted[0] {
            assert!(
                ror >= 10.0 - 1e-9 && ror <= 11.1,
                "expected causal smoothed RoR in 10.0..=11.1 °C/min (no pre-TP negative bleed), got {ror}"
            );
        }
        // Verify sawtooth reversals [10, 12, 10, 12, 10] are eliminated into a smooth monotonic trajectory.
        for pair in plotted[0].windows(2) {
            assert!(
                pair[1].1 >= pair[0].1,
                "expected non-oscillating monotonic convergence toward 11.0 °C/min, got {:?}",
                plotted[0]
            );
        }

        // Segment 2 after BT dropout: [30.0, 33.0] smoothed causally from raw [8.0, 12.0].
        assert_eq!(plotted[1].len(), 2);
        assert!((plotted[1][0].0 - 30.0).abs() < 1e-9 && (plotted[1][0].1 - 8.0).abs() < 1e-9);
        assert!((plotted[1][1].0 - 33.0).abs() < 1e-9);
        assert!(plotted[1][1].1 > 8.2 && plotted[1][1].1 < 9.0);

        // Tooltip lookup matches plotted post-TP smoothed points and returns None at/before Turning Point.
        assert_eq!(chart_bt_ror_at(&samples, &events, 2), None); // 3.0s < TP
        assert_eq!(chart_bt_ror_at(&samples, &events, 3), None); // 6.0s == TP
        assert!(
            (chart_bt_ror_at(&samples, &events, 6).unwrap() - plotted[0][2].1).abs() < 1e-9
        ); // 15.0s > TP

        // 3. Constant-RoR ramp (15.0 °C/min) has zero startup error across all post-TP points.
        let steady_events = [RoastEvent::new("Turning Point", 6.0, 100.0)];
        let steady_samples: Vec<RoastSample> = (0..10)
            .map(|k| {
                let secs = 6.0 + (k as f64) * 3.0;
                sample(secs, Some(100.0 + (15.0 / 60.0) * (secs - 6.0)))
            })
            .collect();
        let steady_plotted = chart_bt_ror_segments(&steady_samples, &steady_events);
        assert_eq!(steady_plotted.len(), 1);
        for &(_, ror) in &steady_plotted[0] {
            assert!((ror - 15.0).abs() < 1e-9);
        }

        // 4. Causal non-jumping guarantee + strong live-tip damping on noisy live BT stream:
        //    Appending new noisy samples NEVER alters any previously plotted RoR point, and
        //    suppresses ±0.4 °C probe glitches (which cause ±16 °C/min raw 3s jumps) by >25x.
        let bt_glitches = [0.0, 0.4, -0.4, 0.35, -0.35, 0.4, -0.3, 0.3];
        let mut live_stream = vec![sample(6.0, Some(105.0))];
        for k in 1..=28 {
            let secs = 6.0 + (k as f64) * 3.0;
            let dt_mins = (secs - 6.0) / 60.0;
            // Smooth declining RoR from 20 -> 10 °C/min + noisy ±0.4 °C thermocouple spikes.
            let smooth_bt = 105.0 + 20.0 * dt_mins - 2.0 * dt_mins * dt_mins;
            let noisy_bt = smooth_bt + bt_glitches[k % bt_glitches.len()];
            live_stream.push(sample(secs, Some(noisy_bt)));
        }

        let mut prev_curve: Vec<(f64, f64)> = Vec::new();
        for end in 2..=live_stream.len() {
            let cur = &chart_bt_ror_segments(&live_stream[..end], &steady_events)[0];
            // Every previously plotted point stays bit-for-bit identical (zero retroactive jumping!).
            assert_eq!(&cur[..prev_curve.len()], &prev_curve[..]);
            prev_curve = cur.clone();
        }

        let raw_post_tp = &bt_ror_segments(&live_stream)[0];
        let roughness = |pts: &[(f64, f64)]| -> f64 {
            pts.windows(3)
                .map(|w| (w[2].1 - 2.0 * w[1].1 + w[0].1).abs())
                .sum()
        };
        let raw_roughness = roughness(raw_post_tp);
        let smooth_roughness = roughness(&prev_curve);
        assert!(
            smooth_roughness * 25.0 < raw_roughness,
            "expected >25x roughness reduction on live noisy BT stream, got raw={raw_roughness:.3}, smooth={smooth_roughness:.3}"
        );
    }

    #[::core::prelude::v1::test]
    fn detects_sudden_bt_drop_across_multiple_2s_and_subsecond_samples_and_identifies_true_peak() {
        let sample = |elapsed_secs: f64, bt: Option<f64>| RoastSample {
            elapsed_secs,
            et: Some(220.0),
            bt,
            inlet: Some(270.0),
        };
        let first_crack = RoastEvent::new("1st Crack", 480.0, 196.0);

        // 1. Realistic 2-second-polled Kapok 501 discharge after 1st Crack:
        //    BT rises during Develop to a 208.0 °C peak at 540s, then rolls over gradually
        //    (-0.4 °C, -0.8 °C, -1.1 °C, -1.2 °C per 2s step — every single step < 1.5 °C!).
        let gradual_2s = vec![
            sample(534.0, Some(207.1)),
            sample(536.0, Some(207.5)),
            sample(538.0, Some(207.8)),
            sample(540.0, Some(208.0)), // True Drop peak!
            sample(542.0, Some(207.6)), // -0.4 °C (cum -0.4)
            sample(544.0, Some(206.8)), // -0.8 °C (cum -1.2)
            sample(546.0, Some(205.7)), // -1.1 °C (cum -2.3 < 2.5 -> not yet)
            sample(548.0, Some(204.5)), // -1.2 °C (cum -3.5 >= 2.5 -> triggers Drop @ 540s, 208.0 °C!)
        ];
        assert_eq!(
            detect_sudden_bt_drop(
                &gradual_2s[..7],
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&first_crack),
            ),
            None
        );
        assert_eq!(
            detect_sudden_bt_drop(
                &gradual_2s,
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&first_crack),
            ),
            Some(SuddenBtDrop {
                peak_time_secs: 540.0,
                peak_bt_c: 208.0,
            })
        );

        // 2. Plateau before Drop picks the most recent sample at the peak (542.0s), not 538.0s.
        let plateau_2s = vec![
            sample(538.0, Some(208.0)),
            sample(540.0, Some(208.0)),
            sample(542.0, Some(208.0)), // Door opens here
            sample(544.0, Some(206.6)),
            sample(546.0, Some(205.2)),
        ];
        assert_eq!(
            detect_sudden_bt_drop(
                &plateau_2s,
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&first_crack),
            ),
            Some(SuddenBtDrop {
                peak_time_secs: 542.0,
                peak_bt_c: 208.0,
            })
        );

        // 3. Works at 1-second and 0.5-second polling intervals too (-0.8 °C/s = -0.4 °C per 0.5s).
        let mut subsecond = vec![sample(500.0, Some(206.0))];
        for k in 1..=7 {
            subsecond.push(sample(500.0 + (k as f64) * 0.5, Some(206.0 - (k as f64) * 0.4)));
        }
        assert_eq!(
            detect_sudden_bt_drop(
                &subsecond,
                0.5,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&first_crack),
            ),
            Some(SuddenBtDrop {
                peak_time_secs: 500.0,
                peak_bt_c: 206.0,
            })
        );

        // 4. Between-poll 1st Crack anchor catches immediate drop after manual 1st Crack click,
        //    while never counting temperature loss from before 1st Crack.
        let fc_between = RoastEvent::new("1st Crack", 11.0, 205.0);
        let immediate_after_fc = vec![
            sample(10.0, Some(205.0)),
            sample(12.0, Some(203.4)),
            sample(14.0, Some(202.1)),
        ];
        assert_eq!(
            detect_sudden_bt_drop(
                &immediate_after_fc,
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&fc_between),
            ),
            Some(SuddenBtDrop {
                peak_time_secs: 11.0,
                peak_bt_c: 205.0,
            })
        );

        let pre_fc_plunge_only = vec![
            sample(2.0, Some(195.0)),
            sample(4.0, Some(160.0)),
            sample(6.0, Some(159.4)), // Only -0.6 °C after fc @ 4.0s (160.0 °C)
        ];
        let fc_at_4s = RoastEvent::new("1st Crack", 4.0, 160.0);
        assert_eq!(
            detect_sudden_bt_drop(
                &pre_fc_plunge_only,
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&fc_at_4s),
            ),
            None
        );

        // 5. Dip-and-rebound does NOT bridge across a real recovery rise.
        let dip_and_rebound = vec![
            sample(500.0, Some(205.0)),
            sample(502.0, Some(203.2)),
            sample(504.0, Some(204.4)), // Rebounded +1.2 °C
            sample(506.0, Some(203.5)), // Only -0.9 °C from 204.4 °C
        ];
        assert_eq!(
            detect_sudden_bt_drop(
                &dip_and_rebound,
                2.0,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(&first_crack),
            ),
            None
        );
    }
}
