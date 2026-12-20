//! The OpenDeck side of every action, written once: `CardAction<B>` is the
//! `openaction::Action` for any `Behavior` - the per-action part, which is
//! just a UUID, a view type, how input changes the view, and how to build
//! the card. The action types are listed once, in `actions!`. Drawing a
//! `Card` on whichever surface an instance lives on is in `surface`; the
//! property inspector's requests and the global settings are in `inspector`.
//!
//! openaction runs event handlers one at a time on its websocket loop, so
//! no handler here awaits the network: renders and searches are spawned,
//! and a handler only updates in-memory state.

pub mod air_quality;
pub mod forecast;
mod inspector;
mod surface;
pub mod weather;

pub use inspector::GlobalSettingsHandler;
pub use surface::Surface;

use crate::card::Card;
use crate::ipma;
use crate::model::{Location, Settings};
use crate::open_meteo::FetchError;
use crate::scheduler::{Scheduled, VIEW_TIMEOUT};
use crate::services::Services;
use crate::tracker::{Frame, Tracker};
use crate::views;
use crate::wake::Wake;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use inspector::{InspectorMessage, answer};
use openaction::{Action, Instance, OpenActionResult};
use serde_json::Value;
use std::marker::PhantomData;
use std::sync::Arc;
use surface::show;
use tokio::time::Instant;

/// What makes one action different from another.
#[async_trait]
pub trait Behavior: Send + Sync + 'static {
    /// Action UUID, as in `assets/manifest.json`.
    const UUID: &'static str;
    /// Its icon: the file stem in `assets/icons/` and the glyph it is drawn
    /// from (`glyphs::icon_sources`).
    #[cfg_attr(not(test), allow(dead_code))] // read by the icon tests only
    const ICON: (&'static str, crate::glyphs::Glyph);
    /// Its scrolled/toggled UI state (see `view_state`).
    type View: Copy + Default + PartialEq + Send + Sync + 'static;

    fn key_press(view: Self::View) -> Self::View;
    fn dial_rotate(view: Self::View, ticks: i16) -> Self::View;
    /// A turn while the dial is held down; the release that ends it is not
    /// a press. By default the same as a plain turn.
    fn dial_rotate_pressed(view: Self::View, ticks: i16) -> Self::View {
        Self::dial_rotate(view, ticks)
    }
    /// A dial press or a tap on its touch strip.
    fn dial_press(view: Self::View) -> Self::View;

    /// Fetches this action's data again now, past the cache's TTL but not
    /// its backoff after a failure (a held tap on the strip). By default
    /// the forecast, which most actions show.
    async fn refresh(
        services: &Services,
        location: &Location,
        settings: &Settings,
    ) -> Result<(), FetchError> {
        services
            .refresh_forecast(location, settings.units)
            .await
            .map(drop)
    }

    /// Fetches (through the shared cache) and builds the card for one
    /// instance. `utc_now` is the only clock read. `warning` is the IPMA
    /// warning at the location, for an action that names it (the host
    /// badges every card itself).
    async fn card(
        services: &Services,
        location: &Location,
        settings: &Settings,
        view: Self::View,
        utc_now: DateTime<Utc>,
        warning: Option<ipma::Active>,
    ) -> Result<Card, FetchError>;
}

/// The one list of actions. Expands to `register_all`, which constructs and
/// registers each with openaction (the scheduler gets the same list back),
/// and, for the tests, to every action's UUID and icon.
macro_rules! actions {
    ($($t:ty),+ $(,)?) => {
        pub async fn register_all(
            services: &Arc<Services>,
            wake: &Arc<Wake>,
        ) -> Vec<Arc<dyn Scheduled>> {
            vec![$(register::<$t>(services, wake).await),+]
        }

        #[cfg(test)]
        pub(crate) const ALL_UUIDS: &[&str] = &[$(<$t as Behavior>::UUID),+];

        #[cfg(test)]
        pub(crate) const ACTION_ICONS: &[(&str, crate::glyphs::Glyph)] = &[$(<$t as Behavior>::ICON),+];
    };
}

actions!(
    weather::Weather,
    forecast::Forecast,
    air_quality::AirQuality
);

async fn register<B: Behavior>(services: &Arc<Services>, wake: &Arc<Wake>) -> Arc<dyn Scheduled> {
    let action = CardAction::<B>::new(services.clone(), wake.clone());
    openaction::register_action(action.clone()).await;
    Arc::new(action)
}

pub struct CardAction<B: Behavior> {
    services: Arc<Services>,
    tracker: Arc<Tracker<B::View>>,
    wake: Arc<Wake>,
    behavior: PhantomData<fn() -> B>,
}

impl<B: Behavior> Clone for CardAction<B> {
    fn clone(&self) -> Self {
        CardAction {
            services: self.services.clone(),
            tracker: self.tracker.clone(),
            wake: self.wake.clone(),
            behavior: PhantomData,
        }
    }
}

impl<B: Behavior> CardAction<B> {
    pub fn new(services: Arc<Services>, wake: Arc<Wake>) -> Self {
        CardAction {
            services,
            tracker: Arc::new(Tracker::new(wake.clone())),
            wake,
            behavior: PhantomData,
        }
    }

    async fn build_card(&self, settings: &Settings, view: B::View) -> Card {
        let Some(location) = self.services.location_for(settings) else {
            return views::no_location();
        };
        let utc_now = Utc::now();
        // Every card for a place in Portugal carries IPMA's warning badge.
        let warning = self.services.warning(&location, utc_now);
        let card = match B::card(&self.services, &location, settings, view, utc_now, warning).await
        {
            Ok(card) => card,
            Err(e) => {
                // The cache logged the failed attempt once; a render that
                // reuses its error says so only at debug, without the place.
                log::debug!("{} has no data: {e}", B::UUID);
                views::no_data(&location.name)
            }
        };
        card.with_warning(warning.map(|w| w.level))
    }

    /// Builds the card for `id`'s current state and sends it, unless the
    /// state changed meanwhile (a newer render follows) or it's unchanged.
    async fn render_on(&self, id: &str, surface: &impl Surface) {
        let Some(snapshot) = self.tracker.snapshot(id) else {
            return; // disappeared meanwhile
        };
        let card = self.build_card(&snapshot.settings, snapshot.view).await;
        let _sending = self.tracker.sending().await;
        if let Frame::Send { first, layout } =
            self.tracker.claim_frame(id, snapshot.revision, &card)
            && let Err(e) = show(surface, &card, first, layout).await
        {
            log::warn!("render failed: {e}");
            self.tracker.forget_frame(id);
        }
    }

    /// Renders in the background: building a card can wait on the network,
    /// and that mustn't hold up OpenDeck's event stream.
    fn spawn_render(&self, id: String) {
        let action = self.clone();
        tokio::spawn(async move {
            if let Some(instance) = openaction::get_instance(id.clone()).await {
                action.render_on(&id, &*instance).await;
            }
        });
    }

    // The event handlers' bodies. Plain `fn`s on plain data, not `async`:
    // awaiting the network in one is a compile error (CLAUDE.md "Handlers
    // never await the network"), and tests can call them without an
    // `openaction::Instance`, which only openaction can build.

    /// The instance appeared, or its settings changed: track the new
    /// settings and redraw it.
    fn on_settings(&self, id: &str, settings: &Settings) {
        self.tracker.track(id, settings.clone());
        self.spawn_render(id.to_string());
    }

    fn on_disappear(&self, id: &str) {
        self.tracker.untrack(id);
    }

    /// Applies an interaction to one instance's view, then re-renders it.
    fn on_interaction(&self, id: &str, f: impl FnOnce(B::View) -> B::View) {
        if self.tracker.interact(id, f) {
            self.spawn_render(id.to_string());
        }
    }

    fn on_rotate(&self, id: &str, ticks: i16, pressed: bool) {
        if pressed {
            self.tracker.mark_pressed_turn(id);
            self.on_interaction(id, |v| B::dial_rotate_pressed(v, ticks));
        } else {
            self.on_interaction(id, |v| B::dial_rotate(v, ticks));
        }
    }

    /// A new press starts clean, even if an earlier release went missing.
    fn on_dial_down(&self, id: &str) {
        self.tracker.take_pressed_turn(id);
    }

    /// The release ends a press, unless the dial turned while held.
    fn on_dial_up(&self, id: &str) {
        if !self.tracker.take_pressed_turn(id) {
            self.on_interaction(id, B::dial_press);
        }
    }

    /// A tap is a press; a held tap refreshes the data now, then redraws.
    fn on_touch(&self, id: &str, hold: bool) {
        if !hold {
            self.on_interaction(id, B::dial_press);
            return;
        }
        let (action, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            action.refresh(&id).await;
            if let Some(instance) = openaction::get_instance(id.clone()).await {
                action.render_on(&id, &*instance).await;
            }
        });
    }

    async fn refresh(&self, id: &str) {
        let Some(snapshot) = self.tracker.snapshot(id) else {
            return;
        };
        let Some(location) = self.services.location_for(&snapshot.settings) else {
            return;
        };
        if let Err(e) = B::refresh(&self.services, &location, &snapshot.settings).await {
            // Already logged by the cache when the attempt ran.
            log::debug!("{} refresh has no data: {e}", B::UUID);
        }
    }

    /// Answers the property inspector in the background: a search waits on
    /// the network.
    fn on_inspector_message(&self, id: String, payload: &Value) {
        let Ok(message) = serde_json::from_value::<InspectorMessage>(payload.clone()) else {
            // The event name only: the payload could be anything, any size.
            let event: String = (payload.get("event").and_then(Value::as_str))
                .unwrap_or("?")
                .chars()
                .take(40)
                .collect();
            log::warn!("ignoring unknown property inspector message {event:?}");
            return;
        };
        let (services, wake) = (self.services.clone(), self.wake.clone());
        tokio::spawn(async move {
            let reply = answer(&services, &wake, message).await;
            if let Some(instance) = openaction::get_instance(id).await
                && let Err(e) = instance.send_to_property_inspector(reply).await
            {
                log::warn!("reply to property inspector failed: {e}");
            }
        });
    }
}

impl<B: Behavior> Scheduled for CardAction<B> {
    fn has_instances(&self) -> bool {
        !self.tracker.is_empty()
    }

    fn next_expiry(&self) -> Option<Instant> {
        self.tracker.next_expiry(VIEW_TIMEOUT)
    }

    fn expire(&self) -> Vec<String> {
        self.tracker.expire(VIEW_TIMEOUT)
    }

    fn ids(&self) -> Vec<String> {
        self.tracker.ids()
    }

    fn render_soon(&self, id: String) {
        self.spawn_render(id);
    }
}

/// Each handler is one call into the plain-`fn` bodies above.
#[async_trait]
impl<B: Behavior> Action for CardAction<B> {
    const UUID: &'static str = B::UUID;
    type Settings = Settings;

    async fn will_appear(&self, instance: &Instance, settings: &Settings) -> OpenActionResult<()> {
        self.on_settings(&instance.instance_id, settings);
        Ok(())
    }

    async fn did_receive_settings(
        &self,
        instance: &Instance,
        settings: &Settings,
    ) -> OpenActionResult<()> {
        self.on_settings(&instance.instance_id, settings);
        Ok(())
    }

    async fn will_disappear(&self, instance: &Instance, _: &Settings) -> OpenActionResult<()> {
        self.on_disappear(&instance.instance_id);
        Ok(())
    }

    async fn key_up(&self, instance: &Instance, _: &Settings) -> OpenActionResult<()> {
        self.on_interaction(&instance.instance_id, B::key_press);
        Ok(())
    }

    async fn dial_rotate(
        &self,
        instance: &Instance,
        _: &Settings,
        ticks: i16,
        pressed: bool,
    ) -> OpenActionResult<()> {
        self.on_rotate(&instance.instance_id, ticks, pressed);
        Ok(())
    }

    async fn dial_down(&self, instance: &Instance, _: &Settings) -> OpenActionResult<()> {
        self.on_dial_down(&instance.instance_id);
        Ok(())
    }

    async fn dial_up(&self, instance: &Instance, _: &Settings) -> OpenActionResult<()> {
        self.on_dial_up(&instance.instance_id);
        Ok(())
    }

    async fn touch_tap(
        &self,
        instance: &Instance,
        _: &Settings,
        _position: (u16, u16),
        hold: bool,
    ) -> OpenActionResult<()> {
        self.on_touch(&instance.instance_id, hold);
        Ok(())
    }

    async fn send_to_plugin(
        &self,
        instance: &Instance,
        _: &Settings,
        payload: &Value,
    ) -> OpenActionResult<()> {
        self.on_inspector_message(instance.instance_id.clone(), payload);
        Ok(())
    }
}

/// What the host tests and the `surface`/`inspector` tests share.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::card::Layout;
    use crate::glyphs::Glyph;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    /// Records what was sent to it.
    pub(crate) struct FakeSurface {
        pub(crate) controller: &'static str,
        pub(crate) sent: Mutex<Vec<(&'static str, String)>>,
        /// The next `set_image` fails (and records nothing).
        pub(crate) fail_next_image: AtomicBool,
    }

    impl FakeSurface {
        pub(crate) fn new(controller: &'static str) -> Self {
            FakeSurface {
                controller,
                sent: Mutex::default(),
                fail_next_image: AtomicBool::new(false),
            }
        }

        pub(crate) fn take(&self) -> Vec<(&'static str, String)> {
            std::mem::take(&mut *self.sent.lock().unwrap())
        }
    }

    #[async_trait]
    impl Surface for FakeSurface {
        fn controller(&self) -> &str {
            self.controller
        }
        async fn set_title(&self, title: String) -> OpenActionResult<()> {
            self.sent.lock().unwrap().push(("title", title));
            Ok(())
        }
        async fn set_image(&self, image: String) -> OpenActionResult<()> {
            if self.fail_next_image.swap(false, Ordering::SeqCst) {
                let broken = serde_json::from_str::<Value>("{").unwrap_err();
                return Err(openaction::OpenActionError::Serde(broken));
            }
            self.sent.lock().unwrap().push(("image", image));
            Ok(())
        }
        async fn set_feedback(&self, feedback: Value) -> OpenActionResult<()> {
            self.sent
                .lock()
                .unwrap()
                .push(("feedback", feedback.to_string()));
            Ok(())
        }
        async fn set_layout(&self, layout: Layout) -> OpenActionResult<()> {
            self.sent
                .lock()
                .unwrap()
                .push(("layout", layout.path().to_string()));
            Ok(())
        }
    }

    /// View 50 and up draws a chart, so it needs the timeline layout.
    pub(crate) fn echo_card(view: i32) -> Card {
        let card = Card::new(Glyph::Pin, view.to_string(), "label", "detail");
        if view >= 50 {
            card.with_timeline(format!("<svg>{view}</svg>"))
        } else {
            card
        }
    }

    /// Shows its view as the value; view 100 waits for `GATE` first, so a
    /// test can change the state while a render is in flight.
    pub(crate) struct Echo;
    pub(crate) static GATE: std::sync::LazyLock<Notify> = std::sync::LazyLock::new(Notify::new);

    #[async_trait]
    impl Behavior for Echo {
        const UUID: &'static str = "test.echo";
        const ICON: (&'static str, Glyph) = ("echo", Glyph::Pin);
        type View = i32;
        fn key_press(v: i32) -> i32 {
            v + 1
        }
        fn dial_rotate(v: i32, ticks: i16) -> i32 {
            v + i32::from(ticks)
        }
        fn dial_press(_: i32) -> i32 {
            0
        }
        async fn card(
            _: &Services,
            _: &Location,
            _: &Settings,
            view: i32,
            _: DateTime<Utc>,
            _: Option<ipma::Active>,
        ) -> Result<Card, FetchError> {
            if view == 100 {
                GATE.notified().await;
            }
            Ok(echo_card(view))
        }
        async fn refresh(
            _: &Services,
            location: &Location,
            _: &Settings,
        ) -> Result<(), FetchError> {
            *REFRESHES
                .lock()
                .unwrap()
                .entry(location.name.clone())
                .or_default() += 1;
            Ok(())
        }
    }

    /// `Echo::refresh` calls per location name (tests run in parallel, so
    /// each test that refreshes uses its own name).
    pub(crate) static REFRESHES: std::sync::LazyLock<
        Mutex<std::collections::HashMap<String, u32>>,
    > = std::sync::LazyLock::new(Mutex::default);

    pub(crate) fn refreshes(name: &str) -> u32 {
        REFRESHES.lock().unwrap().get(name).copied().unwrap_or(0)
    }

    pub(crate) fn located_at(name: &str) -> Settings {
        let mut s = located();
        s.location.as_mut().unwrap().name = name.into();
        s
    }

    pub(crate) async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    pub(crate) fn located() -> Settings {
        Settings {
            location: Some(Location {
                name: "Lisbon".into(),
                latitude: 38.7,
                longitude: -9.1,
                label: None,
            }),
            ..Settings::default()
        }
    }

    pub(crate) fn echo() -> CardAction<Echo> {
        CardAction::new(Arc::default(), Arc::default())
    }

    pub(crate) fn lisbon() -> Location {
        located().location.unwrap()
    }

    pub(crate) fn porto() -> Location {
        Location {
            name: "Porto".into(),
            latitude: 41.1,
            longitude: -8.6,
            label: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::card;
    use crate::model::{AqiScale, Units};
    use crate::open_meteo::{FORECAST_DAYS, MAX_QUERY_CHARS};
    use serde_json::json;

    #[test]
    fn every_action_uuid_is_in_the_shipped_manifest() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../assets/manifest.json")).unwrap();
        let uuids: Vec<&str> = manifest["Actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["UUID"].as_str().unwrap())
            .collect();
        assert_eq!(uuids.len(), ALL_UUIDS.len());
        for uuid in ALL_UUIDS {
            assert!(uuids.contains(uuid), "{uuid} missing from manifest");
        }
    }

    /// The property inspector repeats a few facts from the Rust side; pin
    /// them so neither side can drift alone.
    #[test]
    fn the_property_inspector_agrees_with_the_plugin() {
        let html = include_str!("../../assets/propertyInspector/index.html");

        // Per-action fields name real action UUIDs.
        let named: Vec<&str> = html
            .split("data-action=\"")
            .skip(1)
            .map(|rest| &rest[..rest.find('"').unwrap()])
            .collect();
        assert!(!named.is_empty());
        for uuid in &named {
            assert!(
                ALL_UUIDS.contains(uuid),
                "unknown action {uuid} in the inspector"
            );
        }
        assert!(named.contains(&forecast::Forecast::UUID));
        assert!(named.contains(&air_quality::AirQuality::UUID));

        // Its fallbacks for unset fields are the plugin's defaults.
        let d = Settings::default();
        let name = |v: &dyn erased::Named| v.wire_name();
        assert!(
            html.contains(&format!("String(s.day ?? {})", d.day)),
            "day default"
        );
        assert!(
            html.contains(&format!("s.units || \"{}\"", name(&d.units))),
            "units default"
        );
        assert!(
            html.contains(&format!("s.aqi_scale || \"{}\"", name(&d.aqi_scale))),
            "AQI default"
        );

        // One Day option per forecast day.
        let day_select = &html[html.find("<select id=\"day\">").unwrap()..];
        let day_select = &day_select[..day_select.find("</select>").unwrap()];
        assert_eq!(
            day_select.matches("<option").count(),
            usize::from(FORECAST_DAYS)
        );

        // The search box can't send more than the plugin accepts.
        assert!(html.contains(&format!("maxlength=\"{MAX_QUERY_CHARS}\"")));
    }

    /// Both data sources are credited where users see them.
    #[test]
    fn the_readme_and_the_inspector_credit_both_data_sources() {
        let html = include_str!("../../assets/propertyInspector/index.html");
        let readme = include_str!("../../README.md");
        assert!(html.contains("Weather data by Open-Meteo.com (CC BY 4.0)"));
        assert!(html.contains("Weather warnings (Portugal) by IPMA (ipma.pt)"));
        assert!(readme.contains("Weather data by [Open-Meteo.com](https://open-meteo.com/)"));
        assert!(readme.contains("[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)"));
        assert!(readme.contains("Weather warnings by [IPMA](https://www.ipma.pt/)"));
    }

    /// Serde wire names of the settings enums, for the contract test above.
    mod erased {
        pub trait Named {
            fn wire_name(&self) -> String;
        }
        impl<T: serde::Serialize> Named for T {
            fn wire_name(&self) -> String {
                serde_json::to_value(self)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            }
        }
    }

    #[test]
    fn wire_names_are_what_the_inspector_sends() {
        let name = |v: &dyn erased::Named| v.wire_name();
        assert_eq!(name(&Units::Imperial), "imperial");
        assert_eq!(name(&AqiScale::European), "european");
    }

    #[tokio::test]
    async fn releasing_a_dial_turned_while_pressed_is_not_a_press() {
        let action = echo();
        action.on_settings("k", &located());
        action.on_dial_down("k");
        action.on_rotate("k", 2, true);
        action.on_rotate("k", 1, true);
        action.on_dial_up("k");
        assert_eq!(
            action.tracker.snapshot("k").unwrap().view,
            3,
            "no press on release"
        );

        action.on_dial_down("k");
        action.on_dial_up("k");
        assert_eq!(
            action.tracker.snapshot("k").unwrap().view,
            0,
            "a plain press still is"
        );

        action.on_rotate("k", 4, false);
        action.on_dial_up("k");
        assert_eq!(
            action.tracker.snapshot("k").unwrap().view,
            0,
            "an unpressed turn changes nothing"
        );
    }

    #[test]
    fn forecast_and_air_quality_turn_the_same_pressed_or_not() {
        let days = crate::view_state::ForecastView::default();
        assert_eq!(
            forecast::Forecast::dial_rotate_pressed(days, 2),
            forecast::Forecast::dial_rotate(days, 2)
        );
        let page = crate::view_state::AirQualityPage::Index;
        assert_eq!(
            air_quality::AirQuality::dial_rotate_pressed(page, 2),
            air_quality::AirQuality::dial_rotate(page, 2)
        );
    }

    #[tokio::test]
    async fn a_held_tap_refreshes_once_and_a_plain_tap_presses() {
        let action = echo();
        action.on_settings("k", &located_at("held tap"));
        action.tracker.interact("k", |_| 5);
        action.on_touch("k", true);
        settle().await;
        assert_eq!(refreshes("held tap"), 1);
        assert_eq!(
            action.tracker.snapshot("k").unwrap().view,
            5,
            "the view stays"
        );

        action.on_touch("k", false);
        settle().await;
        assert_eq!(action.tracker.snapshot("k").unwrap().view, 0);
        assert_eq!(refreshes("held tap"), 1, "a plain tap doesn't refresh");
    }

    #[tokio::test]
    async fn a_refresh_is_followed_by_a_redraw() {
        let action = echo();
        let key = FakeSurface::new("Keypad");
        action.tracker.track("k", located_at("redraw"));
        action.refresh("k").await;
        action.render_on("k", &key).await;
        assert_eq!(refreshes("redraw"), 1);
        assert_eq!(key.take()[1], ("image", card::key_image(&echo_card(0))));
    }

    #[tokio::test(start_paused = true)]
    async fn cards_in_portugal_get_the_warning_badge_once_the_feed_arrives() {
        use crate::ipma::{Kind, Level, Warning};
        use chrono::TimeDelta;
        let now = Utc::now();
        let feed = vec![Warning {
            area: "LSB".into(),
            kind: Kind::Wind,
            level: Level::Red,
            start: now - TimeDelta::hours(1),
            end: now + TimeDelta::hours(6),
        }];
        let services = Services::with_warnings(Arc::new(move || {
            let feed = feed.clone();
            Box::pin(async move { Ok(feed) })
        }));
        let action = CardAction::<Echo>::new(Arc::new(services), Arc::default());
        // Not waited for: the first card has no badge.
        assert_eq!(action.build_card(&located(), 0).await.warning, None);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            action.build_card(&located(), 0).await,
            echo_card(0).with_warning(Some(Level::Red))
        );
        // Outside Portugal, none.
        let mut madrid = located();
        madrid.location.as_mut().unwrap().latitude = 40.4;
        madrid.location.as_mut().unwrap().longitude = -3.7;
        assert_eq!(action.build_card(&madrid, 0).await, echo_card(0));
    }

    #[tokio::test]
    async fn an_instance_without_a_location_asks_for_one() {
        let action = echo();
        let key = FakeSurface::new("Keypad");
        action.tracker.track("k", Settings::default());
        action.render_on("k", &key).await;
        let sent = key.take();
        assert_eq!(sent[1], ("image", card::key_image(&views::no_location())));
    }

    #[tokio::test]
    async fn the_default_location_stands_in_for_a_missing_one() {
        let action = echo();
        let key = FakeSurface::new("Keypad");
        action.services.set_default_location(located().location);
        action.tracker.track("k", Settings::default());
        action.render_on("k", &key).await;
        assert_eq!(key.take()[1], ("image", card::key_image(&echo_card(0))));
    }

    #[tokio::test]
    async fn a_render_overtaken_by_an_interaction_is_dropped() {
        let action = echo();
        let key = Arc::new(FakeSurface::new("Keypad"));
        action.tracker.track("k", located());
        action.tracker.interact("k", |_| 100);

        // Starts building view 100's card, which waits on the gate.
        let slow = {
            let (action, key) = (action.clone(), key.clone());
            tokio::spawn(async move { action.render_on("k", &*key).await })
        };
        tokio::task::yield_now().await;

        action.tracker.interact("k", |_| 7);
        action.render_on("k", &*key).await;
        GATE.notify_one();
        slow.await.unwrap();

        let images: Vec<String> = key
            .take()
            .into_iter()
            .filter(|(kind, _)| *kind == "image")
            .map(|(_, image)| image)
            .collect();
        assert_eq!(images, [card::key_image(&echo_card(7))]);
    }

    #[tokio::test]
    async fn new_settings_replace_the_tracked_ones() {
        let action = echo();
        action.on_settings("k", &located());
        let moved = Settings {
            location: Some(porto()),
            ..Settings::default()
        };
        action.on_settings("k", &moved);
        assert_eq!(action.tracker.snapshot("k").unwrap().settings, moved);
    }

    #[tokio::test]
    async fn a_disappeared_instance_is_forgotten() {
        let action = echo();
        action.on_settings("k", &located());
        assert!(action.has_instances());
        action.on_disappear("k");
        assert!(action.tracker.snapshot("k").is_none());
        assert!(!action.has_instances(), "the scheduler can park");
    }

    #[tokio::test]
    async fn an_interaction_changes_only_a_tracked_instance() {
        let action = echo();
        action.on_settings("k", &located());
        action.on_interaction("k", Echo::key_press);
        assert_eq!(action.tracker.snapshot("k").unwrap().view, 1);
        action.on_interaction("gone", Echo::key_press);
        assert!(action.tracker.snapshot("gone").is_none());
    }

    #[tokio::test]
    async fn inspector_messages_return_without_waiting_for_an_answer() {
        // A search would go to the network; the handler only spawns it.
        let action = echo();
        action.on_inspector_message("k".into(), &json!({"event": "search", "query": "Porto"}));
        action.on_inspector_message("k".into(), &json!({"event": "nonsense"}));
        action.on_inspector_message("k".into(), &json!(42));
    }
}
