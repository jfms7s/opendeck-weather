//! **Air Quality**: the current air quality index (US or European scale),
//! colored by category, plus PM2.5, PM10, ozone and NO₂ pages and a pollen
//! page (the highest of the six European pollen series, grains/m³).
//!
//! - Key: shows the index. Press to page through the pollutants; it
//!   returns to the index on its own.
//! - Dial: rotate to page, press or tap the strip to jump back to the index,
//!   hold the strip to refresh now.

use super::Behavior;
use crate::card::Card;
use crate::ipma;
use crate::model::{Location, Settings};
use crate::open_meteo::FetchError;
use crate::services::Services;
use crate::view_state::AirQualityPage;
use crate::views;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

pub struct AirQuality;

#[async_trait]
impl Behavior for AirQuality {
    const UUID: &'static str = "com.jfms7s.weather.airquality";
    const ICON: (&'static str, crate::glyphs::Glyph) = (
        "airquality",
        crate::glyphs::Glyph::Ring(crate::palette::AQI_GOOD),
    );
    type View = AirQualityPage;

    fn key_press(page: AirQualityPage) -> AirQualityPage {
        page.step(1)
    }

    fn dial_rotate(page: AirQualityPage, ticks: i16) -> AirQualityPage {
        page.step(i32::from(ticks))
    }

    fn dial_press(_: AirQualityPage) -> AirQualityPage {
        AirQualityPage::Index
    }

    async fn refresh(
        services: &Services,
        location: &Location,
        _settings: &Settings,
    ) -> Result<(), FetchError> {
        services.refresh_air_quality(location).await.map(drop)
    }

    async fn card(
        services: &Services,
        location: &Location,
        settings: &Settings,
        page: AirQualityPage,
        _utc_now: DateTime<Utc>,
        _warning: Option<ipma::Active>,
    ) -> Result<Card, FetchError> {
        let aq = services.air_quality(location).await?;
        Ok(views::air_quality(
            &aq.value,
            settings.aqi_scale,
            page,
            aq.stale,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_page_forward_and_a_dial_press_returns_to_the_index() {
        let p = AirQuality::key_press(AirQualityPage::Index);
        assert_eq!(p, AirQualityPage::Pm25);
        assert_eq!(AirQuality::dial_rotate(p, -2), AirQualityPage::Pollen);
        assert_eq!(AirQuality::dial_press(p), AirQualityPage::Index);
    }

    use crate::model::AqiScale;

    fn lisbon() -> Location {
        Location {
            name: "Lisbon".into(),
            latitude: 38.72509,
            longitude: -9.1498,
            label: None,
        }
    }

    async fn card_from(
        cached: Result<crate::model::AirQuality, FetchError>,
        scale: AqiScale,
        page: AirQualityPage,
    ) -> Result<Card, FetchError> {
        let services = Services::default();
        services.seed_air_quality(&lisbon(), cached).await;
        let settings = Settings {
            aqi_scale: scale,
            ..Settings::default()
        };
        AirQuality::card(&services, &lisbon(), &settings, page, Utc::now(), None).await
    }

    #[tokio::test]
    async fn the_card_shows_the_index_on_the_configured_scale_and_each_page() {
        let aq = || Ok(crate::views::tests::aq());
        let us = card_from(aq(), AqiScale::Us, AirQualityPage::Index)
            .await
            .unwrap();
        assert_eq!((us.value.as_str(), us.detail.as_str()), ("43", "US AQI"));
        assert!(!us.stale);
        let eu = card_from(aq(), AqiScale::European, AirQualityPage::Index)
            .await
            .unwrap();
        assert_eq!(
            (eu.value.as_str(), eu.detail.as_str()),
            ("24", "European AQI")
        );
        let pm25 = card_from(aq(), AqiScale::Us, AirQualityPage::Pm25)
            .await
            .unwrap();
        assert_eq!(pm25.label, "PM2.5");
    }

    #[tokio::test]
    async fn a_failed_fetch_is_the_cards_error() {
        let err = card_from(
            Err(FetchError::Http("could not connect".into())),
            AqiScale::Us,
            AirQualityPage::Index,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "request failed: could not connect");
    }
}
