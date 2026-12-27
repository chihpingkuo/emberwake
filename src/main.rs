use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    label::Label,
};
use gpui_kit::*;

struct Emberwake {
    recording: bool,
}

impl Emberwake {
    fn new() -> Self {
        Self { recording: false }
    }
}

impl Render for Emberwake {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = if self.recording {
            "Recording roast profile..."
        } else {
            "Emberwake — Ready to roast"
        };
        let action = if self.recording {
            "Stop Roast"
        } else {
            "Start Roast"
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(Label::new(status))
            .child(
                Button::new("toggle-roast")
                    .primary()
                    .label(action)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.recording = !this.recording;
                        println!(
                            "Roast recording: {}",
                            if this.recording { "started" } else { "stopped" }
                        );
                        cx.notify();
                    })),
            )
    }
}

fn main() {
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);

        open_window(WindowOptions::default(), cx, |_, cx| {
            cx.new(|_| Emberwake::new())
        })
        .detach_and_log_err(cx);
    });
}
