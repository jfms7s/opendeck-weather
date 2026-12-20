//! Drawing a `Card` on whichever surface an instance lives on: a key or a dial.

use crate::card::{self, Card, Layout};
use async_trait::async_trait;
use openaction::{Instance, OpenActionResult};
use serde_json::Value;

/// The wire value OpenDeck sends as `Instance::controller` for a key (vs.
/// `"Encoder"` for a dial).
const KEYPAD_CONTROLLER: &str = "Keypad";

/// Where a card is drawn: a key or a dial. `Instance` in production; a
/// recording fake in tests.
#[async_trait]
pub trait Surface: Send + Sync {
    fn controller(&self) -> &str;
    async fn set_title(&self, title: String) -> OpenActionResult<()>;
    async fn set_image(&self, image: String) -> OpenActionResult<()>;
    async fn set_feedback(&self, feedback: Value) -> OpenActionResult<()>;
    /// Switches a dial's touch strip to another layout (`setFeedbackLayout`).
    async fn set_layout(&self, layout: Layout) -> OpenActionResult<()>;
}

#[async_trait]
impl Surface for Instance {
    fn controller(&self) -> &str {
        &self.controller
    }

    async fn set_title(&self, title: String) -> OpenActionResult<()> {
        Instance::set_title(self, Some(title), None).await
    }

    async fn set_image(&self, image: String) -> OpenActionResult<()> {
        Instance::set_image(self, Some(image), None).await
    }

    async fn set_feedback(&self, feedback: Value) -> OpenActionResult<()> {
        Instance::set_feedback(self, &feedback).await
    }

    async fn set_layout(&self, layout: Layout) -> OpenActionResult<()> {
        Instance::set_feedback_layout(self, layout.path().to_string()).await
    }
}

/// Draws `card`. `first`: the first frame since the instance appeared.
/// `layout`: a dial must switch to it before the feedback (keys have none).
pub(super) async fn show(
    surface: &impl Surface,
    card: &Card,
    first: bool,
    layout: Option<Layout>,
) -> OpenActionResult<()> {
    if surface.controller() == KEYPAD_CONTROLLER {
        if first {
            // The text is drawn inside the image; clear the native title
            // (once per appearance) so OpenDeck doesn't paint a second copy.
            surface.set_title(String::new()).await?;
        }
        surface.set_image(card::key_image(card)).await
    } else {
        if let Some(layout) = layout {
            surface.set_layout(layout).await?;
        }
        surface.set_feedback(card::feedback(card)).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::Behavior;
    use super::super::test_support::*;
    use super::*;
    use std::sync::atomic::Ordering;

    /// What a key gets the first time a card is drawn on it: the title cleared, then the image.
    fn first_key_frame() -> [(&'static str, String); 2] {
        [
            ("title", String::new()),
            ("image", card::key_image(&echo_card(0))),
        ]
    }

    #[tokio::test]
    async fn a_key_gets_its_title_cleared_once_then_only_changed_images() {
        let action = echo();
        let key = FakeSurface::new("Keypad");
        action.tracker.track("k", located());

        action.render_on("k", &key).await;
        assert_eq!(key.take(), first_key_frame());

        action.render_on("k", &key).await;
        assert!(key.take().is_empty(), "an unchanged card is not re-sent");

        action.tracker.interact("k", Echo::key_press);
        action.render_on("k", &key).await;
        assert_eq!(key.take(), [("image", card::key_image(&echo_card(1)))]);
    }

    #[tokio::test]
    async fn a_dial_gets_feedback_and_never_an_image_or_title() {
        let action = echo();
        let dial = FakeSurface::new("Encoder");
        action.tracker.track("d", located());
        action.render_on("d", &dial).await;
        assert_eq!(
            dial.take(),
            [("feedback", card::feedback(&echo_card(0)).to_string())]
        );
    }

    #[tokio::test]
    async fn a_dial_switches_layout_once_on_each_change_and_a_key_never() {
        let action = echo();
        let dial = FakeSurface::new("Encoder");
        action.tracker.track("d", located());
        let to = |view: i32| {
            action.tracker.interact("d", |_| view);
        };
        action.render_on("d", &dial).await;
        to(50);
        action.render_on("d", &dial).await;
        to(51);
        action.render_on("d", &dial).await;
        action.render_on("d", &dial).await;
        to(1);
        action.render_on("d", &dial).await;
        let feedback = |v| ("feedback", card::feedback(&echo_card(v)).to_string());
        let timeline = ("layout", Layout::Timeline.path().to_string());
        let plain = ("layout", Layout::Card.path().to_string());
        assert_eq!(
            dial.take(),
            [
                feedback(0),
                timeline,
                feedback(50),
                feedback(51),
                plain,
                feedback(1)
            ]
        );

        let key = FakeSurface::new("Keypad");
        action.tracker.track("k", located());
        action.tracker.interact("k", |_| 50);
        action.render_on("k", &key).await;
        assert!(key.take().iter().all(|(kind, _)| *kind != "layout"));
    }

    #[tokio::test]
    async fn a_frame_that_failed_to_send_is_sent_again() {
        let action = echo();
        let key = FakeSurface::new("Keypad");
        action.tracker.track("k", located());
        key.fail_next_image.store(true, Ordering::SeqCst);
        action.render_on("k", &key).await;
        assert_eq!(key.take(), [("title", String::new())], "the image failed");

        action.render_on("k", &key).await;
        assert_eq!(
            key.take(),
            first_key_frame(),
            "the same card again, in full"
        );
    }
}
