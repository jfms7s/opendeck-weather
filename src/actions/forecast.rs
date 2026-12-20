//! **Forecast**: one day of the 7-day forecast - high/low, condition and
//! chance of rain.
//!
//! - Key: shows the configured day (tomorrow by default) and its chance of
//!   rain. Press to step to the next day; it returns to the configured day
//!   on its own.
//! - Dial: rotate to scroll through the days, press or tap the strip for
//!   sunrise/sunset, hold the strip to refresh now.

use super::Behavior;
use crate::card::Card;
use crate::glyphs::Glyph;
use crate::ipma;
use crate::model::{Location, Settings};
use crate::open_meteo::{FORECAST_DAYS, FetchError};
use crate::services::Services;
use crate::view_state::ForecastView;
use crate::views;
use crate::wmo::Condition;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

pub struct Forecast;

#[async_trait]
impl Behavior for Forecast {
    const UUID: &'static str = "com.jfms7s.weather.forecast";
    const ICON: (&'static str, Glyph) = (
        "forecast",
        Glyph::Weather {
            condition: Condition::Showers,
            is_day: true,
        },
    );
    type View = ForecastView;

    fn key_press(view: ForecastView) -> ForecastView {
        view.step(1)
    }

    fn dial_rotate(view: ForecastView, ticks: i16) -> ForecastView {
        view.step(i32::from(ticks))
    }

    fn dial_press(view: ForecastView) -> ForecastView {
        view.toggle_sun()
    }

    async fn card(
        services: &Services,
        location: &Location,
        settings: &Settings,
        view: ForecastView,
        utc_now: DateTime<Utc>,
        _warning: Option<ipma::Active>,
    ) -> Result<Card, FetchError> {
        let f = services.forecast(location, settings.units).await?;
        let now = f.value.local_now(utc_now);
        Ok(
            views::forecast(&f.value, resting_day(settings), view, now, f.stale)
                .unwrap_or_else(|| views::no_data(&location.name)),
        )
    }
}

/// The configured day, clamped to the forecast: a hand-edited `day: 9`
/// shows the last day rather than wrapping round to day 2.
fn resting_day(settings: &Settings) -> u8 {
    settings.day.min(FORECAST_DAYS - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_out_of_range_day_setting_is_clamped_to_the_last_day() {
        let day = |day| {
            resting_day(&Settings {
                day,
                ..Settings::default()
            })
        };
        assert_eq!(day(9), 6);
        assert_eq!(day(6), 6);
        assert_eq!(day(3), 3);
        assert_eq!(day(0), 0);
    }
    use crate::views::tests::sample_days;

    #[test]
    fn every_press_changes_the_card_when_fewer_than_seven_days_are_left() {
        // A cached 7-day forecast served the day after it was fetched: only
        // 6 days are still ahead of "today".
        let f = sample_days(24, 7);
        let now = chrono::NaiveDate::from_ymd_opt(2026, 9, 25)
            .unwrap()
            .and_hms_opt(14, 40, 0)
            .unwrap();
        let label = |v| views::forecast(&f, 1, v, now, false).unwrap().label;
        let mut v = ForecastView::default();
        let mut labels = vec![label(v)];
        for _ in 0..8 {
            v = Forecast::key_press(v);
            labels.push(label(v));
        }
        for pair in labels.windows(2) {
            assert_ne!(pair[0], pair[1], "a press did nothing: {labels:?}");
        }
        // Rotating back from the resting day changes it too.
        let back = Forecast::dial_rotate(ForecastView::default(), -1);
        assert_ne!(label(back), labels[0]);
    }

    #[test]
    fn a_dial_press_toggles_sunrise_and_sunset() {
        assert!(Forecast::dial_press(ForecastView::default()).sun);
    }

    use chrono::TimeZone;

    fn lisbon() -> Location {
        Location {
            name: "Lisbon".into(),
            latitude: 38.72509,
            longitude: -9.1498,
            label: None,
        }
    }

    /// The card for `settings` at `utc_now`, from a cache holding `cached`.
    async fn card_from(
        cached: Result<crate::model::Forecast, FetchError>,
        settings: &Settings,
        utc_now: DateTime<Utc>,
    ) -> Result<Card, FetchError> {
        let services = Services::default();
        services
            .seed_forecast(&lisbon(), settings.units, cached)
            .await;
        Forecast::card(
            &services,
            &lisbon(),
            settings,
            ForecastView::default(),
            utc_now,
            None,
        )
        .await
    }

    /// 13:40 UTC on 25 September (a Friday): 14:40 at the sample's UTC+1.
    fn friday_afternoon() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, 25, 13, 40, 0).unwrap()
    }

    #[tokio::test]
    async fn the_card_shows_the_configured_day_of_the_cached_forecast() {
        let f = sample_days(24, 7);
        let card = card_from(Ok(f.clone()), &Settings::default(), friday_afternoon())
            .await
            .unwrap();
        // Tomorrow by default: the 26th, 22°/10°, 20 % chance of rain.
        assert_eq!(card.value, "22°/10°");
        assert_eq!(card.key_label.as_deref(), Some("Tomorrow · 20%"));
        assert!(!card.stale);
        let monday = Settings {
            day: 3,
            ..Settings::default()
        };
        let card = card_from(Ok(f), &monday, friday_afternoon()).await.unwrap();
        assert_eq!(card.value, "24°/10°");
        assert_eq!(card.label, "Mon 28");
    }

    #[tokio::test]
    async fn the_day_turns_over_at_the_locations_midnight_not_utcs() {
        // 23:30 UTC on the 25th is already 00:30 on the 26th at UTC+1, so
        // "tomorrow" is the 27th.
        let late = Utc.with_ymd_and_hms(2026, 9, 25, 23, 30, 0).unwrap();
        let card = card_from(Ok(sample_days(24, 7)), &Settings::default(), late)
            .await
            .unwrap();
        assert_eq!(card.value, "23°/10°");
        assert_eq!(card.label, "Tomorrow");
    }

    #[tokio::test]
    async fn a_forecast_with_no_day_left_shows_no_data_for_the_place() {
        let card = card_from(
            Ok(sample_days(25, 0)),
            &Settings::default(),
            friday_afternoon(),
        )
        .await
        .unwrap();
        assert_eq!(card, views::no_data("Lisbon"));
    }

    #[tokio::test]
    async fn a_failed_fetch_is_the_cards_error() {
        let err = card_from(
            Err(FetchError::Http("timed out".into())),
            &Settings::default(),
            friday_afternoon(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "request failed: timed out");
    }
}
