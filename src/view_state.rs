//! Each action's in-memory UI state (what a press, turn or tap has scrolled
//! or toggled to), with the rules for changing it next to the type. Pure:
//! the actions apply these on input and `views` reads them; the tracker
//! stores them without knowing what they mean.

/// Weather: the resting screen, an hour or a day ahead, or one of the two
/// details pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeatherView {
    #[default]
    Now,
    /// Hours ahead of the current one, `1..=MAX_HOURS_AHEAD`.
    Hour(u8),
    /// Days after today, `1..=MAX_DAYS_AHEAD` (a dial turned while pressed).
    Day(u8),
    /// High/low, feels-like, wind speed and humidity.
    Details,
    /// Wind direction and gusts, UV index, pressure and the next sun event.
    MoreDetails,
    /// The next 12 hours as a bar chart (dials only: the page after
    /// `MoreDetails` in the dial's press cycle).
    Timeline,
}

impl WeatherView {
    /// How far ahead a Weather dial can scroll.
    pub const MAX_HOURS_AHEAD: u8 = 24;
    /// The last forecast day a pressed turn reaches (today + 6 of 7 days).
    pub const MAX_DAYS_AHEAD: u8 = crate::open_meteo::FORECAST_DAYS - 1;

    /// Scrolls the daily forecast, clamped between today (the resting
    /// screen) and the last forecast day; starts from today on any other
    /// screen.
    pub fn scroll_days(self, ticks: i16) -> Self {
        let from = match self {
            WeatherView::Day(d) => i32::from(d),
            _ => 0,
        };
        let to = (from + i32::from(ticks)).clamp(0, i32::from(Self::MAX_DAYS_AHEAD));
        match u8::try_from(to) {
            Ok(0) | Err(_) => WeatherView::Now,
            Ok(d) => WeatherView::Day(d),
        }
    }

    /// Scrolls the hourly forecast, clamped between now and the horizon;
    /// leaves the details screen.
    pub fn scroll(self, ticks: i16) -> Self {
        let from = match self {
            WeatherView::Hour(h) => i32::from(h),
            _ => 0,
        };
        let to = (from + i32::from(ticks)).clamp(0, i32::from(Self::MAX_HOURS_AHEAD));
        match u8::try_from(to) {
            Ok(0) | Err(_) => WeatherView::Now,
            Ok(h) => WeatherView::Hour(h),
        }
    }

    /// A press: from any other screen to the first details page, then the
    /// second, then back to now.
    pub fn next_details(self) -> Self {
        match self {
            WeatherView::Details => WeatherView::MoreDetails,
            WeatherView::MoreDetails => WeatherView::Now,
            _ => WeatherView::Details,
        }
    }

    /// A dial press: the key's cycle with the timeline after the second
    /// details page.
    pub fn next_dial_page(self) -> Self {
        match self {
            WeatherView::MoreDetails => WeatherView::Timeline,
            WeatherView::Timeline => WeatherView::Now,
            other => other.next_details(),
        }
    }
}

/// Forecast: days stepped past the configured day, and the sunrise/sunset
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ForecastView {
    /// Unwrapped on purpose: only `views::forecast` knows how many days the
    /// forecast still covers, so it alone wraps this.
    pub days: i32,
    pub sun: bool,
}

impl ForecastView {
    pub fn step(self, days: i32) -> Self {
        ForecastView {
            days: self.days.wrapping_add(days),
            sun: false,
        }
    }

    pub fn toggle_sun(self) -> Self {
        ForecastView {
            sun: !self.sun,
            ..self
        }
    }
}

/// Air Quality: the index, one page per pollutant, then the dominant pollen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AirQualityPage {
    #[default]
    Index,
    Pm25,
    Pm10,
    Ozone,
    NitrogenDioxide,
    Pollen,
}

impl AirQualityPage {
    const ORDER: [AirQualityPage; 6] = [
        AirQualityPage::Index,
        AirQualityPage::Pm25,
        AirQualityPage::Pm10,
        AirQualityPage::Ozone,
        AirQualityPage::NitrogenDioxide,
        AirQualityPage::Pollen,
    ];

    /// Pages forward (or back, for negative `pages`), wrapping around.
    pub fn step(self, pages: i32) -> Self {
        let len = Self::ORDER.len() as i32;
        let here = Self::ORDER.iter().position(|p| *p == self).unwrap_or(0) as i32;
        Self::ORDER[(here + pages).rem_euclid(len) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_scrolling_clamps_between_now_and_the_horizon() {
        assert_eq!(WeatherView::Now.scroll(-3), WeatherView::Now);
        assert_eq!(WeatherView::Now.scroll(2), WeatherView::Hour(2));
        assert_eq!(WeatherView::Hour(2).scroll(-2), WeatherView::Now);
        assert_eq!(
            WeatherView::Now.scroll(100),
            WeatherView::Hour(WeatherView::MAX_HOURS_AHEAD)
        );
        assert_eq!(WeatherView::Hour(3).scroll(1), WeatherView::Hour(4));
        assert_eq!(WeatherView::Details.scroll(1), WeatherView::Hour(1));
        assert_eq!(WeatherView::MoreDetails.scroll(1), WeatherView::Hour(1));
    }

    #[test]
    fn weather_day_scrolling_clamps_between_today_and_the_last_day() {
        assert_eq!(WeatherView::Now.scroll_days(-1), WeatherView::Now);
        assert_eq!(WeatherView::Now.scroll_days(1), WeatherView::Day(1));
        assert_eq!(WeatherView::Hour(5).scroll_days(2), WeatherView::Day(2));
        assert_eq!(WeatherView::Day(2).scroll_days(-2), WeatherView::Now);
        assert_eq!(
            WeatherView::Day(3).scroll_days(100),
            WeatherView::Day(WeatherView::MAX_DAYS_AHEAD)
        );
        assert_eq!(WeatherView::MAX_DAYS_AHEAD, 6);
        // A further tick continues from the current day, not from today.
        assert_eq!(WeatherView::Day(2).scroll_days(1), WeatherView::Day(3));
        assert_eq!(
            WeatherView::Now.scroll_days(2).scroll_days(1),
            WeatherView::Day(3)
        );
        assert_eq!(
            WeatherView::Day(3).scroll(1),
            WeatherView::Hour(1),
            "unpressed: hours"
        );
    }

    #[test]
    fn weather_presses_cycle_through_both_details_pages_back_to_now() {
        let pages: Vec<_> =
            std::iter::successors(Some(WeatherView::Now), |v| Some(v.next_details()))
                .take(4)
                .collect();
        assert_eq!(
            pages,
            [
                WeatherView::Now,
                WeatherView::Details,
                WeatherView::MoreDetails,
                WeatherView::Now
            ]
        );
        assert_eq!(WeatherView::Hour(5).next_details(), WeatherView::Details);
        assert_eq!(WeatherView::Day(2).next_details(), WeatherView::Details);
    }

    #[test]
    fn forecast_stepping_moves_the_offset_and_leaves_the_sun_screen() {
        let v = ForecastView { days: 6, sun: true }.step(1);
        assert_eq!(
            v,
            ForecastView {
                days: 7,
                sun: false
            }
        );
        assert_eq!(v.step(-8).days, -1);
        assert!(v.toggle_sun().sun);
        assert_eq!(v.toggle_sun().days, 7);
    }

    #[test]
    fn air_quality_paging_wraps_in_both_directions() {
        assert_eq!(AirQualityPage::Index.step(-1), AirQualityPage::Pollen);
        assert_eq!(
            AirQualityPage::NitrogenDioxide.step(1),
            AirQualityPage::Pollen
        );
        assert_eq!(AirQualityPage::Pollen.step(1), AirQualityPage::Index);
        assert_eq!(AirQualityPage::Index.step(2), AirQualityPage::Pm10);
        assert_eq!(AirQualityPage::Index.step(6), AirQualityPage::Index);
    }
}
