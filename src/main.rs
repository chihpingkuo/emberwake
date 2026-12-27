mod chart;
mod kapok;

use std::sync::{Arc, Mutex};

use gpui_kit::component::{
    ActiveTheme, Sizable, Size, StyledExt,
    button::{Button, ButtonVariant, ButtonVariants},
    h_flex,
    label::Label,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::chart::{RoastProfilePlot, RoastSample, format_roast_time};
use crate::kapok::{
    BAUD_RATE, DEFAULT_PORT_NAME, KapokChannel, KapokSerialReader, KapokSnapshot, POLL_INTERVAL,
    TemperatureSource,
};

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

struct Emberwake {
    recording: bool,
    session_id: u64,
    sample_count: u64,
    latest: Option<KapokSnapshot>,
    samples: Vec<RoastSample>,
    source: Arc<Mutex<Box<dyn TemperatureSource>>>,
    poll_task: Option<Task<()>>,
}

impl Emberwake {
    fn new() -> Self {
        Self::with_source(Box::new(KapokSerialReader::com3()))
    }

    fn with_source(source: Box<dyn TemperatureSource>) -> Self {
        Self {
            recording: false,
            session_id: 0,
            sample_count: 0,
            latest: None,
            samples: Vec::new(),
            source: Arc::new(Mutex::new(source)),
            poll_task: None,
        }
    }

    fn toggle_roast(&mut self, cx: &mut Context<Self>) {
        if self.recording {
            self.stop_roast(cx);
        } else {
            self.start_roast(cx);
        }
    }

    fn start_roast(&mut self, cx: &mut Context<Self>) {
        self.recording = true;
        self.session_id = self.session_id.wrapping_add(1);
        self.sample_count = 0;
        self.samples.clear();

        let session = self.session_id;
        let source = Arc::clone(&self.source);

        println!(
            "Roast recording: started (polling {} @ {} 8N1 every {}s)",
            DEFAULT_PORT_NAME,
            BAUD_RATE,
            POLL_INTERVAL.as_secs()
        );

        self.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let reader = Arc::clone(&source);
                let snapshot = cx
                    .background_executor()
                    .spawn(async move {
                        match reader.lock() {
                            Ok(mut guard) => guard.read_temperatures(),
                            Err(_) => KapokSnapshot::port_failure(
                                DEFAULT_PORT_NAME,
                                "Reader lock poisoned",
                            ),
                        }
                    })
                    .await;

                let should_continue = this
                    .update(cx, |view, cx| {
                        if !view.recording || view.session_id != session {
                            return false;
                        }
                        view.apply_snapshot(snapshot);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);

                if !should_continue {
                    break;
                }

                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }));

        cx.notify();
    }

    fn stop_roast(&mut self, cx: &mut Context<Self>) {
        self.recording = false;
        self.session_id = self.session_id.wrapping_add(1);
        self.poll_task = None;

        let source = Arc::clone(&self.source);
        cx.background_executor()
            .spawn(async move {
                if let Ok(mut guard) = source.lock() {
                    guard.close();
                }
            })
            .detach();

        println!("Roast recording: stopped");
        cx.notify();
    }

    fn apply_snapshot(&mut self, snapshot: KapokSnapshot) {
        let elapsed_secs = self.sample_count as f64 * POLL_INTERVAL.as_secs_f64();
        self.sample_count = self.sample_count.saturating_add(1);
        println!(
            "Sample #{} ({}): ET={}, BT={}, Inlet={}",
            self.sample_count,
            format_roast_time(elapsed_secs),
            format_temperature(Some(&snapshot.et)),
            format_temperature(Some(&snapshot.bt)),
            format_temperature(Some(&snapshot.inlet)),
        );
        self.samples
            .push(RoastSample::from_snapshot(elapsed_secs, &snapshot));
        self.latest = Some(snapshot);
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

    fn render_top_right_temperatures(&self, cx: &App) -> impl IntoElement {
        let has_port_error = self
            .latest
            .as_ref()
            .is_some_and(|snap| snap.port_error.is_some());

        let status_tag = if !self.recording {
            Tag::secondary().with_size(Size::Small).child("Idle")
        } else if has_port_error {
            Tag::danger().with_size(Size::Small).child("COM3 Error")
        } else if self.sample_count > 0 {
            Tag::success().with_size(Size::Small).child("Live · 3s")
        } else {
            Tag::info().with_size(Size::Small).child("Connecting...")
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
                    .child(status_tag),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2p5()
                    .children(KapokChannel::ALL.map(|ch| self.render_channel_card(ch, cx))),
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
        let empty_hint = if self.samples.is_empty() {
            Some("No roast data yet — click Start Roast to plot temperatures")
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
            // Top chart header: chart label on top + channel legend
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new("Roast Profile")
                            .id("roast-chart-label")
                            .text_base()
                            .font_semibold(),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .children(
                                KapokChannel::ALL
                                    .map(|ch| self.render_chart_legend_item(ch, cx)),
                            ),
                    ),
            )
            // Inner plot frame with Y-axis title, interactive plot canvas, and X-axis title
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
                            .child(RoastProfilePlot::new(self.samples.clone()))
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
        let status = if self.recording {
            "Recording roast profile..."
        } else {
            "Emberwake — Ready to roast"
        };
        let subtitle = if self.recording {
            if self.sample_count > 0 {
                format!(
                    "Polling {DEFAULT_PORT_NAME} every {}s · {} samples read",
                    POLL_INTERVAL.as_secs(),
                    self.sample_count
                )
            } else {
                format!(
                    "Reading ET, BT, and Inlet from {DEFAULT_PORT_NAME} every {}s...",
                    POLL_INTERVAL.as_secs()
                )
            }
        } else {
            format!(
                "Click Start Roast to read ET, BT, and Inlet from {DEFAULT_PORT_NAME} every {} seconds",
                POLL_INTERVAL.as_secs()
            )
        };

        let (action, variant) = if self.recording {
            ("Stop Roast", ButtonVariant::Danger)
        } else {
            ("Start Roast", ButtonVariant::Primary)
        };

        let port_error = self
            .latest
            .as_ref()
            .and_then(|snap| snap.port_error.clone());

        v_flex()
            .id("roast-controls")
            .test_support()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px_4()
            .pb_8()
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
            .child(
                Button::new("toggle-roast")
                    .with_variant(variant)
                    .label(action)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_roast(cx);
                    })),
            )
    }
}

impl Render for Emberwake {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .p_4()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // Left panel: Roast Profile Chart (label on top, X = Roast Time, Y = Temperature)
            .child(self.render_roast_profile_chart(cx))
            // Right column: Top-right live readings + right-side roast status text and button
            .child(
                v_flex()
                    .id("roast-right-panel")
                    .test_support()
                    .w(px(424.))
                    .flex_shrink_0()
                    .h_full()
                    .gap_4()
                    .child(self.render_top_right_temperatures(cx))
                    .child(self.render_right_controls(cx)),
            )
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

        open_window(options, cx, |_, cx| cx.new(|_| Emberwake::new())).detach_and_log_err(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{Emberwake, format_channel_subtitle, format_temperature};
    use crate::chart::RoastSample;
    use crate::kapok::{KapokChannel, KapokSnapshot, POLL_INTERVAL, TemperatureSource};
    use gpui_kit::base::Root;
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{AppContext as _, Entity, Size, TestAppContext, WindowHandle, px, size};
    use std::collections::VecDeque;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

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
            let view = cx.new(|_| Emberwake::with_source(source));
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

    #[gpui_kit::test]
    fn clicking_start_roast_polls_three_readings_every_three_seconds_in_top_right(
        cx: &mut TestAppContext,
    ) {
        let reads = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));

        let scripted = ScriptedSource {
            snapshots: VecDeque::from([
                KapokSnapshot {
                    et: Ok(28.5),
                    bt: Ok(27.2),
                    inlet: Ok(31.0),
                    port_error: None,
                },
                KapokSnapshot {
                    et: Ok(165.4),
                    bt: Ok(142.8),
                    inlet: Ok(230.1),
                    port_error: None,
                },
                KapokSnapshot {
                    et: Ok(205.0),
                    bt: Ok(193.6),
                    inlet: Err("No sensor".to_string()),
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

        // 1. Verify initial idle state and top-right geometric placement of the 3 readings.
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

            // All 3 channel cards start at "--.- °C" and no serial poll has run yet.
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
            assert_eq!(
                window.find("roast-status").value(),
                Some("Emberwake — Ready to roast")
            );
        })
        .unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        // 2. Click "Start Roast" -> immediately performs initial 3-channel read.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("toggle-roast", cx);
        })
        .unwrap();
        cx.run_until_parked();

        assert_eq!(reads.load(Ordering::SeqCst), 1);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("roast-status").value(),
                Some("Recording roast profile...")
            );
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

        // 3. Before 3 seconds elapse (2.9s), no second read occurs.
        cx.executor().advance_clock(Duration::from_millis(2900));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        // Completing the 3-second interval triggers poll #2 and updates top-right readings + chart.
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 2);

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
                Some("00:03 · 2 samples")
            );
        })
        .unwrap();

        // 4. Another 3 seconds triggers poll #3 (including per-channel error isolation).
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 3);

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
                Some("00:06 · 3 samples")
            );
        })
        .unwrap();

        // Verify recorded samples match elapsed roast times (0s, 3s, 6s) and temperatures.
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
                        elapsed_secs: 3.0,
                        et: Some(165.4),
                        bt: Some(142.8),
                        inlet: Some(230.1),
                    },
                    RoastSample {
                        elapsed_secs: 6.0,
                        et: Some(205.0),
                        bt: Some(193.6),
                        inlet: None,
                    },
                ]
            );
        });

        // 5. Clicking "Stop Roast" stops the 3-second polling loop, closes COM3,
        //    and preserves the recorded roast profile on the chart.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("toggle-roast", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(closes.load(Ordering::SeqCst), 1);

        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        view.read_with(cx, |app, _| {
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
            let button = window.find("toggle-roast");

            assert!(chart_panel.visible());
            assert!(chart_canvas.visible());
            assert!(controls.visible());
            assert!(button.visible());

            // 1. Chart sits on the left; status text and Start/Stop button sit on the right.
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
                "expected Start/Stop button on the right half, got {:?}",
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

        // Start recording, hover the live chart after 2 samples, and verify updated plot state.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("toggle-roast", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let a11y_plot = window.find_by_label(
                "Roast profile chart: Roast Time on x-axis, Temperature in °C on y-axis (2 samples)",
            );
            assert!(a11y_plot.visible());
            window.hover("roast-chart-canvas", cx);
        })
        .unwrap();
    }
}
