//! **Weather**: current conditions at the configured location.
//!
//! - Key: temperature + condition, or `Rain at` / `Rain until HH:MM` instead
//!   of the condition when rain starts or stops within 12 hours. A press
//!   shows today's high/low and "feels like", a second one wind direction
//!   and gusts with the UV index, a third returns; it reverts on its own
//!   15 s after the last press.
//! - Dial: temperature, condition and the rain line (`Dry next 12h` too) in
//!   place of the location name. Rotate to scroll the hourly forecast (up to
//!   24h ahead), press and rotate to scroll the days (up to 6 ahead), press
//!   or tap the strip for the two details pages (the second adds pressure
//!   and the next sunrise or sunset) and then a 12-hour rain chart (its own
//!   strip layout, `layouts/timeline.json`), hold the strip to refresh now.

use super::Behavior;
use crate::card::Card;
use crate::glyphs::Glyph;
use crate::ipma;
use crate::model::{Location, Settings};
use crate::open_meteo::FetchError;
use crate::services::Services;
use crate::view_state::WeatherView;
use crate::views;
use crate::wmo::Condition;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

pub struct Weather;

#[async_trait]
impl Behavior for Weather {
    const UUID: &'static str = "com.jfms7s.weather.current";
    const ICON: (&'static str, Glyph) = (
        "weather",
        Glyph::Weather {
            condition: Condition::PartlyCloudy,
            is_day: true,
        },
    );
    type View = WeatherView;

    fn key_press(view: WeatherView) -> WeatherView {
        view.next_details()
    }

    fn dial_rotate(view: WeatherView, ticks: i16) -> WeatherView {
        view.scroll(ticks)
    }

    fn dial_rotate_pressed(view: WeatherView, ticks: i16) -> WeatherView {
        view.scroll_days(ticks)
    }

    fn dial_press(view: WeatherView) -> WeatherView {
        view.next_dial_page()
    }

    async fn card(
        services: &Services,
        location: &Location,
        settings: &Settings,
        view: WeatherView,
        utc_now: DateTime<Utc>,
        warning: Option<ipma::Active>,
    ) -> Result<Card, FetchError> {
        let f = services.forecast(location, settings.units).await?;
        let now = f.value.local_now(utc_now);
        Ok(views::weather(
            &f.value,
            &location.name,
            settings.units,
            view,
            now,
            f.stale,
            warning.as_ref(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_dial_presses_cycle_details_and_rotation_scrolls() {
        let v = Weather::dial_rotate(WeatherView::Now, 3);
        assert_eq!(v, WeatherView::Hour(3));
        assert_eq!(Weather::key_press(v), WeatherView::Details);
        assert_eq!(
            Weather::key_press(WeatherView::Details),
            WeatherView::MoreDetails
        );
        assert_eq!(
            Weather::dial_press(WeatherView::Details),
            WeatherView::MoreDetails
        );
        assert_eq!(
            Weather::key_press(WeatherView::MoreDetails),
            WeatherView::Now
        );
        // A dial has one more page, the timeline, then back to now.
        assert_eq!(
            Weather::dial_press(WeatherView::MoreDetails),
            WeatherView::Timeline
        );
        assert_eq!(Weather::dial_press(WeatherView::Timeline), WeatherView::Now);
        assert_eq!(
            Weather::dial_rotate(WeatherView::Timeline, 2),
            WeatherView::Hour(2)
        );
    }

    use crate::ipma::{Active, Kind, Level};
    use crate::model::Units;
    use chrono::TimeZone;

    fn lisbon() -> Location {
        Location {
            name: "Lisbon".into(),
            latitude: 38.72509,
            longitude: -9.1498,
            label: None,
        }
    }

    /// The card at 13:40 UTC on 25 September (14:40 at the sample's
    /// UTC+1), from a cache holding `cached`.
    async fn card_from(
        cached: Result<crate::model::Forecast, FetchError>,
        view: WeatherView,
        warning: Option<Active>,
    ) -> Result<Card, FetchError> {
        let services = Services::default();
        services
            .seed_forecast(&lisbon(), Units::Metric, cached)
            .await;
        let utc_now = Utc.with_ymd_and_hms(2026, 9, 25, 13, 40, 0).unwrap();
        Weather::card(
            &services,
            &lisbon(),
            &Settings::default(),
            view,
            utc_now,
            warning,
        )
        .await
    }

    #[tokio::test]
    async fn the_card_shows_the_cached_current_conditions() {
        let card = card_from(Ok(crate::views::tests::sample()), WeatherView::Now, None)
            .await
            .unwrap();
        assert_eq!(card.value, "22°");
        assert!(!card.stale);
    }

    #[tokio::test]
    async fn the_details_page_names_the_warning_in_local_time() {
        let rain = Active {
            kind: Kind::Rain,
            level: Level::Orange,
            end: Utc.with_ymd_and_hms(2026, 9, 25, 17, 0, 0).unwrap(),
        };
        let card = card_from(
            Ok(crate::views::tests::sample()),
            WeatherView::Details,
            Some(rain),
        )
        .await
        .unwrap();
        // 17:00 UTC is 18:00 at UTC+1.
        assert_eq!(card.label, "Rain until 18:00");
    }

    #[tokio::test]
    async fn a_failed_fetch_is_the_cards_error() {
        let err = card_from(
            Err(FetchError::Http("timed out".into())),
            WeatherView::Now,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "request failed: timed out");
    }

    #[test]
    fn a_pressed_turn_scrolls_days_and_a_plain_one_hours() {
        assert_eq!(
            Weather::dial_rotate_pressed(WeatherView::Now, 1),
            WeatherView::Day(1)
        );
        assert_eq!(
            Weather::dial_rotate(WeatherView::Now, 1),
            WeatherView::Hour(1)
        );
    }
}
