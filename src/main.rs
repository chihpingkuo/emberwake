mod chart;
mod kapok;

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::{
    ActiveTheme, GlobalState, Sizable, Size, StyledExt, WindowExt as _,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState, NumberInput},
    label::Label,
    menu::AppMenuBar,
    scroll::ScrollableElement as _,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::chart::{
    AUTO_CHARGE_DROP_WINDOW_SECS, AUTO_DROP_BT_THRESHOLD_C, AUTO_DROP_WINDOW_SECS,
    ChartAxisConfig, LiveBtRorTracker, PhasesConfig, RoastEvent, RoastEventPreset, RoastPhase,
    RoastPhaseMetrics, RoastProfilePlot, RoastSample, SUDDEN_BT_DROP_THRESHOLD_C,
    TURNING_POINT_EVENT_NAME, compute_roast_phases, detect_sudden_bt_drop, detect_turning_point,
    event_accent, find_preset_event, format_event_temp_value, format_minutes_value,
    format_phase_percentage, format_phase_temp_diff, format_phase_time, format_roast_time,
    format_ror, format_temp_value, latest_smoothed_bt_ror, parse_roast_time_input, phase_accent,
    ror_accent,
};
use crate::kapok::{
    BAUD_RATE, DEFAULT_POLL_INTERVAL_SECS, DEFAULT_PORT_NAME, KapokChannel, KapokSerialReader,
    KapokSnapshot, MAX_POLL_INTERVAL_SECS, MIN_POLL_INTERVAL_SECS, POLL_INTERVAL,
    TemperatureSource,
};

actions!(
    emberwake,
    [
        OpenAxisConfig,
        OpenEditEvents,
        OpenPhasesConfig,
        OpenPollingIntervalConfig,
    ]
);

pub(crate) const CONFIG_MENU_LABEL: &str = "Config";
pub(crate) const AXIS_CONFIG_MENU_ITEM_LABEL: &str = "Chart Axis Range...";
pub(crate) const AXIS_CONFIG_DIALOG_TITLE: &str = "Chart Axis Range";
pub(crate) const EDIT_EVENTS_MENU_ITEM_LABEL: &str = "Edit Events...";
pub(crate) const EDIT_EVENTS_DIALOG_TITLE: &str = "Edit Events";
pub(crate) const PHASES_CONFIG_MENU_ITEM_LABEL: &str = "Phases...";
pub(crate) const PHASES_CONFIG_DIALOG_TITLE: &str = "Phases";
pub(crate) const POLLING_INTERVAL_MENU_ITEM_LABEL: &str = "Polling Interval...";
pub(crate) const POLLING_INTERVAL_DIALOG_TITLE: &str = "Polling Interval";

const ROAST_CLOCK_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) fn format_poll_interval_secs(secs: f64) -> String {
    let millis = (secs * 1000.0).round() as u64;
    if millis.is_multiple_of(1000) {
        format!("{}", millis / 1000)
    } else if millis.is_multiple_of(100) {
        format!("{:.1}", millis as f64 / 1000.0)
    } else if millis.is_multiple_of(10) {
        format!("{:.2}", millis as f64 / 1000.0)
    } else {
        format!("{:.3}", millis as f64 / 1000.0)
    }
}

pub(crate) fn format_poll_interval_duration(interval: Duration) -> String {
    format_poll_interval_secs(interval.as_secs_f64())
}

pub(crate) fn parse_poll_interval_input(raw: &str) -> Result<Duration, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Polling interval cannot be empty.".to_string());
    }
    let secs: f64 = trimmed
        .parse()
        .map_err(|_| "Polling interval must be a valid number of seconds.".to_string())?;
    if !secs.is_finite() {
        return Err("Polling interval must be a finite number.".to_string());
    }
    if !(MIN_POLL_INTERVAL_SECS..=MAX_POLL_INTERVAL_SECS).contains(&secs) {
        return Err(format!(
            "Polling interval must be between {} and {} seconds.",
            format_poll_interval_secs(MIN_POLL_INTERVAL_SECS),
            format_poll_interval_secs(MAX_POLL_INTERVAL_SECS),
        ));
    }
    let millis = (secs * 1000.0).round() as u64;
    Ok(Duration::from_millis(millis))
}

fn build_app_menus() -> Vec<Menu> {
    vec![Menu::new(CONFIG_MENU_LABEL).items([
        MenuItem::action(AXIS_CONFIG_MENU_ITEM_LABEL, OpenAxisConfig),
        MenuItem::action(EDIT_EVENTS_MENU_ITEM_LABEL, OpenEditEvents),
        MenuItem::action(PHASES_CONFIG_MENU_ITEM_LABEL, OpenPhasesConfig),
        MenuItem::action(POLLING_INTERVAL_MENU_ITEM_LABEL, OpenPollingIntervalConfig),
    ])]
}

fn configure_app_menus(cx: &mut App) {
    let owned: Vec<OwnedMenu> = build_app_menus().into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
    cx.set_menus(build_app_menus());
}

/// Returns the consistent theme accent color for a thermocouple channel across cards and chart.
pub(crate) fn channel_accent(channel: KapokChannel, cx: &App) -> Hsla {
    match channel {
        KapokChannel::Et => cx.theme().chart_1,
        KapokChannel::Bt => cx.theme().chart_2,
        KapokChannel::Inlet => cx.theme().chart_3,
    }
}

/// Formats a single channel temperature reading for display.
pub(crate) fn format_temperature(reading: Option<&Result<f64, String>>) -> String {
    match reading {
        Some(Ok(temp)) => format!("{temp:.1} °C"),
        Some(Err(_)) | None => "--.- °C".to_string(),
    }
}

/// Formats the secondary subtitle shown under a channel's temperature value.
pub(crate) fn format_channel_subtitle(
    channel: KapokChannel,
    reading: Option<&Result<f64, String>>,
) -> String {
    match reading {
        Some(Err(err)) => err.clone(),
        Some(Ok(_)) | None => channel.description().to_string(),
    }
}

struct AxisConfigForm {
    emberwake: WeakEntity<Emberwake>,
    x_min_input: Entity<InputState>,
    x_max_input: Entity<InputState>,
    y_min_input: Entity<InputState>,
    y_max_input: Entity<InputState>,
    ror_min_input: Entity<InputState>,
    ror_max_input: Entity<InputState>,
    error_message: Option<String>,
    error_inputs: Option<[SharedString; 6]>,
    _subscriptions: Vec<Subscription>,
}

impl AxisConfigForm {
    fn new(
        initial: ChartAxisConfig,
        emberwake: WeakEntity<Emberwake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let x_min_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_minutes_value(initial.x_min_mins))
                .step(0.5)
        });
        let x_max_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_minutes_value(initial.x_max_mins))
                .step(0.5)
        });
        let y_min_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_temp_value(initial.y_min_c))
                .step(10.0)
        });
        let y_max_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_temp_value(initial.y_max_c))
                .step(10.0)
        });
        let ror_min_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_temp_value(initial.ror_min_c_per_min))
                .step(5.0)
        });
        let ror_max_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_temp_value(initial.ror_max_c_per_min))
                .step(5.0)
        });

        let mut subscriptions = Vec::with_capacity(6);
        for input in [
            &x_min_input,
            &x_max_input,
            &y_min_input,
            &y_max_input,
            &ror_min_input,
            &ror_max_input,
        ] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.error_message.take().is_some() {
                    this.error_inputs = None;
                    cx.notify();
                }
            }));
        }

        Self {
            emberwake,
            x_min_input,
            x_max_input,
            y_min_input,
            y_max_input,
            ror_min_input,
            ror_max_input,
            error_message: None,
            error_inputs: None,
            _subscriptions: subscriptions,
        }
    }

    fn current_input_values(&self, cx: &App) -> [SharedString; 6] {
        [
            self.x_min_input.read(cx).value(),
            self.x_max_input.read(cx).value(),
            self.y_min_input.read(cx).value(),
            self.y_max_input.read(cx).value(),
            self.ror_min_input.read(cx).value(),
            self.ror_max_input.read(cx).value(),
        ]
    }

    fn try_apply(&mut self, cx: &mut Context<Self>) -> bool {
        let values = self.current_input_values(cx);
        match ChartAxisConfig::from_inputs(
            &values[0],
            &values[1],
            &values[2],
            &values[3],
            &values[4],
            &values[5],
        ) {
            Ok(config) => {
                self.error_message = None;
                self.error_inputs = None;
                let _ = self.emberwake.update(cx, |app, cx| {
                    app.set_axis_config(config, cx);
                });
                cx.notify();
                true
            }
            Err(err) => {
                self.error_message = Some(err);
                self.error_inputs = Some(values);
                cx.notify();
                false
            }
        }
    }

    fn reset_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = ChartAxisConfig::default();
        self.x_min_input.update(cx, |state, cx| {
            state.set_value(format_minutes_value(defaults.x_min_mins), window, cx);
        });
        self.x_max_input.update(cx, |state, cx| {
            state.set_value(format_minutes_value(defaults.x_max_mins), window, cx);
        });
        self.y_min_input.update(cx, |state, cx| {
            state.set_value(format_temp_value(defaults.y_min_c), window, cx);
        });
        self.y_max_input.update(cx, |state, cx| {
            state.set_value(format_temp_value(defaults.y_max_c), window, cx);
        });
        self.ror_min_input.update(cx, |state, cx| {
            state.set_value(
                format_temp_value(defaults.ror_min_c_per_min),
                window,
                cx,
            );
        });
        self.ror_max_input.update(cx, |state, cx| {
            state.set_value(
                format_temp_value(defaults.ror_max_c_per_min),
                window,
                cx,
            );
        });
        self.error_message = None;
        self.error_inputs = None;
        cx.notify();
    }

    fn render_bound_field(
        field_id: &'static str,
        label_id: &'static str,
        label_text: &'static str,
        a11y_label: &'static str,
        unit_suffix: &'static str,
        state: &Entity<InputState>,
        cx: &App,
    ) -> impl IntoElement {
        v_flex()
            .id(field_id)
            .test_support()
            .flex_1()
            .gap_1()
            .child(
                Label::new(label_text)
                    .id(label_id)
                    .text_xs()
                    .font_medium()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                NumberInput::new(state)
                    .accessibility_label(a11y_label)
                    .suffix(
                        Label::new(unit_suffix)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
    }
}

impl Render for AxisConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .error_inputs
            .as_ref()
            .is_some_and(|snapshot| *snapshot != self.current_input_values(cx))
        {
            self.error_message = None;
            self.error_inputs = None;
        }

        v_flex()
            .id("axis-config-panel")
            .test_support()
            .w_full()
            .gap_3()
            .child(
                Label::new(
                    "Set the visible time (minutes), temperature (°C), and Rate of Rise (°C/min) bounds of the roast profile chart.",
                )
                .id("axis-config-description")
                .text_xs()
                .text_color(cx.theme().muted_foreground),
            )
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Label::new("X-Axis · Roast Time (minutes)")
                            .id("axis-config-x-heading")
                            .text_xs()
                            .font_semibold(),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .child(Self::render_bound_field(
                                "x-min-field",
                                "x-min-label",
                                "Minimum",
                                "X-Axis Min (minutes)",
                                "min",
                                &self.x_min_input,
                                cx,
                            ))
                            .child(Self::render_bound_field(
                                "x-max-field",
                                "x-max-label",
                                "Maximum",
                                "X-Axis Max (minutes)",
                                "min",
                                &self.x_max_input,
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Label::new("Y-Axis · Temperature (°C)")
                            .id("axis-config-y-heading")
                            .text_xs()
                            .font_semibold(),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .child(Self::render_bound_field(
                                "y-min-field",
                                "y-min-label",
                                "Minimum",
                                "Y-Axis Min (°C)",
                                "°C",
                                &self.y_min_input,
                                cx,
                            ))
                            .child(Self::render_bound_field(
                                "y-max-field",
                                "y-max-label",
                                "Maximum",
                                "Y-Axis Max (°C)",
                                "°C",
                                &self.y_max_input,
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Label::new("2nd Y-Axis · RoR (°C/min)")
                            .id("axis-config-ror-heading")
                            .text_xs()
                            .font_semibold(),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .child(Self::render_bound_field(
                                "ror-min-field",
                                "ror-min-label",
                                "Minimum",
                                "RoR Axis Min (°C/min)",
                                "°C/min",
                                &self.ror_min_input,
                                cx,
                            ))
                            .child(Self::render_bound_field(
                                "ror-max-field",
                                "ror-max-label",
                                "Maximum",
                                "RoR Axis Max (°C/min)",
                                "°C/min",
                                &self.ror_max_input,
                                cx,
                            )),
                    ),
            )
            .when_some(self.error_message.clone(), |this, err| {
                this.child(
                    Label::new(err)
                        .id("axis-config-error")
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
    }
}

struct EventDraftRow {
    row_id: usize,
    name_input: Entity<InputState>,
    time_input: Entity<InputState>,
    temp_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

struct EditEventsForm {
    emberwake: WeakEntity<Emberwake>,
    rows: Vec<EventDraftRow>,
    next_row_id: usize,
    default_time_secs: f64,
    default_temp_c: f64,
    error_message: Option<String>,
    error_inputs: Option<Vec<[SharedString; 3]>>,
}

impl EditEventsForm {
    fn new(
        initial_events: &[RoastEvent],
        default_time_secs: f64,
        default_temp_c: f64,
        emberwake: WeakEntity<Emberwake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            emberwake,
            rows: Vec::with_capacity(initial_events.len()),
            next_row_id: 0,
            default_time_secs,
            default_temp_c,
            error_message: None,
            error_inputs: None,
        };
        for event in initial_events {
            let row = this.build_row(event, window, cx);
            this.rows.push(row);
        }
        this
    }

    fn current_input_values(&self, cx: &App) -> Vec<[SharedString; 3]> {
        self.rows
            .iter()
            .map(|row| {
                [
                    row.name_input.read(cx).value(),
                    row.time_input.read(cx).value(),
                    row.temp_input.read(cx).value(),
                ]
            })
            .collect()
    }

    fn set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.error_inputs = Some(self.current_input_values(cx));
        self.error_message = Some(msg);
        cx.notify();
    }

    fn clear_error(&mut self) {
        self.error_message = None;
        self.error_inputs = None;
    }

    fn build_row(
        &mut self,
        event: &RoastEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> EventDraftRow {
        let row_id = self.next_row_id;
        self.next_row_id += 1;

        let name_input = cx.new(|cx| InputState::new(window, cx).default_value(event.name.clone()));
        let time_input = cx.new(|cx| {
            InputState::new(window, cx).default_value(format_roast_time(event.time_secs))
        });
        let temp_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_event_temp_value(event.temperature_c))
                .step(0.5)
        });

        let mut subscriptions = Vec::with_capacity(3);
        for input in [&name_input, &time_input, &temp_input] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.error_message.take().is_some() {
                    this.error_inputs = None;
                    cx.notify();
                }
            }));
        }

        EventDraftRow {
            row_id,
            name_input,
            time_input,
            temp_input,
            _subscriptions: subscriptions,
        }
    }

    fn next_default_event_name(&self, cx: &App) -> String {
        for preset in RoastEventPreset::ALL {
            let exists = self.rows.iter().any(|row| {
                row.name_input
                    .read(cx)
                    .value()
                    .trim()
                    .eq_ignore_ascii_case(preset.label())
            });
            if !exists {
                return preset.label().to_string();
            }
        }
        format!("Event {}", self.rows.len() + 1)
    }

    fn add_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default_event = RoastEvent::new(
            self.next_default_event_name(cx),
            self.default_time_secs,
            self.default_temp_c,
        );
        let row = self.build_row(&default_event, window, cx);
        let focus = row.name_input.focus_handle(cx);
        self.rows.push(row);
        self.clear_error();
        focus.focus(window, cx);
        cx.notify();
    }

    fn remove_row(&mut self, row_id: usize, cx: &mut Context<Self>) {
        self.rows.retain(|r| r.row_id != row_id);
        self.clear_error();
        cx.notify();
    }

    fn clear_all(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        self.clear_error();
        cx.notify();
    }

    fn try_apply(&mut self, cx: &mut Context<Self>) -> bool {
        let mut parsed_events = Vec::with_capacity(self.rows.len());
        for (idx, row) in self.rows.iter().enumerate() {
            let num = idx + 1;
            let name = row.name_input.read(cx).value().trim().to_string();
            if name.is_empty() {
                self.set_error(format!("Event #{num}: name cannot be empty."), cx);
                return false;
            }

            let raw_time = row.time_input.read(cx).value();
            let time_secs = match parse_roast_time_input(&raw_time) {
                Ok(secs) => secs,
                Err(reason) => {
                    self.set_error(format!("Event #{num}: {reason}"), cx);
                    return false;
                }
            };

            let raw_temp = row.temp_input.read(cx).value();
            let Some(temperature_c) = raw_temp
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
            else {
                self.set_error(
                    format!("Event #{num}: enter a valid temperature (°C)."),
                    cx,
                );
                return false;
            };

            parsed_events.push(RoastEvent::new(name, time_secs, temperature_c));
        }

        parsed_events.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
        self.clear_error();
        let _ = self.emberwake.update(cx, |app, cx| {
            app.set_events(parsed_events, cx);
        });
        cx.notify();
        true
    }
}

impl Render for EditEventsForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .error_inputs
            .as_ref()
            .is_some_and(|snapshot| *snapshot != self.current_input_values(cx))
        {
            self.clear_error();
        }

        let has_rows = !self.rows.is_empty();

        v_flex()
            .id("edit-events-panel")
            .test_support()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new(
                            "Edit marked roasting events (name, MM:SS time, and °C temperature).",
                        )
                        .id("edit-events-description")
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        Button::new("edit-events-add")
                            .secondary()
                            .with_size(Size::Small)
                            .label("+ Add Event")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_event(window, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .when(!has_rows, |this| {
                        this.child(
                            Label::new(
                                "No roasting events marked yet. Click + Add Event above or use the bottom event buttons.",
                            )
                            .id("edit-events-empty")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .when(has_rows, |this| {
                        let rows_elements: Vec<AnyElement> = self
                            .rows
                            .iter()
                            .map(|row| {
                                let row_id = row.row_id;
                                h_flex()
                                    .id(("edit-event-row", row_id))
                                    .test_support()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id(("event-name-field", row_id))
                                            .test_support()
                                            .flex_1()
                                            .min_w(px(120.))
                                            .child(
                                                Input::new(&row.name_input)
                                                    .aria_label("Event Name"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("event-time-field", row_id))
                                            .test_support()
                                            .w(px(96.))
                                            .flex_shrink_0()
                                            .child(
                                                Input::new(&row.time_input)
                                                    .aria_label("Event Time (MM:SS)"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("event-temp-field", row_id))
                                            .test_support()
                                            .w(px(136.))
                                            .flex_shrink_0()
                                            .child(
                                                NumberInput::new(&row.temp_input)
                                                    .accessibility_label("Event Temperature (°C)")
                                                    .suffix(
                                                        Label::new("°C")
                                                            .text_xs()
                                                            .text_color(
                                                                cx.theme().muted_foreground,
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div().w(px(64.)).flex_shrink_0().child(
                                            Button::new(("event-delete-btn", row_id))
                                                .ghost()
                                                .with_size(Size::Small)
                                                .label("Delete")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_row(row_id, cx);
                                                })),
                                        ),
                                    )
                                    .into_any_element()
                            })
                            .collect();

                        this.child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(
                                    Label::new("Name")
                                        .flex_1()
                                        .min_w(px(120.))
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    Label::new("Time (MM:SS)")
                                        .w(px(96.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    Label::new("Temperature")
                                        .w(px(136.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(div().w(px(64.)).flex_shrink_0()),
                        )
                        .child(
                            v_flex()
                                .id("edit-events-rows")
                                .w_full()
                                .max_h(px(280.))
                                .gap_2()
                                .overflow_y_scrollbar()
                                .children(rows_elements),
                        )
                    }),
            )
            .when_some(self.error_message.clone(), |this, err| {
                this.child(
                    Label::new(err)
                        .id("edit-events-error")
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
    }
}

struct PhasesConfigForm {
    emberwake: WeakEntity<Emberwake>,
    auto_charge: bool,
    auto_dry_end: bool,
    dry_end_temp_input: Entity<InputState>,
    auto_drop: bool,
    error_message: Option<String>,
    error_temp_input: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl PhasesConfigForm {
    fn new(
        initial: PhasesConfig,
        emberwake: WeakEntity<Emberwake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dry_end_temp_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_temp_value(initial.dry_end_temp_c))
                .step(1.0)
        });

        let subscription = cx.subscribe(&dry_end_temp_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.error_message.take().is_some() {
                this.error_temp_input = None;
                cx.notify();
            }
        });

        Self {
            emberwake,
            auto_charge: initial.auto_charge,
            auto_dry_end: initial.auto_dry_end,
            dry_end_temp_input,
            auto_drop: initial.auto_drop,
            error_message: None,
            error_temp_input: None,
            _subscriptions: vec![subscription],
        }
    }

    fn try_apply(&mut self, cx: &mut Context<Self>) -> bool {
        let raw_temp = self.dry_end_temp_input.read(cx).value();
        match PhasesConfig::from_inputs(
            self.auto_charge,
            self.auto_dry_end,
            &raw_temp,
            self.auto_drop,
        ) {
            Ok(config) => {
                self.error_message = None;
                self.error_temp_input = None;
                let _ = self.emberwake.update(cx, |app, cx| {
                    app.set_phases_config(config, cx);
                });
                cx.notify();
                true
            }
            Err(err) => {
                self.error_message = Some(err);
                self.error_temp_input = Some(raw_temp);
                cx.notify();
                false
            }
        }
    }

    fn reset_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = PhasesConfig::default();
        self.auto_charge = defaults.auto_charge;
        self.auto_dry_end = defaults.auto_dry_end;
        self.auto_drop = defaults.auto_drop;
        self.dry_end_temp_input.update(cx, |state, cx| {
            state.set_value(format_temp_value(defaults.dry_end_temp_c), window, cx);
        });
        self.error_message = None;
        self.error_temp_input = None;
        cx.notify();
    }
}

impl Render for PhasesConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .error_temp_input
            .as_ref()
            .is_some_and(|snapshot| *snapshot != self.dry_end_temp_input.read(cx).value())
        {
            self.error_message = None;
            self.error_temp_input = None;
        }

        v_flex()
            .id("phases-config-panel")
            .test_support()
            .w_full()
            .gap_3()
            .child(
                Label::new(
                    "Configure automatic roasting milestone event detection based on Bean Temperature (BT).",
                )
                .id("phases-config-description")
                .text_xs()
                .text_color(cx.theme().muted_foreground),
            )
            .child(
                v_flex()
                    .id("phases-charge-section")
                    .test_support()
                    .w_full()
                    .p_3()
                    .gap_1p5()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Checkbox::new("phases-auto-charge-checkbox")
                            .label("Automatic Charge detection")
                            .checked(self.auto_charge)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.auto_charge = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Label::new(
                            "Auto-generates the Charge event (00:00) when Bean Temperature drops suddenly.",
                        )
                        .id("phases-auto-charge-hint")
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                v_flex()
                    .id("phases-dry-end-section")
                    .test_support()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Checkbox::new("phases-auto-dry-end-checkbox")
                            .label("Automatic Dry End detection")
                            .checked(self.auto_dry_end)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.auto_dry_end = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Label::new(
                            "Auto-generates the Dry End event when Bean Temperature reaches the target temperature.",
                        )
                        .id("phases-auto-dry-end-hint")
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                Label::new("Target Dry End Temperature")
                                    .id("dry-end-temp-label")
                                    .text_xs()
                                    .font_medium()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .id("dry-end-temp-field")
                                    .test_support()
                                    .w(px(156.))
                                    .flex_shrink_0()
                                    .child(
                                        NumberInput::new(&self.dry_end_temp_input)
                                            .accessibility_label(
                                                "Target Dry End Temperature (°C)",
                                            )
                                            .suffix(
                                                Label::new("°C")
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("phases-drop-section")
                    .test_support()
                    .w_full()
                    .p_3()
                    .gap_1p5()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Checkbox::new("phases-auto-drop-checkbox")
                            .label("Automatic Drop detection")
                            .checked(self.auto_drop)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.auto_drop = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Label::new(
                            "Auto-generates the Drop event when Bean Temperature drops suddenly (only after 1st Crack).",
                        )
                        .id("phases-auto-drop-hint")
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                    ),
            )
            .when_some(self.error_message.clone(), |this, err| {
                this.child(
                    Label::new(err)
                        .id("phases-config-error")
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
    }
}

struct PollingIntervalConfigForm {
    emberwake: WeakEntity<Emberwake>,
    interval_input: Entity<InputState>,
    error_message: Option<String>,
    error_input: Option<SharedString>,
    _subscription: Subscription,
}

impl PollingIntervalConfigForm {
    fn new(
        initial: Duration,
        emberwake: WeakEntity<Emberwake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let interval_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_poll_interval_duration(initial))
                .step(0.5)
        });

        let subscription = cx.subscribe(&interval_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.error_message.take().is_some() {
                this.error_input = None;
                cx.notify();
            }
        });

        Self {
            emberwake,
            interval_input,
            error_message: None,
            error_input: None,
            _subscription: subscription,
        }
    }

    fn current_input_value(&self, cx: &App) -> SharedString {
        self.interval_input.read(cx).value()
    }

    fn try_apply(&mut self, cx: &mut Context<Self>) -> bool {
        let raw_val = self.current_input_value(cx);
        match parse_poll_interval_input(&raw_val) {
            Ok(interval) => {
                self.error_message = None;
                self.error_input = None;
                let _ = self.emberwake.update(cx, |app, cx| {
                    app.set_poll_interval(interval, cx);
                });
                cx.notify();
                true
            }
            Err(err) => {
                self.error_message = Some(err);
                self.error_input = Some(raw_val);
                cx.notify();
                false
            }
        }
    }

    fn reset_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.interval_input.update(cx, |state, cx| {
            state.set_value(
                format_poll_interval_secs(DEFAULT_POLL_INTERVAL_SECS),
                window,
                cx,
            );
        });
        self.error_message = None;
        self.error_input = None;
        cx.notify();
    }
}

impl Render for PollingIntervalConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .error_input
            .as_ref()
            .is_some_and(|snapshot| *snapshot != self.current_input_value(cx))
        {
            self.error_message = None;
            self.error_input = None;
        }

        v_flex()
            .id("polling-interval-panel")
            .test_support()
            .w_full()
            .gap_3()
            .child(
                Label::new(
                    "Set how often Emberwake polls thermocouple temperature readings (0.5 to 60 seconds).",
                )
                .id("polling-interval-description")
                .text_xs()
                .text_color(cx.theme().muted_foreground),
            )
            .child(
                h_flex()
                    .w_full()
                    .p_3()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        Label::new("Polling Interval")
                            .id("polling-interval-label")
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .id("polling-interval-field")
                            .test_support()
                            .w(px(156.))
                            .flex_shrink_0()
                            .child(
                                NumberInput::new(&self.interval_input)
                                    .accessibility_label("Polling Interval (seconds)")
                                    .suffix(
                                        Label::new("s")
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            ),
                    ),
            )
            .when_some(self.error_message.clone(), |this, err| {
                this.child(
                    Label::new(err)
                        .id("polling-interval-error")
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppState {
    Idle,
    Connected,
    Recording,
}

impl AppState {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connected => "Connected",
            Self::Recording => "Recording",
        }
    }
}

struct Emberwake {
    focus_handle: FocusHandle,
    menu_bar: Entity<AppMenuBar>,
    axis_config: ChartAxisConfig,
    phases_config: PhasesConfig,
    poll_interval: Duration,
    state: AppState,
    poll_session_id: u64,
    roast_session_id: u64,
    recording_started_at: Option<Instant>,
    last_poll_started_at: Option<Instant>,
    elapsed_secs: u64,
    charge_offset_secs: f64,
    sample_count: u64,
    latest: Option<KapokSnapshot>,
    live_bt_origin: Option<Instant>,
    live_ror_tracker: LiveBtRorTracker,
    samples: Vec<RoastSample>,
    events: Vec<RoastEvent>,
    source: Arc<Mutex<Box<dyn TemperatureSource>>>,
    poll_task: Option<Task<()>>,
    timer_task: Option<Task<()>>,
}

impl Emberwake {
    fn normalize_zero(value: f64) -> f64 {
        if !value.is_finite() || value.abs() < 1e-9 {
            0.0
        } else {
            value
        }
    }

    fn new(cx: &mut Context<Self>) -> Self {
        Self::with_source(Box::new(KapokSerialReader::com3()), cx)
    }

    fn with_source(source: Box<dyn TemperatureSource>, cx: &mut Context<Self>) -> Self {
        configure_app_menus(cx);
        let focus_handle = cx.focus_handle();
        let menu_bar = AppMenuBar::new(cx);
        Self {
            focus_handle,
            menu_bar,
            axis_config: ChartAxisConfig::default(),
            phases_config: PhasesConfig::default(),
            poll_interval: POLL_INTERVAL,
            state: AppState::Idle,
            poll_session_id: 0,
            roast_session_id: 0,
            recording_started_at: None,
            last_poll_started_at: None,
            elapsed_secs: 0,
            charge_offset_secs: 0.0,
            sample_count: 0,
            latest: None,
            live_bt_origin: None,
            live_ror_tracker: LiveBtRorTracker::default(),
            samples: Vec::new(),
            events: Vec::new(),
            source: Arc::new(Mutex::new(source)),
            poll_task: None,
            timer_task: None,
        }
    }

    /// Current roast time in seconds relative to `Charge` (`00:00`), or since `Start` before `Charge`.
    fn roast_time_secs(&self) -> f64 {
        Self::normalize_zero((self.elapsed_secs as f64) - self.charge_offset_secs)
    }

    /// Shifts the roast clock origin by `delta_secs` so the `Charge` timestamp becomes `00:00`
    /// and all prior samples/events are rebased to negative timestamps.
    fn rebase_roast_time(&mut self, delta_secs: f64) {
        if !delta_secs.is_finite() || delta_secs.abs() < 1e-9 {
            return;
        }
        self.charge_offset_secs = Self::normalize_zero(self.charge_offset_secs + delta_secs);
        for sample in &mut self.samples {
            sample.elapsed_secs = Self::normalize_zero(sample.elapsed_secs - delta_secs);
        }
        for event in &mut self.events {
            event.time_secs = Self::normalize_zero(event.time_secs - delta_secs);
        }
    }

    fn set_axis_config(&mut self, axis_config: ChartAxisConfig, cx: &mut Context<Self>) {
        if self.axis_config != axis_config {
            self.axis_config = axis_config;
            cx.notify();
        }
    }

    fn set_phases_config(&mut self, phases_config: PhasesConfig, cx: &mut Context<Self>) {
        if self.phases_config != phases_config {
            self.phases_config = phases_config;
            cx.notify();
        }
    }

    fn set_poll_interval(&mut self, poll_interval: Duration, cx: &mut Context<Self>) {
        if self.poll_interval == poll_interval {
            return;
        }
        self.poll_interval = poll_interval;

        println!(
            "Polling interval updated: {}s",
            format_poll_interval_duration(poll_interval)
        );

        if self.state != AppState::Idle {
            let now = cx.background_executor().now();
            let next_poll_at = self
                .last_poll_started_at
                .map_or(now, |last| (last + poll_interval).max(now));
            self.start_polling(next_poll_at, cx);
        }
        cx.notify();
    }

    fn set_events(&mut self, mut events: Vec<RoastEvent>, cx: &mut Context<Self>) {
        let has_roast_progress = self.state == AppState::Recording
            || self.elapsed_secs > 0
            || !self.samples.is_empty();
        if has_roast_progress
            && let Some(charge_time_secs) = events
                .iter()
                .find(|ev| {
                    ev.name
                        .trim()
                        .eq_ignore_ascii_case(RoastEventPreset::Charge.label())
                })
                .map(|ev| ev.time_secs)
            && charge_time_secs.is_finite()
            && charge_time_secs.abs() >= 1e-9
            && charge_time_secs <= self.roast_time_secs()
        {
            self.charge_offset_secs =
                Self::normalize_zero(self.charge_offset_secs + charge_time_secs);
            for sample in &mut self.samples {
                sample.elapsed_secs =
                    Self::normalize_zero(sample.elapsed_secs - charge_time_secs);
            }
            for event in &mut events {
                event.time_secs = Self::normalize_zero(event.time_secs - charge_time_secs);
            }
            self.events = events;
            cx.notify();
            return;
        }

        if self.events != events {
            self.events = events;
            cx.notify();
        }
    }

    fn current_roast_temperature_c(&self) -> Option<f64> {
        let finite_ok =
            |res: &Result<f64, String>| res.as_ref().ok().copied().filter(|v| v.is_finite());

        if let Some(snap) = &self.latest
            && let Some(bt) = finite_ok(&snap.bt)
        {
            return Some(bt);
        }
        if let Some(bt) = self.samples.iter().rev().find_map(|s| s.bt) {
            return Some(bt);
        }
        if let Some(snap) = &self.latest
            && let Some(fallback) = finite_ok(&snap.et).or_else(|| finite_ok(&snap.inlet))
        {
            return Some(fallback);
        }
        if let Some(fallback) = self
            .samples
            .iter()
            .rev()
            .find_map(|s| s.et.or(s.inlet))
        {
            return Some(fallback);
        }
        None
    }

    fn current_event_temperature_c(&self) -> f64 {
        self.current_roast_temperature_c().unwrap_or(0.0)
    }

    fn has_event_named(&self, name: &str) -> bool {
        self.events
            .iter()
            .any(|ev| ev.name.trim().eq_ignore_ascii_case(name.trim()))
    }

    fn mark_preset_event(&mut self, preset: RoastEventPreset, cx: &mut Context<Self>) {
        if self.state == AppState::Recording
            && let Some(started_at) = self.recording_started_at
        {
            let live_secs = cx
                .background_executor()
                .now()
                .saturating_duration_since(started_at)
                .as_secs();
            self.elapsed_secs = self.elapsed_secs.max(live_secs);
        }

        let name = preset.label();
        let temperature_c = self.current_event_temperature_c();
        let time_secs = if preset == RoastEventPreset::Charge {
            let charge_delta = self.roast_time_secs();
            self.rebase_roast_time(charge_delta);
            0.0
        } else {
            self.roast_time_secs()
        };

        if let Some(existing) = self
            .events
            .iter_mut()
            .find(|ev| ev.name.trim().eq_ignore_ascii_case(name))
        {
            existing.time_secs = time_secs;
            existing.temperature_c = temperature_c;
        } else {
            self.events
                .push(RoastEvent::new(name, time_secs, temperature_c));
        }
        self.events
            .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));

        println!(
            "Roast event marked: {} @ {} ({:.1} °C)",
            name,
            format_roast_time(time_secs),
            temperature_c
        );
        cx.notify();
    }

    fn on_open_edit_events(
        &mut self,
        _: &OpenEditEvents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_edit_events_dialog(window, cx);
    }

    fn open_edit_events_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }

        let initial_events = self.events.clone();
        let default_time_secs = self.roast_time_secs();
        let default_temp_c = self.current_event_temperature_c();
        let emberwake = cx.weak_entity();
        let form = cx.new(|cx| {
            EditEventsForm::new(
                &initial_events,
                default_time_secs,
                default_temp_c,
                emberwake,
                window,
                cx,
            )
        });
        let first_input = form
            .read(cx)
            .rows
            .first()
            .map(|row| row.name_input.clone());
        let initial_focus = Cell::new(true);

        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false)
                && let Some(input) = &first_input
            {
                input.focus_handle(cx).focus(window, cx);
            }

            let form_for_ok = form.clone();
            let form_for_clear = form.clone();
            let form_for_apply = form.clone();

            dialog
                .title(EDIT_EVENTS_DIALOG_TITLE)
                .w(px(640.))
                .on_ok(move |_, _, cx| form_for_ok.update(cx, |f, cx| f.try_apply(cx)))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .w_full()
                        .justify_between()
                        .child(
                            Button::new("edit-events-clear")
                                .ghost()
                                .label("Clear All")
                                .on_click(move |_, _, cx| {
                                    form_for_clear.update(cx, |f, cx| f.clear_all(cx));
                                }),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("edit-events-cancel")
                                        .label("Cancel")
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("edit-events-apply")
                                        .primary()
                                        .label("Apply")
                                        .on_click(move |_, window, cx| {
                                            if form_for_apply.update(cx, |f, cx| f.try_apply(cx)) {
                                                window.close_dialog(cx);
                                            }
                                        }),
                                ),
                        ),
                )
        });
    }

    fn on_open_phases_config(
        &mut self,
        _: &OpenPhasesConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_phases_config_dialog(window, cx);
    }

    fn open_phases_config_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }

        let initial = self.phases_config;
        let emberwake = cx.weak_entity();
        let form = cx.new(|cx| PhasesConfigForm::new(initial, emberwake, window, cx));
        let temp_input = form.read(cx).dry_end_temp_input.clone();
        let initial_focus = Cell::new(true);

        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                temp_input.focus_handle(cx).focus(window, cx);
            }

            let form_for_ok = form.clone();
            let form_for_reset = form.clone();
            let form_for_apply = form.clone();

            dialog
                .title(PHASES_CONFIG_DIALOG_TITLE)
                .w(px(500.))
                .on_ok(move |_, _, cx| form_for_ok.update(cx, |f, cx| f.try_apply(cx)))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .w_full()
                        .justify_between()
                        .child(
                            Button::new("phases-config-reset")
                                .ghost()
                                .label("Reset Defaults")
                                .on_click(move |_, window, cx| {
                                    form_for_reset.update(cx, |f, cx| f.reset_defaults(window, cx));
                                }),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("phases-config-cancel")
                                        .label("Cancel")
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("phases-config-apply")
                                        .primary()
                                        .label("Apply")
                                        .on_click(move |_, window, cx| {
                                            if form_for_apply.update(cx, |f, cx| f.try_apply(cx)) {
                                                window.close_dialog(cx);
                                            }
                                        }),
                                ),
                        ),
                )
        });
    }

    fn on_open_axis_config(
        &mut self,
        _: &OpenAxisConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_axis_config_dialog(window, cx);
    }

    fn on_open_polling_interval_config(
        &mut self,
        _: &OpenPollingIntervalConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_polling_interval_dialog(window, cx);
    }

    fn open_polling_interval_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }

        let initial = self.poll_interval;
        let emberwake = cx.weak_entity();
        let form = cx.new(|cx| PollingIntervalConfigForm::new(initial, emberwake, window, cx));
        let interval_input = form.read(cx).interval_input.clone();
        let initial_focus = Cell::new(true);

        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                interval_input.focus_handle(cx).focus(window, cx);
            }

            let form_for_ok = form.clone();
            let form_for_reset = form.clone();
            let form_for_apply = form.clone();

            dialog
                .title(POLLING_INTERVAL_DIALOG_TITLE)
                .w(px(420.))
                .on_ok(move |_, _, cx| form_for_ok.update(cx, |f, cx| f.try_apply(cx)))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .w_full()
                        .justify_between()
                        .child(
                            Button::new("polling-interval-reset")
                                .ghost()
                                .label("Reset Defaults")
                                .on_click(move |_, window, cx| {
                                    form_for_reset.update(cx, |f, cx| f.reset_defaults(window, cx));
                                }),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("polling-interval-cancel")
                                        .label("Cancel")
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("polling-interval-apply")
                                        .primary()
                                        .label("Apply")
                                        .on_click(move |_, window, cx| {
                                            if form_for_apply.update(cx, |f, cx| f.try_apply(cx)) {
                                                window.close_dialog(cx);
                                            }
                                        }),
                                ),
                        ),
                )
        });
    }

    fn open_axis_config_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }

        let initial = self.axis_config;
        let emberwake = cx.weak_entity();
        let form = cx.new(|cx| AxisConfigForm::new(initial, emberwake, window, cx));
        let first_input = form.read(cx).x_min_input.clone();
        let initial_focus = Cell::new(true);

        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                first_input.focus_handle(cx).focus(window, cx);
            }

            let form_for_ok = form.clone();
            let form_for_reset = form.clone();
            let form_for_apply = form.clone();

            dialog
                .title(AXIS_CONFIG_DIALOG_TITLE)
                .w(px(480.))
                .on_ok(move |_, _, cx| form_for_ok.update(cx, |f, cx| f.try_apply(cx)))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .w_full()
                        .justify_between()
                        .child(
                            Button::new("axis-config-reset")
                                .ghost()
                                .label("Reset Defaults")
                                .on_click(move |_, window, cx| {
                                    form_for_reset.update(cx, |f, cx| f.reset_defaults(window, cx));
                                }),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("axis-config-cancel")
                                        .label("Cancel")
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("axis-config-apply")
                                        .primary()
                                        .label("Apply")
                                        .on_click(move |_, window, cx| {
                                            if form_for_apply.update(cx, |f, cx| f.try_apply(cx)) {
                                                window.close_dialog(cx);
                                            }
                                        }),
                                ),
                        ),
                )
        });
    }

    fn render_menu_bar(&self, cx: &App) -> impl IntoElement {
        h_flex()
            .id("menu-bar")
            .test_support()
            .w_full()
            .h(px(28.))
            .flex_shrink_0()
            .px_2()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().title_bar)
            .child(self.menu_bar.clone())
    }

    fn start_polling(&mut self, first_poll_at: Instant, cx: &mut Context<Self>) {
        self.poll_session_id = self.poll_session_id.wrapping_add(1);
        let poll_session = self.poll_session_id;
        let poll_interval = self.poll_interval;
        let source = Arc::clone(&self.source);

        self.poll_task = Some(cx.spawn(async move |this, cx| {
            let initial_now = cx.background_executor().now();
            if first_poll_at > initial_now {
                cx.background_executor()
                    .timer(first_poll_at.saturating_duration_since(initial_now))
                    .await;
                let still_active = this
                    .read_with(cx, |view, _| {
                        view.state != AppState::Idle && view.poll_session_id == poll_session
                    })
                    .unwrap_or(false);
                if !still_active {
                    return;
                }
            }

            let mut scheduled_at = first_poll_at;
            let mut next_deadline = first_poll_at + poll_interval;
            loop {
                let reader = Arc::clone(&source);
                let bg_exec = cx.background_executor().clone();
                let (snapshot, poll_started_at) = cx
                    .background_executor()
                    .spawn(async move {
                        #[cfg(test)]
                        {
                            let started_and_delay = reader
                                .lock()
                                .ok()
                                .map(|mut g| (bg_exec.now(), g.simulated_read_delay()));
                            if let Some((started, delay)) = started_and_delay
                                && !delay.is_zero()
                            {
                                bg_exec.timer(delay).await;
                                let snap = match reader.lock() {
                                    Ok(mut guard) => guard.read_temperatures(),
                                    Err(_) => KapokSnapshot::port_failure(
                                        DEFAULT_PORT_NAME,
                                        "Reader lock poisoned",
                                    ),
                                };
                                return (snap, started);
                            }
                        }

                        match reader.lock() {
                            Ok(mut guard) => {
                                let started = bg_exec.now();
                                (guard.read_temperatures(), started)
                            }
                            Err(_) => (
                                KapokSnapshot::port_failure(
                                    DEFAULT_PORT_NAME,
                                    "Reader lock poisoned",
                                ),
                                bg_exec.now(),
                            ),
                        }
                    })
                    .await;

                let sample_started_at = poll_started_at.max(scheduled_at);
                let poll_completed_at = cx.background_executor().now().max(sample_started_at);

                let should_continue = this
                    .update(cx, |view, cx| {
                        if view.state == AppState::Idle || view.poll_session_id != poll_session {
                            return false;
                        }
                        view.last_poll_started_at = Some(sample_started_at);
                        view.apply_snapshot(snapshot, sample_started_at, poll_completed_at);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);

                if !should_continue {
                    break;
                }

                let now = cx.background_executor().now();
                while next_deadline <= now {
                    next_deadline += poll_interval;
                }
                let wait = next_deadline.saturating_duration_since(now);
                cx.background_executor().timer(wait).await;
                scheduled_at = next_deadline;
                next_deadline += poll_interval;
            }
        }));
    }

    fn start_roast_timer(&mut self, started_at: Instant, cx: &mut Context<Self>) {
        self.roast_session_id = self.roast_session_id.wrapping_add(1);
        let roast_session = self.roast_session_id;

        self.timer_task = Some(cx.spawn(async move |this, cx| {
            let mut next_deadline = started_at + ROAST_CLOCK_INTERVAL;
            loop {
                let now = cx.background_executor().now();
                while next_deadline <= now {
                    next_deadline += ROAST_CLOCK_INTERVAL;
                }
                let wait = next_deadline.saturating_duration_since(now);
                cx.background_executor().timer(wait).await;
                let fired_deadline = next_deadline;
                next_deadline += ROAST_CLOCK_INTERVAL;

                let tick_now = cx.background_executor().now().max(fired_deadline);
                let actual_secs = tick_now.saturating_duration_since(started_at).as_secs();

                let should_continue = this
                    .update(cx, |view, cx| {
                        if view.state != AppState::Recording
                            || view.roast_session_id != roast_session
                        {
                            return false;
                        }
                        view.elapsed_secs = view.elapsed_secs.max(actual_secs);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);

                if !should_continue {
                    break;
                }
            }
        }));
    }

    /// Transitions `Idle -> Connected` when the `'On'` button is clicked.
    fn turn_on(&mut self, cx: &mut Context<Self>) {
        if self.state != AppState::Idle {
            return;
        }
        self.state = AppState::Connected;
        self.last_poll_started_at = None;
        self.live_bt_origin = None;
        self.live_ror_tracker.reset();
        println!(
            "Connection: On (polling {} @ {} 8N1 every {}s)",
            DEFAULT_PORT_NAME,
            BAUD_RATE,
            format_poll_interval_duration(self.poll_interval)
        );
        let now = cx.background_executor().now();
        self.start_polling(now, cx);
        cx.notify();
    }

    /// Transitions `Connected -> Idle` when the `'Off'` button is clicked.
    fn turn_off(&mut self, cx: &mut Context<Self>) {
        if self.state != AppState::Connected {
            return;
        }
        self.state = AppState::Idle;
        self.poll_session_id = self.poll_session_id.wrapping_add(1);
        self.roast_session_id = self.roast_session_id.wrapping_add(1);
        self.recording_started_at = None;
        self.last_poll_started_at = None;
        self.poll_task = None;
        self.timer_task = None;
        self.latest = None;
        self.live_bt_origin = None;
        self.live_ror_tracker.reset();

        let source = Arc::clone(&self.source);
        cx.background_executor()
            .spawn(async move {
                if let Ok(mut guard) = source.lock() {
                    guard.close();
                }
            })
            .detach();

        println!("Connection: Off (Idle)");
        cx.notify();
    }

    /// Transitions `Connected -> Recording` when the `'Start'` button is clicked.
    fn start_recording(&mut self, cx: &mut Context<Self>) {
        if self.state != AppState::Connected {
            return;
        }
        let started_at = cx.background_executor().now();
        self.state = AppState::Recording;
        self.recording_started_at = Some(started_at);
        self.last_poll_started_at = None;
        self.elapsed_secs = 0;
        self.charge_offset_secs = 0.0;
        self.sample_count = 0;
        self.live_bt_origin = Some(started_at);
        self.live_ror_tracker.reset();
        self.samples.clear();
        self.events.clear();

        println!(
            "Roast recording: started (saving & plotting {} @ {} 8N1 every {}s)",
            DEFAULT_PORT_NAME,
            BAUD_RATE,
            format_poll_interval_duration(self.poll_interval)
        );

        self.start_roast_timer(started_at, cx);
        self.start_polling(started_at, cx);
        cx.notify();
    }

    /// Transitions `Recording -> Connected` when the `'Stop'` button is clicked.
    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.state != AppState::Recording {
            return;
        }
        self.live_ror_tracker.sync_from_recording(
            &self.samples,
            &self.events,
            self.charge_offset_secs,
        );
        self.state = AppState::Connected;
        self.roast_session_id = self.roast_session_id.wrapping_add(1);
        self.recording_started_at = None;
        self.timer_task = None;

        println!("Roast recording: stopped (Connected)");
        cx.notify();
    }

    /// Resets the recorded roast chart and timer while in `Connected` state.
    fn reset_roast(&mut self, cx: &mut Context<Self>) {
        if self.state != AppState::Connected {
            return;
        }
        self.recording_started_at = None;
        self.elapsed_secs = 0;
        self.charge_offset_secs = 0.0;
        self.sample_count = 0;
        self.samples.clear();
        self.events.clear();

        println!("Roast chart & timer: reset");
        cx.notify();
    }

    fn update_live_bt_ror(&mut self, snapshot: &KapokSnapshot, sample_started_at: Instant) {
        let bt_opt = snapshot.bt.as_ref().ok().copied().filter(|v| v.is_finite());
        let Some(bt) = bt_opt else {
            self.live_bt_origin = None;
            self.live_ror_tracker.reset();
            return;
        };
        let origin = *self.live_bt_origin.get_or_insert(sample_started_at);
        let elapsed_secs = sample_started_at
            .saturating_duration_since(origin)
            .as_secs_f64();
        self.live_ror_tracker.push_poll(elapsed_secs, Some(bt));
    }

    fn current_bt_ror_c_per_min(&self) -> Option<f64> {
        match self.state {
            AppState::Idle => None,
            AppState::Connected => self.live_ror_tracker.latest_ror(),
            AppState::Recording => latest_smoothed_bt_ror(&self.samples, &self.events),
        }
    }

    fn apply_snapshot(
        &mut self,
        snapshot: KapokSnapshot,
        sample_started_at: Instant,
        poll_completed_at: Instant,
    ) {
        match self.state {
            AppState::Idle => {}
            AppState::Connected => {
                self.update_live_bt_ror(&snapshot, sample_started_at);
                println!(
                    "Connected poll: ET={}, BT={}, Inlet={}, RoR={}",
                    format_temperature(Some(&snapshot.et)),
                    format_temperature(Some(&snapshot.bt)),
                    format_temperature(Some(&snapshot.inlet)),
                    format_ror(self.live_ror_tracker.latest_ror()),
                );
                self.latest = Some(snapshot);
            }
            AppState::Recording => {
                let raw_elapsed_secs = self.recording_started_at.map_or_else(
                    || self.sample_count as f64 * self.poll_interval.as_secs_f64(),
                    |started_at| {
                        sample_started_at
                            .saturating_duration_since(started_at)
                            .as_secs_f64()
                    },
                );
                let completed_secs = self.recording_started_at.map_or_else(
                    || raw_elapsed_secs.round() as u64,
                    |started_at| {
                        poll_completed_at
                            .saturating_duration_since(started_at)
                            .as_secs()
                    },
                );
                self.elapsed_secs = self.elapsed_secs.max(completed_secs);
                self.sample_count = self.sample_count.saturating_add(1);
                let roast_elapsed_secs =
                    Self::normalize_zero(raw_elapsed_secs - self.charge_offset_secs);
                self.samples
                    .push(RoastSample::from_snapshot(roast_elapsed_secs, &snapshot));
                self.latest = Some(snapshot);
                self.detect_auto_events();
                let smoothed_ror = latest_smoothed_bt_ror(&self.samples, &self.events);
                println!(
                    "Sample #{} ({}): ET={}, BT={}, Inlet={}, RoR={}",
                    self.sample_count,
                    format_roast_time(self.samples.last().map_or(roast_elapsed_secs, |s| s.elapsed_secs)),
                    format_temperature(self.latest.as_ref().map(|s| &s.et)),
                    format_temperature(self.latest.as_ref().map(|s| &s.bt)),
                    format_temperature(self.latest.as_ref().map(|s| &s.inlet)),
                    format_ror(smoothed_ror),
                );
            }
        }
    }

    /// Evaluates automatic `Charge`, `Turning Point`, `Dry End`, and `Drop` event detectors
    /// whenever a new `RoastSample` with a valid Bean Temperature (`bt`) is recorded.
    fn detect_auto_events(&mut self) {
        let needs_turning_point = !self.has_event_named(TURNING_POINT_EVENT_NAME);
        if !self.phases_config.auto_charge
            && !self.phases_config.auto_dry_end
            && !self.phases_config.auto_drop
            && !needs_turning_point
        {
            return;
        }

        let Some((curr_idx, curr_time_secs, curr_bt)) =
            self.samples.iter().enumerate().next_back().and_then(|(idx, s)| {
                let bt = s.bt.filter(|v| v.is_finite())?;
                s.elapsed_secs.is_finite().then_some((idx, s.elapsed_secs, bt))
            })
        else {
            return;
        };

        let Some((prev_idx, mut prev_time_secs, prev_bt)) = self.samples[..curr_idx]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, s)| {
                let bt = s.bt.filter(|v| v.is_finite())?;
                s.elapsed_secs.is_finite().then_some((idx, s.elapsed_secs, bt))
            })
        else {
            return;
        };

        let mut curr_time_secs = curr_time_secs;
        let poll_interval_secs = self.poll_interval.as_secs_f64();

        // 1. Automatic 'Charge' detection when Bean Temperature drops suddenly
        //    (only before any later roast milestone has been marked).
        if self.phases_config.auto_charge
            && !self.has_event_named(RoastEventPreset::Charge.label())
            && !self.has_event_named(TURNING_POINT_EVENT_NAME)
            && !self.has_event_named(RoastEventPreset::DryEnd.label())
            && !self.has_event_named(RoastEventPreset::FirstCrack.label())
            && !self.has_event_named(RoastEventPreset::FirstCrackEnd.label())
            && !self.has_event_named(RoastEventPreset::SecondCrack.label())
            && !self.has_event_named(RoastEventPreset::SecondCrackEnd.label())
            && !self.has_event_named(RoastEventPreset::Drop.label())
            && let Some(charge_drop) = detect_sudden_bt_drop(
                &self.samples[..=curr_idx],
                poll_interval_secs,
                AUTO_CHARGE_DROP_WINDOW_SECS,
                SUDDEN_BT_DROP_THRESHOLD_C,
                None,
            )
        {
            let charge_delta = charge_drop.peak_time_secs;
            self.rebase_roast_time(charge_delta);
            self.events.push(RoastEvent::new(
                RoastEventPreset::Charge.label(),
                0.0,
                charge_drop.peak_bt_c,
            ));
            self.events
                .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
            println!(
                "Roast event auto-detected: {} @ {} ({:.1} °C)",
                RoastEventPreset::Charge.label(),
                format_roast_time(0.0),
                charge_drop.peak_bt_c
            );
            prev_time_secs = self.samples[prev_idx].elapsed_secs;
            curr_time_secs = self.samples[curr_idx].elapsed_secs;
        }

        // 2. Automatic 'Turning Point' detection after 'Charge' when declining Bean Temperature
        //    stops declining and starts rising.
        if !self.has_event_named(TURNING_POINT_EVENT_NAME)
            && !self.has_event_named(RoastEventPreset::DryEnd.label())
            && !self.has_event_named(RoastEventPreset::FirstCrack.label())
            && !self.has_event_named(RoastEventPreset::Drop.label())
            && let Some(charge_ev) = find_preset_event(&self.events, RoastEventPreset::Charge)
            && curr_time_secs > charge_ev.time_secs
            && let Some((tp_time_secs, tp_temp_c)) =
                detect_turning_point(&self.samples[..=curr_idx], charge_ev)
        {
            self.events.push(RoastEvent::new(
                TURNING_POINT_EVENT_NAME,
                tp_time_secs,
                tp_temp_c,
            ));
            self.events
                .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
            println!(
                "Roast event auto-detected: {} @ {} ({:.1} °C)",
                TURNING_POINT_EVENT_NAME,
                format_roast_time(tp_time_secs),
                tp_temp_c
            );
        }

        // 3. Automatic 'Dry End' detection when rising Bean Temperature reaches target (°C).
        if self.phases_config.auto_dry_end
            && !self.has_event_named(RoastEventPreset::DryEnd.label())
        {
            let target_c = self.phases_config.dry_end_temp_c;
            let post_charge_ready =
                match find_preset_event(&self.events, RoastEventPreset::Charge) {
                    Some(charge_ev) => prev_time_secs >= charge_ev.time_secs,
                    None => !self.phases_config.auto_charge,
                };
            if post_charge_ready && prev_bt < target_c && curr_bt >= target_c {
                self.events.push(RoastEvent::new(
                    RoastEventPreset::DryEnd.label(),
                    curr_time_secs,
                    curr_bt,
                ));
                self.events
                    .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
                println!(
                    "Roast event auto-detected: {} @ {} ({:.1} °C)",
                    RoastEventPreset::DryEnd.label(),
                    format_roast_time(curr_time_secs),
                    curr_bt
                );
            }
        }

        // 4. Automatic 'Drop' detection when Bean Temperature drops suddenly (only after '1st Crack').
        if self.phases_config.auto_drop
            && !self.has_event_named(RoastEventPreset::Drop.label())
            && let Some(crack_anchor) =
                find_preset_event(&self.events, RoastEventPreset::FirstCrack)
                    .or_else(|| find_preset_event(&self.events, RoastEventPreset::FirstCrackEnd))
                    .or_else(|| find_preset_event(&self.events, RoastEventPreset::SecondCrack))
                    .or_else(|| find_preset_event(&self.events, RoastEventPreset::SecondCrackEnd))
            && let Some(drop_detected) = detect_sudden_bt_drop(
                &self.samples[..=curr_idx],
                poll_interval_secs,
                AUTO_DROP_WINDOW_SECS,
                AUTO_DROP_BT_THRESHOLD_C,
                Some(crack_anchor),
            )
        {
            self.events.push(RoastEvent::new(
                RoastEventPreset::Drop.label(),
                drop_detected.peak_time_secs,
                drop_detected.peak_bt_c,
            ));
            self.events
                .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
            println!(
                "Roast event auto-detected: {} @ {} ({:.1} °C)",
                RoastEventPreset::Drop.label(),
                format_roast_time(drop_detected.peak_time_secs),
                drop_detected.peak_bt_c
            );
        }
    }

    fn render_roast_time_card(&self, cx: &App) -> impl IntoElement {
        let time_text = format_roast_time(self.roast_time_secs());
        let subtitle_text = match self.state {
            AppState::Recording => "Elapsed",
            AppState::Idle | AppState::Connected => {
                if self.sample_count > 0 || self.elapsed_secs > 0 {
                    "Stopped"
                } else {
                    "Ready"
                }
            }
        };

        h_flex()
            .id("roast-time-card")
            .test_support()
            .w_full()
            .px_3()
            .py_2()
            .justify_between()
            .items_center()
            .gap_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        Label::new("Roast Time")
                            .id("roast-time-label")
                            .text_xs()
                            .font_semibold(),
                    )
                    .child(
                        Label::new(subtitle_text)
                            .id("roast-time-sub")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                Label::new(time_text)
                    .id("roast-time-value")
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_2xl()
                    .font_bold(),
            )
    }

    fn render_channel_card(&self, channel: KapokChannel, cx: &App) -> impl IntoElement {
        let reading = self.latest.as_ref().map(|snap| snap.reading(channel));
        let temp_text = format_temperature(reading);
        let subtitle_text = format_channel_subtitle(channel, reading);
        let is_err = matches!(reading, Some(Err(_)));
        let accent = channel_accent(channel, cx);
        let idx = channel.slave_id() as usize;

        v_flex()
            .id(("channel-card", idx))
            .test_support()
            .flex_1()
            .min_w(px(120.))
            .px_3()
            .py_2()
            .gap_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(8.)).rounded(px(99.)).bg(accent))
                            .child(
                                Label::new(channel.label())
                                    .id(("channel-name", idx))
                                    .text_xs()
                                    .font_semibold(),
                            ),
                    )
                    .child(
                        Label::new(format!("ID {}", channel.slave_id()))
                            .id(("channel-slave", idx))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                Label::new(temp_text)
                    .id(("channel-value", idx))
                    .text_lg()
                    .font_bold()
                    .when(is_err, |this| this.text_color(cx.theme().muted_foreground)),
            )
            .child(
                Label::new(subtitle_text)
                    .id(("channel-sub", idx))
                    .text_xs()
                    .text_color(if is_err {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
    }

    fn render_ror_card(&self, cx: &App) -> impl IntoElement {
        let ror = self.current_bt_ror_c_per_min();
        let ror_text = format_ror(ror);
        let has_ror = ror.is_some();
        let bt_err = self
            .latest
            .as_ref()
            .and_then(|snap| snap.bt.as_ref().err())
            .cloned();
        let subtitle_text = match bt_err {
            Some(ref err) => err.clone(),
            None => "Bean Rate of Rise".to_string(),
        };
        let is_err = bt_err.is_some();
        let accent = ror_accent(cx);

        h_flex()
            .id("ror-card")
            .test_support()
            .w_full()
            .px_3()
            .py_2()
            .justify_between()
            .items_center()
            .gap_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(8.)).rounded(px(99.)).bg(accent))
                            .child(
                                Label::new("RoR")
                                    .id("ror-label")
                                    .text_xs()
                                    .font_semibold(),
                            ),
                    )
                    .child(
                        Label::new(subtitle_text)
                            .id("ror-sub")
                            .text_xs()
                            .text_color(if is_err {
                                cx.theme().danger
                            } else {
                                cx.theme().muted_foreground
                            }),
                    ),
            )
            .child(
                Label::new(ror_text)
                    .id("ror-value")
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_lg()
                    .font_bold()
                    .when(!has_ror, |this| this.text_color(cx.theme().muted_foreground)),
            )
    }

    fn render_top_right_temperatures(&self, cx: &App) -> impl IntoElement {
        let has_port_error = self.state != AppState::Idle
            && self
                .latest
                .as_ref()
                .is_some_and(|snap| snap.port_error.is_some());

        let state_tag = match self.state {
            AppState::Idle => Tag::secondary().with_size(Size::Small).child("Idle"),
            AppState::Connected => Tag::info().with_size(Size::Small).child("Connected"),
            AppState::Recording => Tag::success().with_size(Size::Small).child("Recording"),
        };

        v_flex()
            .id("top-right-readings")
            .test_support()
            .w_full()
            .p_3()
            .gap_2()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().group_box)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new(format!("Kapok 501 · {DEFAULT_PORT_NAME} ({BAUD_RATE} 8N1)"))
                            .id("kapok-header")
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .when(has_port_error, |this| {
                                this.child(
                                    Tag::danger()
                                        .with_size(Size::Small)
                                        .child(format!("{DEFAULT_PORT_NAME} Error")),
                                )
                            })
                            .child(state_tag),
                    ),
            )
            .child(self.render_roast_time_card(cx))
            .child(
                h_flex()
                    .w_full()
                    .gap_2p5()
                    .children(
                        KapokChannel::DISPLAY_ORDER.map(|ch| self.render_channel_card(ch, cx)),
                    ),
            )
            .child(self.render_ror_card(cx))
    }

    fn render_phase_card(
        &self,
        phase: RoastPhase,
        metrics: Option<&RoastPhaseMetrics>,
        cx: &App,
    ) -> impl IntoElement {
        let time_text = format_phase_time(metrics);
        let pct_text = format_phase_percentage(metrics);
        let temp_diff_text = format_phase_temp_diff(metrics);
        let is_inactive = metrics.is_none();
        let is_live = metrics.is_some_and(|m| m.is_live);
        let has_temp_diff = metrics.and_then(|m| m.temp_diff_c).is_some();
        let accent = phase_accent(phase, cx);

        v_flex()
            .id(phase.card_id())
            .test_support()
            .flex_1()
            .min_w_0()
            .px_2p5()
            .py_2()
            .gap_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(if is_live {
                accent.opacity(0.65)
            } else {
                cx.theme().border
            })
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().size(px(8.)).rounded(px(99.)).bg(accent))
                    .child(
                        Label::new(phase.label())
                            .id(phase.name_id())
                            .text_xs()
                            .font_semibold(),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_baseline()
                    .gap_1p5()
                    .child(
                        Label::new(time_text)
                            .id(phase.time_id())
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_base()
                            .font_bold()
                            .when(is_inactive, |this| {
                                this.text_color(cx.theme().muted_foreground)
                            }),
                    )
                    .child(
                        Label::new(pct_text)
                            .id(phase.pct_id())
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .font_semibold()
                            .text_color(if is_inactive {
                                cx.theme().muted_foreground
                            } else {
                                accent
                            }),
                    ),
            )
            .child(
                Label::new(temp_diff_text)
                    .id(phase.temp_diff_id())
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(if has_temp_diff {
                        cx.theme().secondary_foreground
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
    }

    fn render_roasting_phases(&self, cx: &App) -> impl IntoElement {
        let phase_metrics = compute_roast_phases(
            &self.events,
            self.roast_time_secs(),
            self.current_roast_temperature_c(),
        );

        v_flex()
            .id("roast-phases-panel")
            .test_support()
            .w_full()
            .p_3()
            .gap_2()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().group_box)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new("Roasting Phases")
                            .id("roast-phases-header")
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        Label::new("Time · % · ΔT")
                            .id("roast-phases-legend")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2p5()
                    .children([
                        self.render_phase_card(RoastPhase::Dry, phase_metrics[0].as_ref(), cx),
                        self.render_phase_card(
                            RoastPhase::Maillard,
                            phase_metrics[1].as_ref(),
                            cx,
                        ),
                        self.render_phase_card(RoastPhase::Develop, phase_metrics[2].as_ref(), cx),
                    ]),
            )
    }

    fn render_chart_legend_item(&self, channel: KapokChannel, cx: &App) -> impl IntoElement {
        let idx = channel.slave_id() as usize;
        h_flex()
            .id(("chart-legend", idx))
            .test_support()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .size(px(8.))
                    .rounded(px(99.))
                    .bg(channel_accent(channel, cx)),
            )
            .child(
                Label::new(channel.label())
                    .id(("chart-legend-label", idx))
                    .text_xs()
                    .font_medium()
                    .text_color(cx.theme().muted_foreground),
            )
    }

    fn render_roast_profile_chart(&self, cx: &App) -> impl IntoElement {
        let latest_elapsed = self.samples.last().map_or(0.0, |s| s.elapsed_secs);
        let sample_len = self.samples.len();
        let summary_text = if sample_len == 0 {
            "00:00 · 0 samples".to_string()
        } else if sample_len == 1 {
            format!("{} · 1 sample", format_roast_time(latest_elapsed))
        } else {
            format!(
                "{} · {} samples",
                format_roast_time(latest_elapsed),
                sample_len
            )
        };
        let a11y_label = format!(
            "Roast profile chart: Roast Time on x-axis, Temperature in °C on y-axis ({sample_len} samples)"
        );
        let has_plotted_points = self.samples.iter().any(RoastSample::has_any_reading);
        let event_len = self.events.len();
        let events_summary = match event_len {
            0 => None,
            1 => Some("1 event".to_string()),
            n => Some(format!("{n} events")),
        };
        let empty_hint = if event_len > 0 {
            None
        } else if self.samples.is_empty() {
            match self.state {
                AppState::Idle => {
                    Some("No roast data yet — click On, then Start to plot temperatures")
                }
                AppState::Connected => {
                    Some("Connected — click Start to save and plot temperatures")
                }
                AppState::Recording => Some("Waiting for first temperature reading..."),
            }
        } else if !has_plotted_points {
            Some("Waiting for valid temperature readings...")
        } else {
            None
        };

        v_flex()
            .id("roast-chart-panel")
            .test_support()
            .flex_1()
            .h_full()
            .min_w(px(300.))
            .p_4()
            .gap_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().group_box)
            // Top chart header: chart label on top + axis range summary + channel legend
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Label::new("Roast Profile")
                                    .id("roast-chart-label")
                                    .text_base()
                                    .font_semibold(),
                            )
                            .child(
                                Label::new(self.axis_config.summary_text())
                                    .id("roast-chart-axis-range")
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .when_some(events_summary, |this, ev_text| {
                                this.child(
                                    h_flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .size(px(7.))
                                                .rounded(px(99.))
                                                .bg(event_accent(cx)),
                                        )
                                        .child(
                                            Label::new(ev_text)
                                                .id("roast-chart-events-summary")
                                                .text_xs()
                                                .font_medium()
                                                .text_color(event_accent(cx)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .children(
                                KapokChannel::ALL
                                    .map(|ch| self.render_chart_legend_item(ch, cx)),
                            )
                            .child(
                                h_flex()
                                    .id("chart-legend-ror")
                                    .test_support()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .size(px(8.))
                                            .rounded(px(99.))
                                            .bg(ror_accent(cx)),
                                    )
                                    .child(
                                        Label::new("RoR")
                                            .id("chart-legend-label-ror")
                                            .text_xs()
                                            .font_medium()
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            ),
                    ),
            )
            // Inner plot frame with left & right Y-axis titles, interactive plot canvas, and X-axis title
            .child(
                v_flex()
                    .flex_1()
                    .w_full()
                    .p_3()
                    .gap_1p5()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("Temperature (°C)")
                                    .id("roast-chart-y-label")
                                    .text_xs()
                                    .font_medium()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                Label::new(summary_text)
                                    .id("roast-chart-summary")
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                Label::new("RoR (°C/min)")
                                    .id("roast-chart-ror-y-label")
                                    .text_xs()
                                    .font_medium()
                                    .text_color(ror_accent(cx)),
                            ),
                    )
                    .child(
                        div()
                            .id("roast-chart-canvas")
                            .test_support()
                            .role(Role::Image)
                            .aria_label(a11y_label)
                            .flex_1()
                            .w_full()
                            .min_h(px(180.))
                            .relative()
                            .child(RoastProfilePlot::new(
                                self.samples.clone(),
                                self.events.clone(),
                                self.axis_config,
                            ))
                            .when_some(empty_hint, |this, hint| {
                                this.child(
                                    h_flex()
                                        .size_full()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .items_center()
                                        .justify_center()
                                        .px_6()
                                        .child(
                                            Label::new(hint)
                                                .id("roast-chart-empty")
                                                .text_xs()
                                                .text_center()
                                                .text_color(cx.theme().muted_foreground),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex().w_full().justify_center().child(
                            Label::new("Roast Time (MM:SS)")
                                .id("roast-chart-x-label")
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground),
                        ),
                    ),
            )
    }

    fn render_right_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.state.label();
        let interval_str = format_poll_interval_duration(self.poll_interval);
        let subtitle = match self.state {
            AppState::Idle => {
                let unit = if self.poll_interval == Duration::from_secs(1) {
                    "second"
                } else {
                    "seconds"
                };
                format!(
                    "Click On to connect to {DEFAULT_PORT_NAME} and poll ET, BT, and Inlet every {interval_str} {unit}"
                )
            }
            AppState::Connected => format!(
                "Polling {DEFAULT_PORT_NAME} every {interval_str}s · Click Start to record, Reset to clear chart and timer, or Off to disconnect"
            ),
            AppState::Recording => {
                if self.sample_count > 0 {
                    format!(
                        "Polling {DEFAULT_PORT_NAME} every {interval_str}s · {} samples saved and plotted",
                        self.sample_count
                    )
                } else {
                    format!(
                        "Recording ET, BT, and Inlet from {DEFAULT_PORT_NAME} every {interval_str}s..."
                    )
                }
            }
        };

        let port_error = if self.state != AppState::Idle {
            self.latest
                .as_ref()
                .and_then(|snap| snap.port_error.clone())
        } else {
            None
        };

        let controls_row = match self.state {
            AppState::Idle => h_flex()
                .id("control-buttons")
                .test_support()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("on-button")
                        .primary()
                        .label("On")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.turn_on(cx);
                        })),
                ),
            AppState::Connected => h_flex()
                .id("control-buttons")
                .test_support()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("start-button")
                        .primary()
                        .label("Start")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_recording(cx);
                        })),
                )
                .child(
                    Button::new("reset-button")
                        .secondary()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reset_roast(cx);
                        })),
                )
                .child(
                    Button::new("off-button")
                        .secondary()
                        .label("Off")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.turn_off(cx);
                        })),
                ),
            AppState::Recording => h_flex()
                .id("control-buttons")
                .test_support()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("stop-button")
                        .danger()
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stop_recording(cx);
                        })),
                ),
        };

        v_flex()
            .id("roast-controls")
            .test_support()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px_4()
            .pb_2()
            .child(
                Label::new(status)
                    .id("roast-status")
                    .w_full()
                    .text_center()
                    .text_xl()
                    .font_semibold(),
            )
            .child(
                Label::new(subtitle)
                    .id("roast-subtitle")
                    .w_full()
                    .text_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground),
            )
            .when_some(port_error, |this, err| {
                this.child(
                    Label::new(err)
                        .id("port-error")
                        .w_full()
                        .text_center()
                        .text_xs()
                        .text_color(cx.theme().danger),
                )
            })
            .child(controls_row)
    }

    fn render_bottom_event_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("roast-event-buttons")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .pb_3()
            .pt_1()
            .items_center()
            .justify_between()
            .gap_2()
            .children(RoastEventPreset::ALL.map(|preset| {
                let is_marked = self.has_event_named(preset.label());
                let btn = Button::new(preset.button_id())
                    .flex_1()
                    .label(preset.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mark_preset_event(preset, cx);
                    }));
                if is_marked {
                    btn.info()
                } else {
                    btn.secondary()
                }
            }))
    }
}

impl Render for Emberwake {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("emberwake-root")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_open_axis_config))
            .on_action(cx.listener(Self::on_open_edit_events))
            .on_action(cx.listener(Self::on_open_phases_config))
            .on_action(cx.listener(Self::on_open_polling_interval_config))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_menu_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .px_4()
                    .pb_2()
                    .pt_1()
                    .gap_4()
                    // Left panel: Roast Profile Chart (label on top, X = Roast Time, Y = Temperature)
                    .child(self.render_roast_profile_chart(cx))
                    // Right column: Top-right live readings + roasting phases + right-side roast status text and button
                    .child(
                        v_flex()
                            .id("roast-right-panel")
                            .test_support()
                            .w(px(424.))
                            .flex_shrink_0()
                            .h_full()
                            .gap_3()
                            .child(self.render_top_right_temperatures(cx))
                            .child(self.render_roasting_phases(cx))
                            .child(self.render_right_controls(cx)),
                    ),
            )
            .child(self.render_bottom_event_buttons(cx))
    }
}

fn main() {
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);

        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Emberwake".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        open_window(options, cx, |_, cx| cx.new(Emberwake::new)).detach_and_log_err(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{
        AXIS_CONFIG_DIALOG_TITLE, AXIS_CONFIG_MENU_ITEM_LABEL, AppState, CONFIG_MENU_LABEL,
        EDIT_EVENTS_DIALOG_TITLE, EDIT_EVENTS_MENU_ITEM_LABEL, Emberwake,
        PHASES_CONFIG_DIALOG_TITLE, PHASES_CONFIG_MENU_ITEM_LABEL, POLLING_INTERVAL_DIALOG_TITLE,
        POLLING_INTERVAL_MENU_ITEM_LABEL, format_channel_subtitle, format_poll_interval_duration,
        format_temperature, parse_poll_interval_input,
    };
    use crate::chart::{
        ChartAxisConfig, PhasesConfig, RoastEvent, RoastEventPreset, RoastPhase, RoastSample,
        bt_ror_segments, chart_bt_ror_segments,
    };
    use crate::kapok::{KapokChannel, KapokSnapshot, POLL_INTERVAL, TemperatureSource};
    use gpui_kit::base::Root;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{
        App, AppContext as _, Entity, Role, Size, TestAppContext, Window, WindowHandle, px, size,
    };
    use std::collections::VecDeque;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    const THREE_SEC_POLL: Duration = Duration::from_secs(3);

    struct ScriptedSource {
        snapshots: VecDeque<KapokSnapshot>,
        reads: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
    }

    impl TemperatureSource for ScriptedSource {
        fn read_temperatures(&mut self) -> KapokSnapshot {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.snapshots.pop_front().unwrap_or(KapokSnapshot {
                et: Ok(240.0),
                bt: Ok(210.0),
                inlet: Ok(290.0),
                port_error: None,
            })
        }

        fn close(&mut self) {
            self.closes.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn mount_test_window(
        cx: &mut TestAppContext,
        window_size: Size<gpui_kit::Pixels>,
        source: Box<dyn TemperatureSource>,
    ) -> (WindowHandle<Root>, Entity<Emberwake>) {
        cx.update(gpui_kit::init);
        let mut view_slot = None;
        let handle = cx.open_window(window_size, |window, cx| {
            let view = cx.new(|cx| Emberwake::with_source(source, cx));
            view_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        (handle, view_slot.expect("window builder created Emberwake"))
    }

    #[::core::prelude::v1::test]
    fn formats_temperatures_and_subtitles() {
        assert_eq!(format_temperature(None), "--.- °C");
        assert_eq!(format_temperature(Some(&Ok(28.5))), "28.5 °C");
        assert_eq!(format_temperature(Some(&Ok(199.96))), "200.0 °C");
        assert_eq!(
            format_temperature(Some(&Err("Timeout".to_string()))),
            "--.- °C"
        );

        assert_eq!(
            format_channel_subtitle(KapokChannel::Et, None),
            "Exhaust"
        );
        assert_eq!(
            format_channel_subtitle(KapokChannel::Bt, Some(&Ok(185.3))),
            "Bean"
        );
        assert_eq!(
            format_channel_subtitle(KapokChannel::Inlet, Some(&Err("No sensor".to_string()))),
            "No sensor"
        );
    }

    #[::core::prelude::v1::test]
    fn parses_and_formats_polling_intervals() {
        assert_eq!(POLL_INTERVAL, Duration::from_secs(2));
        assert_eq!(format_poll_interval_duration(Duration::from_secs(1)), "1");
        assert_eq!(format_poll_interval_duration(Duration::from_secs(2)), "2");
        assert_eq!(
            format_poll_interval_duration(Duration::from_millis(500)),
            "0.5"
        );
        assert_eq!(
            format_poll_interval_duration(Duration::from_millis(1500)),
            "1.5"
        );
        assert_eq!(
            format_poll_interval_duration(Duration::from_millis(750)),
            "0.75"
        );

        assert_eq!(parse_poll_interval_input("2"), Ok(Duration::from_secs(2)));
        assert_eq!(
            parse_poll_interval_input("0.5"),
            Ok(Duration::from_millis(500))
        );
        assert_eq!(
            parse_poll_interval_input(" 1.5 "),
            Ok(Duration::from_millis(1500))
        );
        assert_eq!(parse_poll_interval_input("60"), Ok(Duration::from_secs(60)));

        assert!(parse_poll_interval_input("").is_err());
        assert!(parse_poll_interval_input("abc").is_err());
        assert!(parse_poll_interval_input("0").is_err());
        assert!(parse_poll_interval_input("0.4").is_err());
        assert!(parse_poll_interval_input("-2").is_err());
        assert!(parse_poll_interval_input("60.1").is_err());
    }

    #[gpui_kit::test]
    fn state_machine_transitions_and_polls_and_plots_per_state(cx: &mut TestAppContext) {
        let reads = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));

        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll #1 (after clicking On)
                KapokSnapshot {
                    et: Ok(90.0),
                    bt: Ok(85.0),
                    inlet: Ok(120.0),
                    port_error: None,
                },
                // Connected poll #2 (+3s in Connected)
                KapokSnapshot {
                    et: Ok(98.5),
                    bt: Ok(92.4),
                    inlet: Ok(135.2),
                    port_error: None,
                },
                // Connected poll #3 (after Off -> On reconnect)
                KapokSnapshot {
                    et: Ok(110.0),
                    bt: Ok(104.0),
                    inlet: Ok(150.0),
                    port_error: None,
                },
                // Recording sample #1 (00:00 after clicking Start)
                KapokSnapshot {
                    et: Ok(28.5),
                    bt: Ok(27.2),
                    inlet: Ok(31.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03)
                KapokSnapshot {
                    et: Ok(165.4),
                    bt: Ok(142.8),
                    inlet: Ok(230.1),
                    port_error: None,
                },
                // Recording sample #3 (00:06, with per-channel sensor error)
                KapokSnapshot {
                    et: Ok(205.0),
                    bt: Ok(193.6),
                    inlet: Err("No sensor".to_string()),
                    port_error: None,
                },
                // Connected poll after clicking Stop (+3s in Connected: displayed on right, NOT plotted)
                KapokSnapshot {
                    et: Ok(180.2),
                    bt: Ok(170.8),
                    inlet: Ok(195.4),
                    port_error: None,
                },
            ]),
            reads: Arc::clone(&reads),
            closes: Arc::clone(&closes),
        };

        let win_width = px(960.);
        let win_height = px(640.);
        let (handle, view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));

        // 1. App starts in 'Idle' state with 'On' button, default 2s polling interval, and no temperature polling.
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Idle);
            assert_eq!(app.poll_interval, Duration::from_secs(2));
            assert!(app.samples.is_empty());
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let panel = window.find("top-right-readings");
            assert!(panel.visible());
            let bounds = panel.bounds();
            assert!(
                bounds.top() <= px(32.),
                "expected temperature panel near top edge, got {:?}",
                bounds
            );
            assert!(
                bounds.right() >= win_width - px(32.),
                "expected temperature panel near right edge, got {:?}",
                bounds
            );
            assert!(
                bounds.center().x > win_width * 0.5 && bounds.center().y < win_height * 0.35,
                "expected temperature panel in top-right quadrant, got {:?}",
                bounds
            );

            assert_eq!(window.find("roast-status").value(), Some("Idle"));
            assert!(window.find("on-button").visible());
            assert_eq!(
                window.within("control-buttons").find_by_label("On").role(),
                Some(Role::Button)
            );
            assert!(window.try_find("start-button").is_none());
            assert!(window.try_find("reset-button").is_none());
            assert!(window.try_find("off-button").is_none());
            assert!(window.try_find("stop-button").is_none());

            // All 3 channel cards start at "--.- °C".
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("--.- °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("--.- °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("--.- °C")
            );
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        // 2. Click 'On' button -> transfers to 'Connected' state, polls readings & displays on right,
        //    without saving or plotting to the chart.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        assert_eq!(reads.load(Ordering::SeqCst), 1);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Connected);
            assert!(app.samples.is_empty());
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Connected"));
            assert!(window.find("start-button").visible());
            assert!(window.find("reset-button").visible());
            assert!(window.find("off-button").visible());
            assert_eq!(
                window
                    .within("control-buttons")
                    .find_by_label("Start")
                    .role(),
                Some(Role::Button)
            );
            assert_eq!(
                window
                    .within("control-buttons")
                    .find_by_label("Reset")
                    .role(),
                Some(Role::Button)
            );
            assert_eq!(
                window.within("control-buttons").find_by_label("Off").role(),
                Some(Role::Button)
            );
            assert!(window.try_find("on-button").is_none());
            assert!(window.try_find("stop-button").is_none());

            // Readings displayed on the right:
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("90.0 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("85.0 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("120.0 °C")
            );
            // Chart still empty (nothing saved or plotted in Connected state):
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );
            assert!(window.find("roast-chart-empty").visible());
        })
        .unwrap();

        // Advance 3 seconds in 'Connected' state -> polls again & updates right display, chart still 0 samples.
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Connected);
            assert!(app.samples.is_empty());
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("98.5 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("92.4 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("135.2 °C")
            );
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );
        })
        .unwrap();

        // 3. In 'Connected' state, click 'Off' button -> goes back to 'Idle' state and stops polling.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("off-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        assert_eq!(closes.load(Ordering::SeqCst), 1);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Idle);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Idle"));
            assert!(window.find("on-button").visible());
            assert!(window.try_find("start-button").is_none());
            assert!(window.try_find("reset-button").is_none());
            assert!(window.try_find("off-button").is_none());
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("--.- °C")
            );
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        // 4. Click 'On' to return to 'Connected', then click 'Start' -> transfers to 'Recording' state.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("110.0 °C")
            );
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );

            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Recording sample #1 at 00:00 is polled, displayed on right, and saved & plotted in chart.
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Recording);
            assert_eq!(app.samples.len(), 1);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Recording"));
            assert!(window.find("stop-button").visible());
            assert_eq!(
                window
                    .within("control-buttons")
                    .find_by_label("Stop")
                    .role(),
                Some(Role::Button)
            );
            assert!(window.try_find("on-button").is_none());
            assert!(window.try_find("start-button").is_none());
            assert!(window.try_find("reset-button").is_none());
            assert!(window.try_find("off-button").is_none());

            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("28.5 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("27.2 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("31.0 °C")
            );
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 1 sample")
            );
            assert!(window.try_find("roast-chart-empty").is_none());
        })
        .unwrap();

        // 5. Before 2 seconds elapse (1.9s), no next poll occurs; at 2.0s, sample #2 is saved & plotted.
        cx.executor().advance_clock(Duration::from_millis(1900));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 4);

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 5);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("165.4 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("142.8 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("230.1 °C")
            );
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:02 · 2 samples")
            );
        })
        .unwrap();

        // Another 2 seconds triggers sample #3 (including per-channel error isolation).
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 6);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("205.0 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("193.6 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("--.- °C")
            );
            assert_eq!(
                window.find(("channel-sub", 3usize)).value(),
                Some("No sensor")
            );
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:04 · 3 samples")
            );
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.samples,
                vec![
                    RoastSample {
                        elapsed_secs: 0.0,
                        et: Some(28.5),
                        bt: Some(27.2),
                        inlet: Some(31.0),
                    },
                    RoastSample {
                        elapsed_secs: 2.0,
                        et: Some(165.4),
                        bt: Some(142.8),
                        inlet: Some(230.1),
                    },
                    RoastSample {
                        elapsed_secs: 4.0,
                        et: Some(205.0),
                        bt: Some(193.6),
                        inlet: None,
                    },
                ]
            );
        });

        // 6. In 'Recording' state, click 'Stop' button -> returns to 'Connected' state:
        //    port stays open, chart preserves the 3 recorded samples, and polling continues on the right.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Port was NOT closed on Stop (closes remains 1 from earlier Off).
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Connected);
            assert_eq!(app.samples.len(), 3);
        });

        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 7);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Connected"));
            assert!(window.find("start-button").visible());
            assert!(window.find("off-button").visible());
            // Right-side readings updated with the live Connected poll:
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("180.2 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("170.8 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("195.4 °C")
            );
            // Chart summary and saved samples unchanged while in Connected state:
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:04 · 3 samples")
            );

            // 7. Click 'Off' in 'Connected' state -> returns to 'Idle', closes port, stops polling.
            window.click("off-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        assert_eq!(closes.load(Ordering::SeqCst), 2);
        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 7);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Idle);
            assert_eq!(app.samples.len(), 3);
        });
    }

    #[gpui_kit::test]
    fn places_roast_profile_chart_on_left_and_status_text_and_button_on_right(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                KapokSnapshot {
                    et: Ok(80.0),
                    bt: Ok(75.0),
                    inlet: Ok(110.0),
                    port_error: None,
                },
                KapokSnapshot {
                    et: Ok(95.0),
                    bt: Ok(88.0),
                    inlet: Ok(140.0),
                    port_error: None,
                },
                KapokSnapshot {
                    et: Ok(175.0),
                    bt: Ok(152.0),
                    inlet: Ok(235.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let win_width = px(1080.);
        let win_height = px(680.);
        let (handle, _view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let chart_panel = window.find("roast-chart-panel");
            let chart_label = window.find("roast-chart-label");
            let chart_y_label = window.find("roast-chart-y-label");
            let chart_x_label = window.find("roast-chart-x-label");
            let chart_canvas = window.find("roast-chart-canvas");

            let right_panel = window.find("roast-right-panel");
            let controls = window.find("roast-controls");
            let status = window.find("roast-status");
            let subtitle = window.find("roast-subtitle");
            let button = window.find("on-button");

            assert!(chart_panel.visible());
            assert!(chart_canvas.visible());
            assert!(controls.visible());
            assert!(button.visible());

            // 1. Chart sits on the left; status text and control buttons sit on the right.
            assert!(
                chart_panel.bounds().center().x < win_width * 0.5,
                "expected chart panel on the left half, got {:?}",
                chart_panel.bounds()
            );
            assert!(
                chart_panel.bounds().right() <= right_panel.bounds().left(),
                "expected chart panel ({:?}) strictly left of right panel ({:?})",
                chart_panel.bounds(),
                right_panel.bounds()
            );
            assert!(
                status.bounds().center().x > win_width * 0.5,
                "expected status text on the right half, got {:?}",
                status.bounds()
            );
            assert!(
                subtitle.bounds().center().x > win_width * 0.5,
                "expected subtitle text on the right half, got {:?}",
                subtitle.bounds()
            );
            assert!(
                button.bounds().center().x > win_width * 0.5,
                "expected On button on the right half, got {:?}",
                button.bounds()
            );

            // 2. Chart has its title label on top, Temperature on Y-axis, and Roast Time on X-axis.
            assert_eq!(chart_label.value(), Some("Roast Profile"));
            assert_eq!(chart_y_label.value(), Some("Temperature (°C)"));
            assert_eq!(chart_x_label.value(), Some("Roast Time (MM:SS)"));

            assert!(
                chart_label.bounds().bottom() <= chart_canvas.bounds().top(),
                "expected chart title label ({:?}) above plot canvas ({:?})",
                chart_label.bounds(),
                chart_canvas.bounds()
            );
            assert!(
                chart_y_label.bounds().bottom() <= chart_canvas.bounds().top(),
                "expected Y-axis label ({:?}) above plot canvas ({:?})",
                chart_y_label.bounds(),
                chart_canvas.bounds()
            );
            assert!(
                chart_x_label.bounds().top() >= chart_canvas.bounds().bottom(),
                "expected X-axis label ({:?}) below plot canvas ({:?})",
                chart_x_label.bounds(),
                chart_canvas.bounds()
            );

            // Plot registers its accessible image node describing X = Roast Time and Y = Temperature.
            let a11y_plot = window.find_by_label(
                "Roast profile chart: Roast Time on x-axis, Temperature in °C on y-axis (0 samples)",
            );
            assert!(a11y_plot.visible());
        })
        .unwrap();

        // Connect (On), then Start recording, hover the live chart after 2 samples, and verify plot state.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("start-button").bounds().center().x > win_width * 0.5);
            assert!(window.find("reset-button").bounds().center().x > win_width * 0.5);
            assert!(window.find("off-button").bounds().center().x > win_width * 0.5);
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("stop-button").bounds().center().x > win_width * 0.5);
            let a11y_plot = window.find_by_label(
                "Roast profile chart: Roast Time on x-axis, Temperature in °C on y-axis (2 samples)",
            );
            assert!(a11y_plot.visible());
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();
    }

    fn replace_field_text(window: &mut Window, field_id: &'static str, text: &str, cx: &mut App) {
        window.within(field_id).click("input-state", cx);
        let select_all = if cx.platform_info().is_mac() {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        window.press(select_all, cx);
        window.press("backspace", cx);
        window.input(text, cx);
    }

    #[gpui_kit::test]
    fn menu_item_opens_axis_config_popup_and_updates_both_chart_axes(cx: &mut TestAppContext) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::new(),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));

        // 1. Default X-axis range is -1.0 to 15.0 minutes, Y-axis range is 0 to 380 °C,
        //    and RoR right Y-axis range is 0 to 25 °C/min.
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.axis_config,
                ChartAxisConfig {
                    x_min_mins: -1.0,
                    x_max_mins: 15.0,
                    y_min_c: 0.0,
                    y_max_c: 380.0,
                    ror_min_c_per_min: 0.0,
                    ror_max_c_per_min: 25.0,
                }
            );
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
            assert!(window.try_find("axis-config-panel").is_none());
            assert_eq!(
                window.find("roast-chart-axis-range").value(),
                Some("X: -1.0 to 15.0 min · Y: 0 to 380 °C · RoR: 0 to 25 °C/min")
            );

            // Top menu bar exposes the "Config" menu button.
            let menu_button = window.find_by_label(CONFIG_MENU_LABEL);
            assert!(menu_button.visible());
            assert_eq!(menu_button.role(), Some(Role::Button));

            // 2. Click "Config" menu -> reveals "Chart Axis Range..." menu item.
            window.within("menu-bar").click("menu", cx);
            let menu_item = window.find_by_label(AXIS_CONFIG_MENU_ITEM_LABEL);
            assert!(menu_item.visible());
            assert_eq!(menu_item.role(), Some(Role::MenuItem));

            // Click the menu item to pop up the axis configuration dialog.
            window.click(0usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 3. Verify popup config panel is open and pre-filled with -1.0..15.0 min, 0..380 °C, and 0..25 °C/min.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            let dialog = window.find_by_label(AXIS_CONFIG_DIALOG_TITLE);
            assert_eq!(dialog.role(), Some(Role::Dialog));
            assert!(window.find("axis-config-panel").visible());

            assert_eq!(
                window.within("x-min-field").find("input-state").value(),
                Some("-1.0")
            );
            assert_eq!(
                window.within("x-max-field").find("input-state").value(),
                Some("15.0")
            );
            assert_eq!(
                window.within("y-min-field").find("input-state").value(),
                Some("0")
            );
            assert_eq!(
                window.within("y-max-field").find("input-state").value(),
                Some("380")
            );
            assert_eq!(
                window.within("ror-min-field").find("input-state").value(),
                Some("0")
            );
            assert_eq!(
                window.within("ror-max-field").find("input-state").value(),
                Some("25")
            );

            // 4. Invalid ranges (X min >= X max, or RoR min >= RoR max) show errors and keep dialog open.
            replace_field_text(window, "x-min-field", "20", cx);
            window.click("axis-config-apply", cx);
            assert!(window.has_active_dialog(cx));
            assert_eq!(
                window.find("axis-config-error").value(),
                Some("X-axis minimum must be less than maximum.")
            );

            replace_field_text(window, "x-min-field", "-2.0", cx);
            assert!(window.try_find("axis-config-error").is_none());

            replace_field_text(window, "ror-min-field", "30", cx);
            window.click("axis-config-apply", cx);
            assert!(window.has_active_dialog(cx));
            assert_eq!(
                window.find("axis-config-error").value(),
                Some("RoR axis minimum must be less than maximum.")
            );

            // 5. Enter valid custom ranges for X-axis, Y-axis, and RoR axis (plus stepper increments).
            replace_field_text(window, "ror-min-field", "-5", cx);
            assert!(window.try_find("axis-config-error").is_none());
            replace_field_text(window, "x-max-field", "12.5", cx);
            replace_field_text(window, "y-min-field", "50", cx);
            replace_field_text(window, "y-max-field", "250", cx);
            window.within("y-max-field").click("increment", cx);
            assert_eq!(
                window.within("y-max-field").find("input-state").value(),
                Some("260")
            );
            window.within("ror-max-field").click("increment", cx);
            assert_eq!(
                window.within("ror-max-field").find("input-state").value(),
                Some("30")
            );

            window.click("axis-config-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();

        // Verify all three axis ranges updated on the application state and chart header.
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.axis_config,
                ChartAxisConfig {
                    x_min_mins: -2.0,
                    x_max_mins: 12.5,
                    y_min_c: 50.0,
                    y_max_c: 260.0,
                    ror_min_c_per_min: -5.0,
                    ror_max_c_per_min: 30.0,
                }
            );
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-chart-axis-range").value(),
                Some("X: -2.0 to 12.5 min · Y: 50 to 260 °C · RoR: -5 to 30 °C/min")
            );

            // 6. Re-open from menu item -> Cancel discards edits; Reset Defaults + Apply restores defaults.
            window.within("menu-bar").click("menu", cx);
            window.click(0usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.within("x-min-field").find("input-state").value(),
                Some("-2.0")
            );
            assert_eq!(
                window.within("y-max-field").find("input-state").value(),
                Some("260")
            );
            assert_eq!(
                window.within("ror-min-field").find("input-state").value(),
                Some("-5")
            );
            assert_eq!(
                window.within("ror-max-field").find("input-state").value(),
                Some("30")
            );

            // Click Reset Defaults, then Cancel -> saved custom config stays intact.
            window.click("axis-config-reset", cx);
            assert_eq!(
                window.within("x-min-field").find("input-state").value(),
                Some("-1.0")
            );
            assert_eq!(
                window.within("x-max-field").find("input-state").value(),
                Some("15.0")
            );
            assert_eq!(
                window.within("ror-min-field").find("input-state").value(),
                Some("0")
            );
            assert_eq!(
                window.within("ror-max-field").find("input-state").value(),
                Some("25")
            );
            window.click("axis-config-cancel", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert_eq!(app.axis_config.x_min_mins, -2.0);
            assert_eq!(app.axis_config.x_max_mins, 12.5);
            assert_eq!(app.axis_config.ror_min_c_per_min, -5.0);
            assert_eq!(app.axis_config.ror_max_c_per_min, 30.0);
        });

        // Open once more, Reset Defaults, and confirm via Enter key.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            window.click(0usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("axis-config-reset", cx);
            window.within("x-min-field").click("input-state", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
            assert_eq!(
                window.find("roast-chart-axis-range").value(),
                Some("X: -1.0 to 15.0 min · Y: 0 to 380 °C · RoR: 0 to 25 °C/min")
            );
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            assert_eq!(app.axis_config, ChartAxisConfig::default());
        });
    }

    #[gpui_kit::test]
    fn displays_roast_time_above_temperature_readings_on_right(cx: &mut TestAppContext) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(26.0),
                    bt: Ok(25.5),
                    inlet: Ok(28.0),
                    port_error: None,
                },
                // Connected poll (+3s)
                KapokSnapshot {
                    et: Ok(27.0),
                    bt: Ok(26.5),
                    inlet: Ok(29.0),
                    port_error: None,
                },
                // Recording sample #1 (Start -> 00:00)
                KapokSnapshot {
                    et: Ok(30.0),
                    bt: Ok(29.0),
                    inlet: Ok(33.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03)
                KapokSnapshot {
                    et: Ok(150.0),
                    bt: Ok(132.5),
                    inlet: Ok(210.0),
                    port_error: None,
                },
                // Connected poll after Stop (+3s)
                KapokSnapshot {
                    et: Ok(140.0),
                    bt: Ok(125.0),
                    inlet: Ok(190.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let win_width = px(1024.);
        let win_height = px(680.);
        let (handle, view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Verify Roast Time sits on the right side strictly above all 3 temperature readings.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let time_card = window.find("roast-time-card");
            let time_label = window.find("roast-time-label");
            let time_sub = window.find("roast-time-sub");
            let time_value = window.find("roast-time-value");

            assert!(time_card.visible());
            assert_eq!(time_label.value(), Some("Roast Time"));
            assert_eq!(time_sub.value(), Some("Ready"));
            assert_eq!(time_value.value(), Some("00:00"));

            assert!(
                time_card.bounds().center().x > win_width * 0.5,
                "expected roast time card on the right half, got {:?}",
                time_card.bounds()
            );

            for idx in 1usize..=3 {
                let ch_card = window.find(("channel-card", idx));
                let ch_value = window.find(("channel-value", idx));
                assert!(
                    time_card.bounds().bottom() <= ch_card.bounds().top(),
                    "expected roast time card ({:?}) above temperature card #{idx} ({:?})",
                    time_card.bounds(),
                    ch_card.bounds()
                );
                assert!(
                    time_value.bounds().bottom() <= ch_value.bounds().top(),
                    "expected roast time value ({:?}) above temperature value #{idx} ({:?})",
                    time_value.bounds(),
                    ch_value.bounds()
                );
            }

            // Bean (BT, ID 2) card displays strictly to the left of Exhaust (ET, ID 1) card,
            // followed by Inlet (ID 3) card on the right.
            let bt_card = window.find(("channel-card", 2usize));
            let et_card = window.find(("channel-card", 1usize));
            let inlet_card = window.find(("channel-card", 3usize));
            assert_eq!(window.find(("channel-name", 2usize)).value(), Some("BT"));
            assert_eq!(window.find(("channel-sub", 2usize)).value(), Some("Bean"));
            assert_eq!(window.find(("channel-name", 1usize)).value(), Some("ET"));
            assert_eq!(
                window.find(("channel-sub", 1usize)).value(),
                Some("Exhaust")
            );
            assert!(
                bt_card.bounds().right() <= et_card.bounds().left(),
                "expected Bean/BT card ({:?}) to the left of Exhaust/ET card ({:?})",
                bt_card.bounds(),
                et_card.bounds()
            );
            assert!(
                et_card.bounds().right() <= inlet_card.bounds().left(),
                "expected Exhaust/ET card ({:?}) to the left of Inlet card ({:?})",
                et_card.bounds(),
                inlet_card.bounds()
            );
        })
        .unwrap();

        // 2. Click On -> Connected: temperatures poll on right, while Roast Time stays 00:00 ("Ready").
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Ready"));
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("27.0 °C")
            );

            // 3. Click Start -> Recording: clock starts at 00:00 ("Elapsed") and ticks every second.
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Elapsed"));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:01"));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:03"));
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("150.0 °C")
            );
        })
        .unwrap();

        // 4. Click Stop -> returns to Connected: preserves final roast time ("00:03", "Stopped")
        //    while temperature readings keep polling.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:03"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Stopped"));
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("140.0 °C")
            );

            // 5. Clicking Start in Connected starts a new recording and resets Roast Time to 00:00.
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Elapsed"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn clicking_reset_in_connected_state_resets_chart_and_timer_while_keeping_live_polling(
        cx: &mut TestAppContext,
    ) {
        let reads = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));

        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(80.0),
                    bt: Ok(75.0),
                    inlet: Ok(100.0),
                    port_error: None,
                },
                // Recording sample #1 (00:00)
                KapokSnapshot {
                    et: Ok(120.0),
                    bt: Ok(110.0),
                    inlet: Ok(160.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03)
                KapokSnapshot {
                    et: Ok(165.0),
                    bt: Ok(150.0),
                    inlet: Ok(210.0),
                    port_error: None,
                },
                // Connected poll after Reset (+3s)
                KapokSnapshot {
                    et: Ok(155.5),
                    bt: Ok(142.3),
                    inlet: Ok(198.7),
                    port_error: None,
                },
            ]),
            reads: Arc::clone(&reads),
            closes: Arc::clone(&closes),
        };

        let (handle, view) = mount_test_window(cx, size(px(1024.), px(680.)), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. On -> Start -> advance 5s (2 samples recorded, timer at 00:05) -> Stop (Connected).
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Verify Connected state holds the recorded chart (2 samples) and stopped timer (00:05).
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Connected);
            assert_eq!(app.samples.len(), 2);
            assert_eq!(app.sample_count, 2);
            assert_eq!(app.elapsed_secs, 5);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Connected"));
            assert!(window.find("reset-button").visible());
            assert_eq!(window.find("roast-time-value").value(), Some("00:05"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Stopped"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:03 · 2 samples")
            );
            assert!(window.try_find("roast-chart-empty").is_none());

            // 2. Click 'Reset' button in 'Connected' state.
            window.click("reset-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 3. Verify chart and timer are reset, while state remains 'Connected', port stays open,
        //    and live right-side readings remain displayed and continue polling.
        assert_eq!(closes.load(Ordering::SeqCst), 0);
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        view.read_with(cx, |app, _| {
            assert_eq!(app.state, AppState::Connected);
            assert!(app.samples.is_empty());
            assert_eq!(app.sample_count, 0);
            assert_eq!(app.elapsed_secs, 0);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-status").value(), Some("Connected"));
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Ready"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );
            assert!(window.find("roast-chart-empty").visible());
            let a11y_plot = window.find_by_label(
                "Roast profile chart: Roast Time on x-axis, Temperature in °C on y-axis (0 samples)",
            );
            assert!(a11y_plot.visible());
            // Existing live reading on the right is still visible immediately after Reset:
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("165.0 °C")
            );
        })
        .unwrap();

        // Advancing 3s confirms Connected polling continues after Reset without plotting to chart.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("channel-value", 1usize)).value(),
                Some("155.5 °C")
            );
            assert_eq!(
                window.find(("channel-value", 2usize)).value(),
                Some("142.3 °C")
            );
            assert_eq!(
                window.find(("channel-value", 3usize)).value(),
                Some("198.7 °C")
            );
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );
        })
        .unwrap();
    }

    fn replace_event_field_text(
        window: &mut Window,
        field_id: (&'static str, usize),
        text: &str,
        cx: &mut App,
    ) {
        window.within(field_id).click("input-state", cx);
        let select_all = if cx.platform_info().is_mac() {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        window.press(select_all, cx);
        window.press("backspace", cx);
        window.input(text, cx);
    }

    #[gpui_kit::test]
    fn bottom_event_buttons_mark_roasting_events_and_edit_events_dialog_edits_them(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(190.0),
                    bt: Ok(180.0),
                    inlet: Ok(230.0),
                    port_error: None,
                },
                // Recording sample #1 (00:00 -> Charge)
                KapokSnapshot {
                    et: Ok(188.0),
                    bt: Ok(175.0),
                    inlet: Ok(225.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03 -> Dry End)
                KapokSnapshot {
                    et: Ok(172.0),
                    bt: Ok(152.4),
                    inlet: Ok(240.0),
                    port_error: None,
                },
                // Recording sample #3 (00:06 -> 1st Crack)
                KapokSnapshot {
                    et: Ok(212.0),
                    bt: Ok(196.8),
                    inlet: Ok(265.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let win_width = px(1080.);
        let win_height = px(720.);
        let (handle, view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Verify the bottom row of 7 roasting event buttons sits below the chart and right panel
        //    in the exact requested left-to-right order.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let chart_panel = window.find("roast-chart-panel");
            let right_panel = window.find("roast-right-panel");
            let event_bar = window.find("roast-event-buttons");
            assert!(event_bar.visible());
            assert!(
                event_bar.bounds().top() >= chart_panel.bounds().bottom(),
                "expected event button bar ({:?}) below chart panel ({:?})",
                event_bar.bounds(),
                chart_panel.bounds()
            );
            assert!(
                event_bar.bounds().top() >= right_panel.bounds().bottom(),
                "expected event button bar ({:?}) below right panel ({:?})",
                event_bar.bounds(),
                right_panel.bounds()
            );
            assert!(
                event_bar.bounds().bottom() >= win_height - px(24.),
                "expected event button bar near bottom edge, got {:?}",
                event_bar.bounds()
            );

            let mut prev_right = px(0.);
            for preset in RoastEventPreset::ALL {
                let btn_by_id = window.find(preset.button_id());
                assert!(btn_by_id.visible());
                let btn_by_label = window.within("roast-event-buttons").find_by_label(preset.label());
                assert_eq!(btn_by_label.role(), Some(Role::Button));
                assert!(
                    btn_by_id.bounds().left() >= prev_right,
                    "expected {} ({:?}) to the right of previous button ({:?})",
                    preset.label(),
                    btn_by_id.bounds(),
                    prev_right
                );
                prev_right = btn_by_id.bounds().right();
            }
        })
        .unwrap();

        // 2. Start recording and click event buttons to mark (name, time, temperature) on the chart.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // At 00:00 (BT = 175.0 °C), click 'Charge'.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-charge", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Advance 3s -> 00:03 (BT = 152.4 °C), click 'Dry End'.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-dry-end", cx);
        })
        .unwrap();

        // Advance 3s -> 00:06 (BT = 196.8 °C), click '1st Crack'.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-1st-crack", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-chart-events-summary").value(),
                Some("3 events")
            );
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 175.0),
                    RoastEvent::new("Dry End", 3.0, 152.4),
                    RoastEvent::new("1st Crack", 6.0, 196.8),
                ]
            );
        });

        // 3. Open 'Config' -> 'Edit Events...' menu item to pop up the Edit Events dialog.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            let edit_item = window.find_by_label(EDIT_EVENTS_MENU_ITEM_LABEL);
            assert!(edit_item.visible());
            assert_eq!(edit_item.role(), Some(Role::MenuItem));
            window.click(1usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 4. Verify marked events are pre-filled, validate bad input, edit/delete/add events, and Apply.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            let dialog = window.find_by_label(EDIT_EVENTS_DIALOG_TITLE);
            assert_eq!(dialog.role(), Some(Role::Dialog));
            assert!(window.find("edit-events-panel").visible());

            assert_eq!(
                window
                    .within(("event-name-field", 0usize))
                    .find("input-state")
                    .value(),
                Some("Charge")
            );
            assert_eq!(
                window
                    .within(("event-time-field", 0usize))
                    .find("input-state")
                    .value(),
                Some("00:00")
            );
            assert_eq!(
                window
                    .within(("event-temp-field", 0usize))
                    .find("input-state")
                    .value(),
                Some("175.0")
            );
            assert_eq!(
                window
                    .within(("event-name-field", 2usize))
                    .find("input-state")
                    .value(),
                Some("1st Crack")
            );
            assert_eq!(
                window
                    .within(("event-time-field", 2usize))
                    .find("input-state")
                    .value(),
                Some("00:06")
            );
            assert_eq!(
                window
                    .within(("event-temp-field", 2usize))
                    .find("input-state")
                    .value(),
                Some("196.8")
            );

            // Invalid MM:SS seconds keeps dialog open and reports error.
            replace_event_field_text(window, ("event-time-field", 2usize), "01:99", cx);
            window.click("edit-events-apply", cx);
            assert!(window.has_active_dialog(cx));
            assert_eq!(
                window.find("edit-events-error").value(),
                Some("Event #3: seconds in MM:SS must be less than 60.")
            );

            // Fix and customize (name, time, temperature), delete Dry End (row 1), and add Drop (row 3).
            replace_event_field_text(
                window,
                ("event-name-field", 2usize),
                "First Crack Start",
                cx,
            );
            replace_event_field_text(window, ("event-time-field", 2usize), "08:45", cx);
            assert!(window.try_find("edit-events-error").is_none());
            replace_event_field_text(window, ("event-temp-field", 2usize), "198.5", cx);

            window.click(("event-delete-btn", 1usize), cx);
            window.click("edit-events-add", cx);
            replace_event_field_text(window, ("event-name-field", 3usize), "Drop", cx);
            replace_event_field_text(window, ("event-time-field", 3usize), "10:30", cx);
            replace_event_field_text(window, ("event-temp-field", 3usize), "210.2", cx);

            window.click("edit-events-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 175.0),
                    RoastEvent::new("First Crack Start", 525.0, 198.5),
                    RoastEvent::new("Drop", 630.0, 210.2),
                ]
            );
        });

        // 5. Re-open Edit Events..., click Clear All then Cancel -> saved events remain untouched.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            window.click(1usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("edit-events-clear", cx);
            assert!(window.find("edit-events-empty").visible());
            window.click("edit-events-cancel", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(app.events.len(), 3);
        });

        // 6. Stop recording -> Connected -> Reset clears events alongside chart samples and timer.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("reset-button", cx);
            window.render_frame(cx);
            assert!(window.try_find("roast-chart-events-summary").is_none());
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            assert!(app.events.is_empty());
        });
    }

    #[gpui_kit::test]
    fn displays_roasting_phases_below_temperatures_on_right_panel_and_updates_live_and_completed_phases(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(195.0),
                    bt: Ok(185.0),
                    inlet: Ok(240.0),
                    port_error: None,
                },
                // Recording sample #1 (00:00 -> Charge marked at 180.0 °C)
                KapokSnapshot {
                    et: Ok(190.0),
                    bt: Ok(180.0),
                    inlet: Ok(235.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03 -> ongoing Dry at 150.0 °C)
                KapokSnapshot {
                    et: Ok(168.0),
                    bt: Ok(150.0),
                    inlet: Ok(245.0),
                    port_error: None,
                },
                // Recording sample #3 (00:06 -> Dry End marked at 155.0 °C)
                KapokSnapshot {
                    et: Ok(176.0),
                    bt: Ok(155.0),
                    inlet: Ok(252.0),
                    port_error: None,
                },
                // Recording sample #4 (00:09 -> ongoing Maillard at 182.5 °C)
                KapokSnapshot {
                    et: Ok(202.0),
                    bt: Ok(182.5),
                    inlet: Ok(265.0),
                    port_error: None,
                },
                // Recording sample #5 (00:12 -> 1st Crack marked at 196.0 °C)
                KapokSnapshot {
                    et: Ok(215.0),
                    bt: Ok(196.0),
                    inlet: Ok(272.0),
                    port_error: None,
                },
                // Recording sample #6 (00:15 -> ongoing Develop, then Drop marked at 208.4 °C)
                KapokSnapshot {
                    et: Ok(226.0),
                    bt: Ok(208.4),
                    inlet: Ok(278.0),
                    port_error: None,
                },
                // Recording sample #7 (00:18 -> post-Drop cooldown at 170.0 °C)
                KapokSnapshot {
                    et: Ok(185.0),
                    bt: Ok(170.0),
                    inlet: Ok(210.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let win_width = px(1080.);
        let win_height = px(720.);
        let (handle, view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Verify layout: Roasting Phases panel sits on the right panel strictly below the
        //    temperature readings and above the roast controls, displaying Dry, Maillard, Develop.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let chart_panel = window.find("roast-chart-panel");
            let right_panel = window.find("roast-right-panel");
            let temp_panel = window.find("top-right-readings");
            let phases_panel = window.find("roast-phases-panel");
            let controls_panel = window.find("roast-controls");

            assert!(phases_panel.visible());
            assert_eq!(
                window.find("roast-phases-header").value(),
                Some("Roasting Phases")
            );
            assert!(
                phases_panel.bounds().center().x > win_width * 0.5,
                "expected phases panel on right half, got {:?}",
                phases_panel.bounds()
            );
            assert!(
                phases_panel.bounds().left() >= chart_panel.bounds().right(),
                "expected phases panel ({:?}) to the right of chart panel ({:?})",
                phases_panel.bounds(),
                chart_panel.bounds()
            );
            assert!(
                phases_panel.bounds().left() >= right_panel.bounds().left()
                    && phases_panel.bounds().right() <= right_panel.bounds().right(),
                "expected phases panel ({:?}) inside right panel ({:?})",
                phases_panel.bounds(),
                right_panel.bounds()
            );
            assert!(
                phases_panel.bounds().top() >= temp_panel.bounds().bottom(),
                "expected phases panel ({:?}) below temperatures panel ({:?})",
                phases_panel.bounds(),
                temp_panel.bounds()
            );
            for idx in 1usize..=3 {
                let ch_card = window.find(("channel-card", idx));
                assert!(
                    phases_panel.bounds().top() >= ch_card.bounds().bottom(),
                    "expected phases panel ({:?}) below channel card #{idx} ({:?})",
                    phases_panel.bounds(),
                    ch_card.bounds()
                );
            }
            assert!(
                phases_panel.bounds().bottom() <= controls_panel.bounds().top(),
                "expected phases panel ({:?}) above controls panel ({:?})",
                phases_panel.bounds(),
                controls_panel.bounds()
            );

            let mut prev_right = px(0.);
            for phase in RoastPhase::ALL {
                let card = window.find(phase.card_id());
                assert!(card.visible());
                assert!(
                    card.bounds().left() >= prev_right,
                    "expected {} card ({:?}) to the right of {:?}",
                    phase.label(),
                    card.bounds(),
                    prev_right
                );
                prev_right = card.bounds().right();

                assert_eq!(window.find(phase.name_id()).value(), Some(phase.label()));
                assert_eq!(window.find(phase.time_id()).value(), Some("--:--"));
                assert_eq!(window.find(phase.pct_id()).value(), Some("--.-%"));
                assert_eq!(window.find(phase.temp_diff_id()).value(), Some("--.- °C"));
            }
        })
        .unwrap();

        // 2. Connect -> Start recording at 00:00 (BT = 180.0 °C) -> Click Charge.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-charge", cx);
            window.render_frame(cx);
            assert_eq!(window.find("phase-time-dry").value(), Some("00:00"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("0.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("0.0 °C"));
            assert_eq!(window.find("phase-time-maillard").value(), Some("--:--"));
            assert_eq!(window.find("phase-time-develop").value(), Some("--:--"));
        })
        .unwrap();

        // 3. Advance 1s (clock tick between 3s sensor polls) -> Dry updates live time & ratio;
        //    then advance remaining 2s -> 00:03 (BT = 150.0 °C) without Dry End.
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("phase-time-dry").value(), Some("00:01"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("100.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("0.0 °C"));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("phase-time-dry").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("100.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-30.0 °C"));
            assert_eq!(window.find("phase-time-maillard").value(), Some("--:--"));
            assert_eq!(window.find("phase-pct-maillard").value(), Some("--.-%"));
            assert_eq!(window.find("phase-temp-maillard").value(), Some("--.- °C"));
        })
        .unwrap();

        // 4. Advance 3s -> 00:06 (BT = 155.0 °C) -> Click Dry End, then advance 3s -> 00:09 (BT = 182.5 °C).
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-dry-end", cx);
        })
        .unwrap();

        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Dry completed: 00:06 of 00:09 = 66.7%, 155.0 - 180.0 = -25.0 °C
            assert_eq!(window.find("phase-time-dry").value(), Some("00:06"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("66.7%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-25.0 °C"));
            // Maillard live: 00:03 of 00:09 = 33.3%, 182.5 - 155.0 = +27.5 °C
            assert_eq!(window.find("phase-time-maillard").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-maillard").value(), Some("33.3%"));
            assert_eq!(window.find("phase-temp-maillard").value(), Some("+27.5 °C"));
            // Develop not started yet
            assert_eq!(window.find("phase-time-develop").value(), Some("--:--"));
        })
        .unwrap();

        // 5. Advance 3s -> 00:12 (BT = 196.0 °C) -> Click 1st Crack, then advance 3s -> 00:15 (BT = 208.4 °C).
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-1st-crack", cx);
        })
        .unwrap();

        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Dry: 00:06 of 00:15 = 40.0%, -25.0 °C
            assert_eq!(window.find("phase-time-dry").value(), Some("00:06"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("40.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-25.0 °C"));
            // Maillard: 00:06 of 00:15 = 40.0%, 196.0 - 155.0 = +41.0 °C
            assert_eq!(window.find("phase-time-maillard").value(), Some("00:06"));
            assert_eq!(window.find("phase-pct-maillard").value(), Some("40.0%"));
            assert_eq!(window.find("phase-temp-maillard").value(), Some("+41.0 °C"));
            // Develop live: 00:03 of 00:15 = 20.0%, 208.4 - 196.0 = +12.4 °C
            assert_eq!(window.find("phase-time-develop").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-develop").value(), Some("20.0%"));
            assert_eq!(window.find("phase-temp-develop").value(), Some("+12.4 °C"));

            // 6. Click Drop at 00:15 (BT = 208.4 °C) to lock Develop phase.
            window.click("event-btn-drop", cx);
        })
        .unwrap();

        // Advancing another 3s -> 00:18 (BT = 170.0 °C) preserves locked completed phases.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("phase-time-dry").value(), Some("00:06"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("40.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-25.0 °C"));
            assert_eq!(window.find("phase-time-maillard").value(), Some("00:06"));
            assert_eq!(window.find("phase-pct-maillard").value(), Some("40.0%"));
            assert_eq!(window.find("phase-temp-maillard").value(), Some("+41.0 °C"));
            assert_eq!(window.find("phase-time-develop").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-develop").value(), Some("20.0%"));
            assert_eq!(window.find("phase-temp-develop").value(), Some("+12.4 °C"));

            // 7. Stop -> Reset clears all phases back to placeholders.
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("reset-button", cx);
            window.render_frame(cx);
            for phase in RoastPhase::ALL {
                assert_eq!(window.find(phase.time_id()).value(), Some("--:--"));
                assert_eq!(window.find(phase.pct_id()).value(), Some("--.-%"));
                assert_eq!(window.find(phase.temp_diff_id()).value(), Some("--.- °C"));
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn charge_event_rebases_roast_start_time_to_zero_and_previous_samples_to_negative(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(200.0),
                    bt: Ok(194.0),
                    inlet: Ok(245.0),
                    port_error: None,
                },
                // Pre-charge sample #1 (00:00 -> will rebase to -00:08)
                KapokSnapshot {
                    et: Ok(201.0),
                    bt: Ok(195.0),
                    inlet: Ok(246.0),
                    port_error: None,
                },
                // Pre-charge sample #2 (00:03 -> will rebase to -00:05)
                KapokSnapshot {
                    et: Ok(202.0),
                    bt: Ok(196.0),
                    inlet: Ok(247.0),
                    port_error: None,
                },
                // Pre-charge sample #3 (00:06 -> will rebase to -00:02; Charge occurs at 00:08)
                KapokSnapshot {
                    et: Ok(203.0),
                    bt: Ok(197.0),
                    inlet: Ok(248.0),
                    port_error: None,
                },
                // Post-charge sample #4 (raw 00:09 -> rebased 00:01 after Charge)
                KapokSnapshot {
                    et: Ok(180.0),
                    bt: Ok(162.0),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Post-charge sample #5 (raw 00:12 -> rebased 00:04 after Charge -> Dry End)
                KapokSnapshot {
                    et: Ok(174.0),
                    bt: Ok(152.0),
                    inlet: Ok(255.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Connect and start recording pre-charge drum temperatures for 8 seconds (3 samples at 0s, 3s, 6s).
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();

        // Verify pre-charge state at 00:08 before Charge occurs.
        view.read_with(cx, |app, _| {
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![0.0, 3.0, 6.0]);
            assert_eq!(app.roast_time_secs(), 8.0);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:08"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:06 · 3 samples")
            );
        })
        .unwrap();

        // 2. Click Charge at 00:08 (BT = 197.0 °C):
        //    - Charge time becomes roast start time 00:00
        //    - Previous samples [0.0, 3.0, 6.0] rebase to negative values [-8.0, -5.0, -2.0]
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-charge", cx);
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("-00:02 · 3 samples")
            );
            assert_eq!(window.find("phase-time-dry").value(), Some("00:00"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("0.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("0.0 °C"));
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![-8.0, -5.0, -2.0]);
            assert_eq!(app.events, vec![RoastEvent::new("Charge", 0.0, 197.0)]);
            assert_eq!(app.roast_time_secs(), 0.0);
        });

        // 3. Advance 1s (raw 00:09 -> rebased 00:01): Sample #4 is recorded at +1.0s (00:01).
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:01"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:01 · 4 samples")
            );
            assert_eq!(window.find("phase-time-dry").value(), Some("00:01"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("100.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-35.0 °C"));
        })
        .unwrap();

        // 4. Advance 3s (raw 00:12 -> rebased 00:04): Sample #5 recorded at +4.0s, mark Dry End.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-dry-end", cx);
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:04"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:04 · 5 samples")
            );
            assert_eq!(window.find("phase-time-dry").value(), Some("00:04"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("100.0%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-45.0 °C"));
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![-8.0, -5.0, -2.0, 1.0, 4.0]);
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 197.0),
                    RoastEvent::new("Dry End", 4.0, 152.0),
                ]
            );
        });

        // 5. Stop -> Reset clears charge offset along with samples, events, and timer.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("reset-button", cx);
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
            assert_eq!(window.find("roast-time-sub").value(), Some("Ready"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:00 · 0 samples")
            );
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            assert_eq!(app.charge_offset_secs, 0.0);
            assert_eq!(app.roast_time_secs(), 0.0);
            assert!(app.samples.is_empty());
            assert!(app.events.is_empty());
        });
    }

    struct SlowSerialSource {
        delays: VecDeque<Duration>,
        default_delay: Duration,
        next_bt: f64,
    }

    impl TemperatureSource for SlowSerialSource {
        fn read_temperatures(&mut self) -> KapokSnapshot {
            let bt = self.next_bt;
            self.next_bt += 1.0;
            KapokSnapshot {
                et: Ok(bt + 15.0),
                bt: Ok(bt),
                inlet: Ok(bt + 55.0),
                port_error: None,
            }
        }

        fn close(&mut self) {}

        fn simulated_read_delay(&mut self) -> Duration {
            self.delays.pop_front().unwrap_or(self.default_delay)
        }
    }

    #[gpui_kit::test]
    fn slow_and_overrunning_serial_polls_do_not_accumulate_drift_between_events_and_curve(
        cx: &mut TestAppContext,
    ) {
        // 1. Simulate a slow RS-485 bus where every 3-channel poll takes 1.2s (plus one 4.2s overrun stall).
        //    Poll #0 is Connected ('On': 0ms), then Recording polls:
        //    - Recording Poll #1 at 0.0s takes 1.2s (finishes at 1.2s) -> Sample @ 0.0s
        //    - Recording Poll #2..#11 at 3.0s..30.0s each take 1.2s -> Samples @ 3.0s..30.0s
        //    - Charge clicked right after Poll #11 finishes at 31.2s (or at 30.0s before Poll #11 finishes)
        //    - Recording Poll #12 at 33.0s stalls for 4.2s (finishes at 37.2s, skipping 36.0s slot)
        //    - Recording Poll #13 resumes on grid at 39.0s (takes 1.2s, finishes at 40.2s)
        let mut delays = VecDeque::new();
        delays.push_back(Duration::ZERO); // Connected poll on 'On'
        for _ in 0..11 {
            delays.push_back(Duration::from_millis(1200)); // Recording polls @ 0s..=30s
        }
        delays.push_back(Duration::from_millis(4200)); // Overrun stall @ 33s -> finishes @ 37.2s
        delays.push_back(Duration::from_millis(200)); // Recovery poll @ 39s -> finishes @ 39.2s

        let slow_source = SlowSerialSource {
            delays,
            default_delay: Duration::from_millis(1200),
            next_bt: 150.0,
        };

        let (handle, view) =
            mount_test_window(cx, size(px(1080.), px(720.)), Box::new(slow_source));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Advance 30.0s -> 10 full 3s intervals elapsed; Poll #11 starts at 30.0s and finishes at 31.2s.
        // At 30.0s, click Charge: elapsed_secs == 30, samples #1..#10 (0.0..=27.0) are already recorded,
        // and in-flight Poll #11 (started at 30.0s) completes at 31.2s right at rebased 0.0s!
        cx.executor().advance_clock(Duration::from_secs(30));
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:30"));
            window.click("event-btn-charge", cx);
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:00"));
        })
        .unwrap();

        // Advance 9.5s (total 39.5s since Start = 9.5s since Charge):
        // - At 31.2s: in-flight Poll #11 (started @ 30.0s) completes -> rebased 0.0s
        // - At 33.0s: Poll #12 starts (rebased 3.0s) and stalls 4.2s until 37.2s (skipping 36.0s)
        // - At 39.0s: Poll #13 starts (rebased 9.0s) and finishes at 39.2s!
        cx.executor().advance_clock(Duration::from_millis(9500));
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            // Mark Dry End at 39.5s (roast clock = 00:09, latest curve point = 00:09 -> 0s drift!).
            window.click("event-btn-dry-end", cx);
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:09"));
            assert_eq!(
                window.find("roast-chart-summary").value(),
                Some("00:09 · 13 samples")
            );
            assert_eq!(window.find("phase-time-dry").value(), Some("00:09"));
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            let sample_times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(
                sample_times,
                vec![
                    -30.0, -27.0, -24.0, -21.0, -18.0, -15.0, -12.0, -9.0, -6.0, -3.0, 0.0, 3.0,
                    9.0,
                ]
            );
            let dry_end = app
                .events
                .iter()
                .find(|ev| ev.name == "Dry End")
                .expect("Dry End event marked");
            let latest_curve_secs = app.samples.last().unwrap().elapsed_secs;
            assert_eq!(dry_end.time_secs, 9.0);
            assert_eq!(latest_curve_secs, 9.0);
        });
    }

    #[gpui_kit::test]
    fn phases_menu_dialog_configures_auto_charge_dry_end_and_drop_detection(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(160.0),
                    bt: Ok(148.0),
                    inlet: Ok(210.0),
                    port_error: None,
                },
                // Recording sample #1 (raw 00:00 -> preheat below 155 °C, will rebase to -00:06)
                KapokSnapshot {
                    et: Ok(165.0),
                    bt: Ok(152.0),
                    inlet: Ok(215.0),
                    port_error: None,
                },
                // Recording sample #2 (raw 00:03 -> preheat crosses 155 °C BEFORE Charge; will rebase to -00:03)
                KapokSnapshot {
                    et: Ok(175.0),
                    bt: Ok(158.0),
                    inlet: Ok(225.0),
                    port_error: None,
                },
                // Recording sample #3 (raw 00:06 -> preheat peak 195.0 °C right before Charge; will rebase to 00:00)
                KapokSnapshot {
                    et: Ok(205.0),
                    bt: Ok(195.0),
                    inlet: Ok(245.0),
                    port_error: None,
                },
                // Recording sample #4 (raw 00:09 -> BT plunges to 165.0 °C -> triggers auto-Charge @ 195.0 °C, NOT auto-Drop!)
                KapokSnapshot {
                    et: Ok(185.0),
                    bt: Ok(165.0),
                    inlet: Ok(248.0),
                    port_error: None,
                },
                // Recording sample #5 (rebased 00:06 -> BT falls through 155 °C to 140.0 °C -> must NOT trigger Dry End)
                KapokSnapshot {
                    et: Ok(170.0),
                    bt: Ok(140.0),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Recording sample #6 (rebased 00:09 -> Turning point 105.0 °C)
                KapokSnapshot {
                    et: Ok(162.0),
                    bt: Ok(105.0),
                    inlet: Ok(252.0),
                    port_error: None,
                },
                // Recording sample #7 (rebased 00:12 -> BT rises to 151.0 °C, above default 150 but below custom 155 °C)
                KapokSnapshot {
                    et: Ok(182.0),
                    bt: Ok(151.0),
                    inlet: Ok(258.0),
                    port_error: None,
                },
                // Recording sample #8 (rebased 00:15 -> BT reaches 156.2 °C >= 155 °C -> triggers auto-Dry End!)
                KapokSnapshot {
                    et: Ok(188.0),
                    bt: Ok(156.2),
                    inlet: Ok(262.0),
                    port_error: None,
                },
                // Recording sample #9 (rebased 00:18 -> BT = 196.4 °C -> user marks 1st Crack)
                KapokSnapshot {
                    et: Ok(216.0),
                    bt: Ok(196.4),
                    inlet: Ok(270.0),
                    port_error: None,
                },
                // Recording sample #10 (rebased 00:21 -> BT = 208.0 °C peak before discharge)
                KapokSnapshot {
                    et: Ok(225.0),
                    bt: Ok(208.0),
                    inlet: Ok(274.0),
                    port_error: None,
                },
                // Recording sample #11 (rebased 00:24 -> BT drops suddenly to 170.0 °C after 1st Crack -> triggers auto-Drop @ 00:21, 208.0 °C!)
                KapokSnapshot {
                    et: Ok(190.0),
                    bt: Ok(170.0),
                    inlet: Ok(215.0),
                    port_error: None,
                },
                // Recording sample #12 (rebased 00:27 -> cooldown continues 135.0 °C -> Drop must not re-trigger)
                KapokSnapshot {
                    et: Ok(160.0),
                    bt: Ok(135.0),
                    inlet: Ok(185.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Default PhasesConfig has all 3 auto-detectors enabled and target Dry End = 150.0 °C.
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.phases_config,
                PhasesConfig {
                    auto_charge: true,
                    auto_dry_end: true,
                    dry_end_temp_c: 150.0,
                    auto_drop: true,
                }
            );
        });

        // 2. Open Config -> Phases... menu item and verify the 3 checkboxes are checked by default.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.within("menu-bar").click("menu", cx);
            let phases_item = window.find_by_label(PHASES_CONFIG_MENU_ITEM_LABEL);
            assert!(phases_item.visible());
            assert_eq!(phases_item.role(), Some(Role::MenuItem));
            window.click(2usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            let dialog = window.find_by_label(PHASES_CONFIG_DIALOG_TITLE);
            assert_eq!(dialog.role(), Some(Role::Dialog));
            assert!(window.find("phases-config-panel").visible());

            let charge_cb = window.find("phases-auto-charge-checkbox");
            let dry_end_cb = window.find("phases-auto-dry-end-checkbox");
            let drop_cb = window.find("phases-auto-drop-checkbox");
            assert_eq!(charge_cb.role(), Some(Role::CheckBox));
            assert_eq!(dry_end_cb.role(), Some(Role::CheckBox));
            assert_eq!(drop_cb.role(), Some(Role::CheckBox));
            assert_eq!(charge_cb.checked(), Some(true));
            assert_eq!(dry_end_cb.checked(), Some(true));
            assert_eq!(drop_cb.checked(), Some(true));
            assert_eq!(
                window.within("dry-end-temp-field").find("input-state").value(),
                Some("150")
            );

            // Invalid temperature reports an error and keeps dialog open.
            replace_field_text(window, "dry-end-temp-field", "-10", cx);
            window.click("phases-config-apply", cx);
            assert!(window.has_active_dialog(cx));
            assert!(window.find("phases-config-error").visible());

            // Customize target Dry End temperature to 155 °C and verify checkboxes toggle cleanly.
            replace_field_text(window, "dry-end-temp-field", "154", cx);
            assert!(window.try_find("phases-config-error").is_none());
            window.within("dry-end-temp-field").click("increment", cx);
            assert_eq!(
                window.within("dry-end-temp-field").find("input-state").value(),
                Some("155")
            );

            window.click("phases-auto-charge-checkbox", cx);
            assert_eq!(
                window.find("phases-auto-charge-checkbox").checked(),
                Some(false)
            );
            window.click("phases-auto-charge-checkbox", cx);
            assert_eq!(
                window.find("phases-auto-charge-checkbox").checked(),
                Some(true)
            );

            window.click("phases-config-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.phases_config,
                PhasesConfig {
                    auto_charge: true,
                    auto_dry_end: true,
                    dry_end_temp_c: 155.0,
                    auto_drop: true,
                }
            );
        });

        // 3. Re-open Phases..., uncheck a box, verify Reset Defaults restores all 3 checked + 150 °C,
        //    then Cancel preserves the saved 155 °C config.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            window.click(2usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("phases-auto-charge-checkbox").checked(), Some(true));
            assert_eq!(
                window.within("dry-end-temp-field").find("input-state").value(),
                Some("155")
            );
            window.click("phases-auto-drop-checkbox", cx);
            assert_eq!(
                window.find("phases-auto-drop-checkbox").checked(),
                Some(false)
            );
            window.click("phases-config-reset", cx);
            assert_eq!(
                window.find("phases-auto-charge-checkbox").checked(),
                Some(true)
            );
            assert_eq!(
                window.find("phases-auto-dry-end-checkbox").checked(),
                Some(true)
            );
            assert_eq!(
                window.find("phases-auto-drop-checkbox").checked(),
                Some(true)
            );
            assert_eq!(
                window.within("dry-end-temp-field").find("input-state").value(),
                Some("150")
            );
            window.click("phases-config-cancel", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert!(app.phases_config.auto_charge);
            assert!(app.phases_config.auto_dry_end);
            assert_eq!(app.phases_config.dry_end_temp_c, 155.0);
            assert!(app.phases_config.auto_drop);
        });

        // 4. Connect and start recording.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Advance through preheat samples #2 (00:03, 158 °C) and #3 (00:06, 195 °C):
        // Crossing 155 °C during preheat before Charge must NOT auto-generate Dry End.
        cx.executor().advance_clock(THREE_SEC_POLL * 2);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert!(app.events.is_empty());
        });

        // 5. Advance 3s -> sample #4 (BT drops suddenly 195.0 -> 165.0 °C):
        //    - Auto-generates 'Charge' at (00:00, 195.0 °C) and rebases pre-charge samples to [-6.0, -3.0]
        //    - Must NOT auto-generate 'Drop' because '1st Crack' has not been generated yet!
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert_eq!(app.events, vec![RoastEvent::new("Charge", 0.0, 195.0)]);
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![-6.0, -3.0, 0.0, 3.0]);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("roast-time-value").value(), Some("00:03"));
            assert_eq!(window.find("phase-time-dry").value(), Some("00:03"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-30.0 °C"));
        })
        .unwrap();

        // 6. Advance through sample #5 (140 °C), #6 (105 °C), and #7 (151.0 °C < 155.0 °C):
        //    - Rising from 105.0 -> 151.0 °C auto-generates 'Turning Point' at (00:09, 105.0 °C)!
        //    - Dry End still NOT generated at 151.0 °C because custom target is 155 °C.
        cx.executor().advance_clock(THREE_SEC_POLL * 3);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 195.0),
                    RoastEvent::new("Turning Point", 9.0, 105.0),
                ]
            );
        });

        // 7. Advance 3s -> sample #8 (rebased 00:15, BT = 156.2 °C >= 155.0 °C):
        //    Auto-generates 'Dry End' at (00:15, 156.2 °C)!
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 195.0),
                    RoastEvent::new("Turning Point", 9.0, 105.0),
                    RoastEvent::new("Dry End", 15.0, 156.2),
                ]
            );
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("phase-time-dry").value(), Some("00:15"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-38.8 °C"));
            assert_eq!(window.find("phase-time-maillard").value(), Some("00:00"));
        })
        .unwrap();

        // 8. Advance 3s -> sample #9 (rebased 00:18, BT = 196.4 °C), mark '1st Crack',
        //    then advance through sample #10 (00:21, 208.0 °C), sample #11 (00:24, sudden drop to 170.0 °C),
        //    and sample #12 (00:27, cooldown 135.0 °C).
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-1st-crack", cx);
        })
        .unwrap();

        cx.executor().advance_clock(THREE_SEC_POLL * 3);
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 195.0),
                    RoastEvent::new("Turning Point", 9.0, 105.0),
                    RoastEvent::new("Dry End", 15.0, 156.2),
                    RoastEvent::new("1st Crack", 18.0, 196.4),
                    RoastEvent::new("Drop", 21.0, 208.0),
                ]
            );
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-chart-events-summary").value(),
                Some("5 events")
            );
            // Total roast [Charge 00:00 .. Drop 00:21] = 21s:
            // Dry = 15s (71.4%, -38.8 °C), Maillard = 3s (14.3%, +40.2 °C), Develop = 3s (14.3%, +11.6 °C)
            assert_eq!(window.find("phase-time-dry").value(), Some("00:15"));
            assert_eq!(window.find("phase-pct-dry").value(), Some("71.4%"));
            assert_eq!(window.find("phase-temp-dry").value(), Some("-38.8 °C"));
            assert_eq!(window.find("phase-time-maillard").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-maillard").value(), Some("14.3%"));
            assert_eq!(window.find("phase-temp-maillard").value(), Some("+40.2 °C"));
            assert_eq!(window.find("phase-time-develop").value(), Some("00:03"));
            assert_eq!(window.find("phase-pct-develop").value(), Some("14.3%"));
            assert_eq!(window.find("phase-temp-develop").value(), Some("+11.6 °C"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn displays_bt_ror_below_channel_temperatures_above_phases_and_plots_ror_curve_on_right_y_axis(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll #1 (On -> t=0s: BT = 180.0 °C, first poll -> "--.- °C/min")
                KapokSnapshot {
                    et: Ok(200.0),
                    bt: Ok(180.0),
                    inlet: Ok(245.0),
                    port_error: None,
                },
                // Connected poll #2 (+3s: BT = 180.6 °C -> +12.0 °C/min even while ET drops & Inlet errors)
                KapokSnapshot {
                    et: Ok(192.0),
                    bt: Ok(180.6),
                    inlet: Err("No sensor".to_string()),
                    port_error: None,
                },
                // Recording sample #1 (Start -> 00:00: BT = 190.0 °C -> "--.- °C/min")
                KapokSnapshot {
                    et: Ok(205.0),
                    bt: Ok(190.0),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Recording sample #2 (00:03: BT = 189.1 °C -> -18.0 °C/min)
                KapokSnapshot {
                    et: Ok(204.0),
                    bt: Ok(189.1),
                    inlet: Ok(251.0),
                    port_error: None,
                },
                // Recording sample #3 (00:06: BT = 190.3 °C -> +24.0 °C/min, ET errors -> BT-only unaffected)
                KapokSnapshot {
                    et: Err("Timeout".to_string()),
                    bt: Ok(190.3),
                    inlet: Ok(255.0),
                    port_error: None,
                },
                // Recording sample #4 (00:09: BT = 191.2 °C -> +18.0 °C/min)
                KapokSnapshot {
                    et: Ok(210.0),
                    bt: Ok(191.2),
                    inlet: Ok(258.0),
                    port_error: None,
                },
                // Recording sample #5 (00:12: BT sensor error -> "--.- °C/min" and error subtitle)
                KapokSnapshot {
                    et: Ok(212.0),
                    bt: Err("No sensor".to_string()),
                    inlet: Ok(260.0),
                    port_error: None,
                },
                // Recording sample #6 (00:15: BT recovers 193.0 °C -> 1st point after gap -> "--.- °C/min")
                KapokSnapshot {
                    et: Ok(214.0),
                    bt: Ok(193.0),
                    inlet: Ok(262.0),
                    port_error: None,
                },
                // Recording sample #7 (00:18: BT = 193.6 °C -> resumes at +12.0 °C/min)
                KapokSnapshot {
                    et: Ok(216.0),
                    bt: Ok(193.6),
                    inlet: Ok(264.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let win_width = px(1080.);
        let win_height = px(720.);
        let (handle, view) =
            mount_test_window(cx, size(win_width, win_height), Box::new(scripted));
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
        });

        // 1. Verify layout:
        //    - Right Y-axis RoR header & RoR legend item appear on the chart panel
        //    - RoR readout card sits on the right panel strictly below all 3 channel temperature cards
        //      and strictly above the Roasting Phases panel.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            let chart_canvas = window.find("roast-chart-canvas");
            let temp_y_label = window.find("roast-chart-y-label");
            let ror_y_label = window.find("roast-chart-ror-y-label");
            let ror_legend = window.find("chart-legend-ror");
            assert!(ror_legend.visible());
            assert_eq!(window.find("chart-legend-label-ror").value(), Some("RoR"));
            assert!(ror_y_label.visible());
            assert_eq!(ror_y_label.value(), Some("RoR (°C/min)"));
            assert!(
                ror_y_label.bounds().left() > temp_y_label.bounds().right(),
                "expected right Y-axis RoR label ({:?}) to the right of left Y-axis Temperature label ({:?})",
                ror_y_label.bounds(),
                temp_y_label.bounds()
            );
            assert!(
                ror_y_label.bounds().bottom() <= chart_canvas.bounds().top(),
                "expected right Y-axis RoR label ({:?}) above plot canvas ({:?})",
                ror_y_label.bounds(),
                chart_canvas.bounds()
            );

            let right_panel = window.find("roast-right-panel");
            let ror_card = window.find("ror-card");
            let ror_label = window.find("ror-label");
            let ror_sub = window.find("ror-sub");
            let ror_value = window.find("ror-value");
            let phases_panel = window.find("roast-phases-panel");

            assert!(ror_card.visible());
            assert_eq!(ror_label.value(), Some("RoR"));
            assert_eq!(ror_sub.value(), Some("Bean Rate of Rise"));
            assert_eq!(ror_value.value(), Some("--.- °C/min"));
            assert!(
                ror_card.bounds().center().x > win_width * 0.5,
                "expected RoR card on right half, got {:?}",
                ror_card.bounds()
            );
            assert!(
                ror_card.bounds().left() >= right_panel.bounds().left()
                    && ror_card.bounds().right() <= right_panel.bounds().right(),
                "expected RoR card ({:?}) inside right panel ({:?})",
                ror_card.bounds(),
                right_panel.bounds()
            );

            for idx in 1usize..=3 {
                let ch_card = window.find(("channel-card", idx));
                let ch_value = window.find(("channel-value", idx));
                assert!(
                    ror_card.bounds().top() >= ch_card.bounds().bottom(),
                    "expected RoR card ({:?}) below channel card #{idx} ({:?})",
                    ror_card.bounds(),
                    ch_card.bounds()
                );
                assert!(
                    ror_value.bounds().top() >= ch_value.bounds().bottom(),
                    "expected RoR value ({:?}) below channel temperature value #{idx} ({:?})",
                    ror_value.bounds(),
                    ch_value.bounds()
                );
            }

            assert!(
                ror_card.bounds().bottom() <= phases_panel.bounds().top(),
                "expected RoR card ({:?}) above Roasting Phases panel ({:?})",
                ror_card.bounds(),
                phases_panel.bounds()
            );
            for phase in RoastPhase::ALL {
                let phase_card = window.find(phase.card_id());
                assert!(
                    ror_card.bounds().bottom() <= phase_card.bounds().top(),
                    "expected RoR card ({:?}) above {} phase card ({:?})",
                    ror_card.bounds(),
                    phase.label(),
                    phase_card.bounds()
                );
            }
        })
        .unwrap();

        // 2. Click On -> Connected: 1st poll shows "--.- °C/min"; 2nd poll (+3s) computes live BT-only RoR.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("--.- °C/min"));
        })
        .unwrap();

        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // BT rose 180.0 -> 180.6 °C over 3.0s = 12.0 °C/min (ET drop & Inlet error ignored).
            assert_eq!(window.find("ror-value").value(), Some("12.0 °C/min"));
            assert_eq!(window.find("ror-sub").value(), Some("Bean Rate of Rise"));

            // 3. Click Start -> Recording starts fresh with Sample #1 ("--.- °C/min").
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("--.- °C/min"));
        })
        .unwrap();

        // Sample #2 @ 00:03 (BT 190.0 -> 189.1 °C = -18.0 °C/min).
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("-18.0 °C/min"));
        })
        .unwrap();

        // Sample #3 @ 00:06 (BT 190.0 -> 189.1 -> 190.3 °C causally smoothed = -13.3 °C/min; ET timeout ignored).
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("-13.3 °C/min"));
        })
        .unwrap();

        // Sample #4 @ 00:09 (BT -> 191.2 °C causally smoothed = -8.2 °C/min) + hover chart canvas.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("-8.2 °C/min"));
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();

        // Sample #5 @ 00:12 (BT sensor error) -> "--.- °C/min" + error subtitle.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("--.- °C/min"));
            assert_eq!(window.find("ror-sub").value(), Some("No sensor"));
        })
        .unwrap();

        // Sample #6 @ 00:15 (1st sample after BT recovery) -> "--.- °C/min", subtitle restored.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("--.- °C/min"));
            assert_eq!(window.find("ror-sub").value(), Some("Bean Rate of Rise"));
        })
        .unwrap();

        // Sample #7 @ 00:18 (BT 193.0 -> 193.6 °C = +12.0 °C/min) -> resumes second RoR curve segment.
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("12.0 °C/min"));
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();

        view.read_with(cx, |app, _| {
            let segments = bt_ror_segments(&app.samples);
            assert_eq!(segments.len(), 2);
            assert_eq!(segments[0].len(), 3);
            assert!((segments[0][0].0 - 3.0).abs() < 1e-6 && (segments[0][0].1 - -18.0).abs() < 1e-6);
            assert!((segments[0][1].0 - 6.0).abs() < 1e-6 && (segments[0][1].1 - 24.0).abs() < 1e-6);
            assert!((segments[0][2].0 - 9.0).abs() < 1e-6 && (segments[0][2].1 - 18.0).abs() < 1e-6);
            assert_eq!(segments[1].len(), 1);
            assert!((segments[1][0].0 - 18.0).abs() < 1e-6 && (segments[1][0].1 - 12.0).abs() < 1e-6);
        });

        // 4. Stop -> Off returns RoR display to "--.- °C/min" in Idle state.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("off-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ror-value").value(), Some("--.- °C/min"));
            assert_eq!(window.find("ror-sub").value(), Some("Bean Rate of Rise"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn auto_generates_turning_point_after_charge_when_bt_stops_declining_and_starts_rising(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(198.0),
                    bt: Ok(190.0),
                    inlet: Ok(240.0),
                    port_error: None,
                },
                // Pre-charge sample #1 (raw 00:00: BT = 190.0 °C)
                KapokSnapshot {
                    et: Ok(198.0),
                    bt: Ok(190.0),
                    inlet: Ok(240.0),
                    port_error: None,
                },
                // Pre-charge sample #2 (raw 00:03: slight pre-charge dip 188.5 °C -> must NOT trigger TP)
                KapokSnapshot {
                    et: Ok(197.0),
                    bt: Ok(188.5),
                    inlet: Ok(239.0),
                    port_error: None,
                },
                // Pre-charge sample #3 (raw 00:06: rises to 192.0 °C before Charge -> must NOT trigger TP; user clicks Charge!)
                KapokSnapshot {
                    et: Ok(200.0),
                    bt: Ok(192.0),
                    inlet: Ok(244.0),
                    port_error: None,
                },
                // Post-charge sample #4 (rebased 00:03: BT declining to 145.0 °C -> no TP yet)
                KapokSnapshot {
                    et: Ok(176.0),
                    bt: Ok(145.0),
                    inlet: Ok(248.0),
                    port_error: None,
                },
                // Post-charge sample #5 (rebased 00:06: BT declining to 98.4 °C -> minimum trough, no TP yet)
                KapokSnapshot {
                    et: Ok(164.0),
                    bt: Ok(98.4),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Post-charge sample #6 (rebased 00:09: BT flat at 98.4 °C -> stopped declining, NOT rising yet)
                KapokSnapshot {
                    et: Ok(163.0),
                    bt: Ok(98.4),
                    inlet: Ok(252.0),
                    port_error: None,
                },
                // Post-charge sample #7 (rebased 00:12: BT rises to 101.2 °C -> triggers Turning Point @ 00:06, 98.4 °C!)
                KapokSnapshot {
                    et: Ok(166.0),
                    bt: Ok(101.2),
                    inlet: Ok(255.0),
                    port_error: None,
                },
                // Post-charge sample #8 (rebased 00:15: minor dip 100.8 °C)
                KapokSnapshot {
                    et: Ok(167.0),
                    bt: Ok(100.8),
                    inlet: Ok(256.0),
                    port_error: None,
                },
                // Post-charge sample #9 (rebased 00:18: rises to 106.5 °C -> must NOT duplicate or overwrite TP)
                KapokSnapshot {
                    et: Ok(171.0),
                    bt: Ok(106.5),
                    inlet: Ok(258.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));

        // Disable all 3 Phases... checkboxes to verify Turning Point still auto-generates after manual Charge.
        view.update(cx, |app, cx| {
            app.set_poll_interval(THREE_SEC_POLL, cx);
            app.set_phases_config(
                PhasesConfig {
                    auto_charge: false,
                    auto_dry_end: false,
                    dry_end_temp_c: 150.0,
                    auto_drop: false,
                },
                cx,
            );
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 1. Pre-charge dip (190.0 -> 188.5) and rise (188.5 -> 192.0) before Charge must NOT generate Turning Point.
        cx.executor().advance_clock(THREE_SEC_POLL * 2);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert!(app.events.is_empty());
        });

        // 2. Click Charge at raw 00:06 (BT = 192.0 °C -> rebased to 00:00).
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-charge", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 3. Advance through post-charge decline (00:03 -> 145.0 °C, 00:06 -> 98.4 °C) and flat bottom (00:09 -> 98.4 °C):
        //    Turning Point must NOT fire while BT is still declining or flat, and chart draws NO RoR curve yet.
        cx.executor().advance_clock(THREE_SEC_POLL * 3);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert_eq!(app.events, vec![RoastEvent::new("Charge", 0.0, 192.0)]);
            assert!(chart_bt_ror_segments(&app.samples, &app.events).is_empty());
        });

        // 4. Advance 3s -> 00:12 (BT rises from 98.4 °C to 101.2 °C):
        //    Auto-generates 'Turning Point' at the trough (00:06, 98.4 °C) and begins plotting
        //    the smoothed RoR curve strictly after Turning Point (00:09, 00:12)!
        cx.executor().advance_clock(THREE_SEC_POLL);
        cx.run_until_parked();
        let mut snapshot_at_12s = Vec::new();
        let mut expected_ror_at_12s = String::new();
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 192.0),
                    RoastEvent::new("Turning Point", 6.0, 98.4),
                ]
            );
            let plotted = chart_bt_ror_segments(&app.samples, &app.events);
            assert_eq!(plotted.len(), 1);
            assert_eq!(plotted[0].len(), 2);
            // Only timestamps > 6.0s (9.0s and 12.0s) are drawn, causally smoothed from post-TP BT(t).
            assert!((plotted[0][0].0 - 9.0).abs() < 1e-6 && (plotted[0][0].1 - 0.0).abs() < 1e-6);
            assert!((plotted[0][1].0 - 12.0).abs() < 1e-6);
            assert!(plotted[0][1].1 > 5.0 && plotted[0][1].1 < 8.0);
            snapshot_at_12s = plotted[0].clone();
            expected_ror_at_12s = crate::chart::format_ror(Some(plotted[0][1].1));
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-chart-events-summary").value(),
                Some("2 events")
            );
            // ror-card displays the exact smoothed RoR value plotted in the roast chart ("6.3 °C/min").
            assert_eq!(expected_ror_at_12s, "6.3 °C/min");
            assert_eq!(
                window.find("ror-value").value(),
                Some(expected_ror_at_12s.as_str())
            );
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();

        // 5. Subsequent minor dip-and-rise later in the roast does NOT overwrite or duplicate Turning Point,
        //    previously plotted RoR points do NOT jump retroactively as new samples arrive,
        //    and ror-card continues matching the latest smoothed RoR value on the roast chart
        //    (including immediately after clicking Stop).
        cx.executor().advance_clock(THREE_SEC_POLL * 2);
        cx.run_until_parked();
        let mut expected_ror_at_18s = String::new();
        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 192.0),
                    RoastEvent::new("Turning Point", 6.0, 98.4),
                ]
            );
            let plotted = chart_bt_ror_segments(&app.samples, &app.events);
            assert_eq!(plotted.len(), 1);
            assert_eq!(plotted[0].len(), 4);
            assert_eq!(&plotted[0][..2], &snapshot_at_12s[..]);
            expected_ror_at_18s = crate::chart::format_ror(Some(plotted[0][3].1));
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("ror-value").value(),
                Some(expected_ror_at_18s.as_str())
            );
            window.click("stop-button", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("ror-value").value(),
                Some(expected_ror_at_18s.as_str())
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn polling_interval_menu_item_opens_dialog_directly_and_updates_live_polling_from_2s_default(
        cx: &mut TestAppContext,
    ) {
        let reads = Arc::new(AtomicUsize::new(0));
        let scripted = ScriptedSource {
            snapshots: VecDeque::new(),
            reads: Arc::clone(&reads),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));

        // 1. Default polling interval is 2 seconds, and clicking Config -> Polling Interval...
        //    opens the Polling Interval dialog directly (no preset or Custom... submenu items).
        view.read_with(cx, |app, _| {
            assert_eq!(app.poll_interval, Duration::from_secs(2));
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
            assert_eq!(
                window.find("roast-subtitle").value(),
                Some("Click On to connect to COM3 and poll ET, BT, and Inlet every 2 seconds")
            );

            window.within("menu-bar").click("menu", cx);
            let menu_item = window.find_by_label(POLLING_INTERVAL_MENU_ITEM_LABEL);
            assert!(menu_item.visible());
            assert_eq!(menu_item.role(), Some(Role::MenuItem));

            for removed_label in [
                "1 Second",
                "2 Seconds",
                "3 Seconds",
                "5 Seconds",
                "10 Seconds",
                "Custom...",
            ] {
                assert!(window.try_find_by_label(removed_label).is_none());
            }
            assert!(window.try_find("submenu").is_none());

            window.click(3usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        // 2. Dialog pops up directly pre-filled with "2"; set to "1" and Apply.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            let dialog = window.find_by_label(POLLING_INTERVAL_DIALOG_TITLE);
            assert_eq!(dialog.role(), Some(Role::Dialog));
            assert!(window.find("polling-interval-panel").visible());
            assert_eq!(
                window
                    .within("polling-interval-field")
                    .find("input-state")
                    .value(),
                Some("2")
            );

            replace_field_text(window, "polling-interval-field", "1", cx);
            window.click("polling-interval-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(app.poll_interval, Duration::from_secs(1));
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-subtitle").value(),
                Some("Click On to connect to COM3 and poll ET, BT, and Inlet every 1 second")
            );

            // 3. Connect and start recording at 1s cadence.
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 2); // 1 Connected + 1 Recording @ 0.0s

        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 3); // Sample #2 @ 1.0s

        // 4. While actively recording at t = 1.0s, click Config -> Polling Interval... to open dialog directly.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            window.click(3usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            assert_eq!(
                window
                    .within("polling-interval-field")
                    .find("input-state")
                    .value(),
                Some("1")
            );

            // Out-of-range interval (< 0.5s) reports validation error and keeps dialog open.
            replace_field_text(window, "polling-interval-field", "0.2", cx);
            window.click("polling-interval-apply", cx);
            assert!(window.has_active_dialog(cx));
            assert_eq!(
                window.find("polling-interval-error").value(),
                Some("Polling interval must be between 0.5 and 60 seconds.")
            );

            // Apply 1.5s interval while recording.
            replace_field_text(window, "polling-interval-field", "1.5", cx);
            assert!(window.try_find("polling-interval-error").is_none());
            window.click("polling-interval-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(app.poll_interval, Duration::from_millis(1500));
            assert_eq!(app.samples.len(), 2);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-subtitle").value(),
                Some("Polling COM3 every 1.5s · 2 samples saved and plotted")
            );
        })
        .unwrap();

        // Next poll is rescheduled to 1.0s + 1.5s = 2.5s (no poll at 2.4s, polls at 2.5s and 4.0s).
        cx.executor().advance_clock(Duration::from_millis(1400));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 3);

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 4);

        cx.executor().advance_clock(Duration::from_millis(1500));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 5);

        view.read_with(cx, |app, _| {
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![0.0, 1.0, 2.5, 4.0]);
        });

        // 5. Re-open Config -> Polling Interval..., Reset Defaults -> Apply restores 2s.
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("menu-bar").click("menu", cx);
            window.click(3usize, cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within("polling-interval-field")
                    .find("input-state")
                    .value(),
                Some("1.5")
            );
            window.click("polling-interval-reset", cx);
            assert_eq!(
                window
                    .within("polling-interval-field")
                    .find("input-state")
                    .value(),
                Some("2")
            );
            window.click("polling-interval-apply", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(app.poll_interval, Duration::from_secs(2));
        });

        // Rescheduled to 4.0s + 2.0s = 6.0s.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 6);
        view.read_with(cx, |app, _| {
            let times: Vec<f64> = app.samples.iter().map(|s| s.elapsed_secs).collect();
            assert_eq!(times, vec![0.0, 1.0, 2.5, 4.0, 6.0]);
        });
    }

    #[gpui_kit::test]
    fn auto_drop_detects_gradual_post_first_crack_bt_decline_at_default_2s_polling_interval(
        cx: &mut TestAppContext,
    ) {
        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                // Connected poll (On)
                KapokSnapshot {
                    et: Ok(195.0),
                    bt: Ok(188.0),
                    inlet: Ok(240.0),
                    port_error: None,
                },
                // Sample #1 (raw 00:00 -> Charge peak 195.0 °C)
                KapokSnapshot {
                    et: Ok(202.0),
                    bt: Ok(195.0),
                    inlet: Ok(245.0),
                    port_error: None,
                },
                // Sample #2 (00:02 -> Charge plunge 172.0 °C -> auto-Charge @ 00:00, 195.0 °C)
                KapokSnapshot {
                    et: Ok(182.0),
                    bt: Ok(172.0),
                    inlet: Ok(246.0),
                    port_error: None,
                },
                // Sample #3 (00:04 -> Turning Point trough 104.0 °C)
                KapokSnapshot {
                    et: Ok(164.0),
                    bt: Ok(104.0),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Sample #4 (00:06 -> rises to 152.0 °C -> auto-Turning Point @ 00:04 & auto-Dry End @ 00:06)
                KapokSnapshot {
                    et: Ok(184.0),
                    bt: Ok(152.0),
                    inlet: Ok(258.0),
                    port_error: None,
                },
                // Sample #5 (00:08 -> BT = 196.0 °C -> user clicks 1st Crack)
                KapokSnapshot {
                    et: Ok(214.0),
                    bt: Ok(196.0),
                    inlet: Ok(268.0),
                    port_error: None,
                },
                // Sample #6 (00:10 -> Develop rises to 204.5 °C)
                KapokSnapshot {
                    et: Ok(222.0),
                    bt: Ok(204.5),
                    inlet: Ok(272.0),
                    port_error: None,
                },
                // Sample #7 (00:12 -> Drop peak 208.0 °C right as discharge door opens)
                KapokSnapshot {
                    et: Ok(225.0),
                    bt: Ok(208.0),
                    inlet: Ok(274.0),
                    port_error: None,
                },
                // Sample #8 (00:14 -> BT rolls over by -0.6 °C to 207.4 °C; < 3.0 °C per 2s step)
                KapokSnapshot {
                    et: Ok(221.0),
                    bt: Ok(207.4),
                    inlet: Ok(265.0),
                    port_error: None,
                },
                // Sample #9 (00:16 -> BT cools by -1.1 °C to 206.3 °C; cumulative -1.7 °C)
                KapokSnapshot {
                    et: Ok(215.0),
                    bt: Ok(206.3),
                    inlet: Ok(250.0),
                    port_error: None,
                },
                // Sample #10 (00:18 -> BT cools by -1.3 °C to 205.0 °C; cumulative -3.0 °C >= 2.5 °C -> auto-Drop @ 00:12, 208.0 °C!)
                KapokSnapshot {
                    et: Ok(208.0),
                    bt: Ok(205.0),
                    inlet: Ok(236.0),
                    port_error: None,
                },
                // Sample #11 (00:20 -> cooldown continues 203.4 °C -> Drop must not duplicate)
                KapokSnapshot {
                    et: Ok(201.0),
                    bt: Ok(203.4),
                    inlet: Ok(224.0),
                    port_error: None,
                },
                // Second run (mid-roast start without Charge):
                // Sample #1 (00:00 -> 197.0 °C -> user clicks 1st Crack)
                KapokSnapshot {
                    et: Ok(214.0),
                    bt: Ok(197.0),
                    inlet: Ok(268.0),
                    port_error: None,
                },
                // Sample #2 (00:02 -> peak 206.0 °C)
                KapokSnapshot {
                    et: Ok(223.0),
                    bt: Ok(206.0),
                    inlet: Ok(272.0),
                    port_error: None,
                },
                // Sample #3 (00:04 -> cools -1.6 °C to 204.4 °C)
                KapokSnapshot {
                    et: Ok(218.0),
                    bt: Ok(204.4),
                    inlet: Ok(258.0),
                    port_error: None,
                },
                // Sample #4 (00:06 -> cools -1.7 °C to 202.7 °C; cum -3.3 °C -> auto-Drop @ 00:02, NOT Charge!)
                KapokSnapshot {
                    et: Ok(210.0),
                    bt: Ok(202.7),
                    inlet: Ok(240.0),
                    port_error: None,
                },
            ]),
            reads: Arc::new(AtomicUsize::new(0)),
            closes: Arc::new(AtomicUsize::new(0)),
        };

        let (handle, view) = mount_test_window(cx, size(px(1080.), px(720.)), Box::new(scripted));

        // Confirm default 2-second polling interval is active with NO override.
        view.read_with(cx, |app, _| {
            assert_eq!(app.poll_interval, Duration::from_secs(2));
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("on-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Advance 8s (4 × 2s polls -> 00:08, BT = 196.0 °C) and click 1st Crack.
        cx.executor().advance_clock(POLL_INTERVAL * 4);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-1st-crack", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Advance through 00:10 (204.5), 00:12 (208.0 peak), 00:14 (207.4), 00:16 (206.3):
        // Drop has not fired yet at -1.7 °C cumulative drop.
        cx.executor().advance_clock(POLL_INTERVAL * 4);
        cx.run_until_parked();
        view.read_with(cx, |app, _| {
            assert!(!app.has_event_named("Drop"));
        });

        // Advance 2s -> 00:18 (BT = 205.0 °C, cumulative -3.0 °C from 208.0 °C peak although every
        // single 2s step was <= 1.3 °C): auto-generates Drop at the true peak (00:12, 208.0 °C)!
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("Charge", 0.0, 195.0),
                    RoastEvent::new("Turning Point", 4.0, 104.0),
                    RoastEvent::new("Dry End", 6.0, 152.0),
                    RoastEvent::new("1st Crack", 8.0, 196.0),
                    RoastEvent::new("Drop", 12.0, 208.0),
                ]
            );
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Develop locked at [00:08 .. 00:12] = 00:04, +12.0 °C (208.0 - 196.0).
            assert_eq!(window.find("phase-time-develop").value(), Some("00:04"));
            assert_eq!(window.find("phase-temp-develop").value(), Some("+12.0 °C"));

            // Verify mid-roast recording (without Charge): auto_drop fires cleanly at 2s polling
            // without auto_charge hijacking the post-1st-Crack drop.
            window.click("stop-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("start-button", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("event-btn-1st-crack", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.executor().advance_clock(POLL_INTERVAL * 3);
        cx.run_until_parked();

        view.read_with(cx, |app, _| {
            assert_eq!(
                app.events,
                vec![
                    RoastEvent::new("1st Crack", 0.0, 197.0),
                    RoastEvent::new("Drop", 2.0, 206.0),
                ]
            );
        });
    }
}
