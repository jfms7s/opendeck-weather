//! Pure builders from fetched data + an instance's view state to the `Card`
//! it should show. No I/O and no clock reads - `now` is the location's local
//! wall-clock time, passed in - so every screen is unit-testable.
//!
//! Every builder also takes `stale`: the data is older than the cache TTL
//! (refreshing it failed). Such cards are marked, and the Weather resting
//! screen then prefers the forecast for the current hour over the stale
//! observation.

use crate::card::Card;
use crate::chart;
use crate::glyphs::Glyph;
use crate::ipma;
use crate::model::{AirQuality, AqiScale, Current, Forecast, Hour, Units};
use crate::palette;
use crate::view_state::{AirQualityPage, ForecastView, WeatherView};
use crate::wmo::Condition;
use chrono::{Duration, NaiveDateTime};

/// Rounds for display. `as` saturates on overflow and maps NaN to 0, which
/// is fine for a temperature or percentage on a key.
#[allow(clippy::cast_possible_truncation)]
fn whole(x: f64) -> i64 {
    x.round() as i64
}

fn temp(t: f64) -> String {
    // `whole` turns a rounded -0.0 into plain 0, so it never shows "-0°".
    format!("{}°", whole(t))
}

fn high_low(max: f64, min: f64) -> String {
    format!("{}/{}", temp(max), temp(min))
}

fn weather_glyph(code: u8, is_day: bool) -> Glyph {
    Glyph::Weather {
        condition: Condition::from_code(code),
        is_day,
    }
}

fn condition(code: u8) -> String {
    Condition::from_code(code).label().to_string()
}

/// Chance of precipitation worth mentioning (at least 1%), as a whole %.
fn chance(probability: Option<f64>) -> Option<i64> {
    probability.filter(|p| *p >= 1.0).map(whole)
}

/// Precipitation chance when there is one, else the condition name - the
/// more useful of the two for a single short line.
fn chance_or_condition(probability: Option<f64>, code: u8) -> String {
    chance(probability).map_or_else(|| condition(code), |p| format!("Rain {p}%"))
}

pub fn no_location() -> Card {
    Card::new(Glyph::Pin, "--", "Set location", "in the action settings")
}

pub fn no_data(location_name: &str) -> Card {
    Card::new(Glyph::Offline, "--", "No data", location_name)
}

/// The forecast entry for the local hour containing `now`.
fn current_hour(f: &Forecast, now: NaiveDateTime) -> Option<(usize, &Hour)> {
    f.hourly
        .iter()
        .enumerate()
        .find(|(_, h)| h.time + Duration::hours(1) > now)
}

/// Chance of precipitation (percent) from which an hour counts as wet.
const RAIN_THRESHOLD: f64 = 50.0;
/// How far ahead the resting Weather card looks for rain starting or stopping.
const RAIN_LOOKAHEAD_HOURS: usize = 12;

/// When rain next starts or stops, from the hourly forecast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RainOutlook {
    /// Dry now; rain starts in the hour beginning at this time.
    StartsAt(NaiveDateTime),
    /// Raining now; the first dry hour begins at this time.
    StopsAt(NaiveDateTime),
    /// Dry now, and every hour in the lookahead is known to be dry.
    Dry,
    /// Not enough data to say: an hour with no probability (past the model's
    /// horizon), a gap in the series, or rain lasting the whole lookahead.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wetness {
    Wet,
    Dry,
    Unknown,
}

/// Wet if its condition is precipitation or the chance reaches the
/// threshold; dry only when the chance is known. A missing chance never
/// passes for dry.
fn wetness(h: &Hour) -> Wetness {
    match h.precipitation_probability {
        _ if Condition::from_code(h.code).is_precipitation() => Wetness::Wet,
        Some(p) if p >= RAIN_THRESHOLD => Wetness::Wet,
        Some(_) => Wetness::Dry,
        None => Wetness::Unknown,
    }
}

/// Whether it is raining now: from the observation when there is one, else
/// from the current hour's forecast (`None` when that is unknown).
fn raining_now(current: &Hour, observed_code: Option<u8>) -> Option<bool> {
    match (observed_code, wetness(current)) {
        (Some(code), _) => Some(Condition::from_code(code).is_precipitation()),
        (None, Wetness::Wet) => Some(true),
        (None, Wetness::Dry) => Some(false),
        (None, Wetness::Unknown) => None,
    }
}

/// Scans the hours after the one containing `now`, up to the lookahead.
/// Whether it is raining now comes from `observed_code` (the observation the
/// card shows) when there is one, else from the current hour's forecast, so
/// the line never contradicts the condition on the card.
fn next_rain(f: &Forecast, now: NaiveDateTime, observed_code: Option<u8>) -> RainOutlook {
    let Some((i, current)) = current_hour(f, now) else {
        return RainOutlook::Unknown;
    };
    let Some(raining) = raining_now(current, observed_code) else {
        return RainOutlook::Unknown;
    };
    let (looking_for, found): (Wetness, fn(NaiveDateTime) -> RainOutlook) = if raining {
        (Wetness::Dry, RainOutlook::StopsAt)
    } else {
        (Wetness::Wet, RainOutlook::StartsAt)
    };
    for ahead in 1..=RAIN_LOOKAHEAD_HOURS {
        let expected = current.time + Duration::hours(ahead as i64);
        // The parser drops malformed entries: a missing hour is unknown.
        let w = match f.hourly.get(i + ahead) {
            Some(h) if h.time == expected => wetness(h),
            _ => Wetness::Unknown,
        };
        if w == looking_for {
            return found(expected);
        }
        if w == Wetness::Unknown {
            return RainOutlook::Unknown;
        }
    }
    if raining {
        RainOutlook::Unknown
    } else {
        RainOutlook::Dry
    }
}

/// The rain line, or `None` when the outlook is unknown.
fn rain_line(outlook: RainOutlook) -> Option<String> {
    match outlook {
        RainOutlook::StartsAt(t) => Some(format!("Rain at {}", t.format("%H:%M"))),
        RainOutlook::StopsAt(t) => Some(format!("Rain until {}", t.format("%H:%M"))),
        RainOutlook::Dry => Some(format!("Dry next {RAIN_LOOKAHEAD_HOURS}h")),
        RainOutlook::Unknown => None,
    }
}

/// Index of the first daily entry for `now`'s local date or later.
fn today_index(f: &Forecast, now: NaiveDateTime) -> Option<usize> {
    f.daily.iter().position(|d| d.date >= now.date())
}

/// What "now" looks like at the location: the observation when there is a
/// usable one, else the forecast for the current hour. `None` when there is
/// neither.
fn now_conditions(observed: Option<&Current>, hour_now: Option<&Hour>) -> Option<(u8, bool, f64)> {
    match (observed, hour_now) {
        (Some(c), _) => Some((c.code, c.is_day, c.temperature)),
        (None, Some(h)) => Some((h.code, h.is_day, h.temperature)),
        (None, None) => None,
    }
}

/// The inputs every Weather screen draws from.
struct WeatherNow<'a> {
    f: &'a Forecast,
    /// The observation the screens use: none when it is missing, or stale
    /// while the forecast has the current hour.
    observed: Option<&'a Current>,
    hour_now: Option<(usize, &'a Hour)>,
    units: Units,
    now: NaiveDateTime,
    stale: bool,
}

impl WeatherNow<'_> {
    fn hour(&self) -> Option<&Hour> {
        self.hour_now.map(|(_, h)| h)
    }

    fn details(&self, warning: Option<&ipma::Active>) -> Option<Card> {
        let card = weather_details(self.f, self.observed, self.hour(), self.units, self.now)?;
        // An official warning outranks "feels like" while it lasts.
        let card = match warning {
            Some(w) => Card {
                label: warning_line(self.f, w, self.now),
                ..card
            },
            None => card,
        };
        Some(card.marked_stale(self.stale))
    }

    fn more_details(&self) -> Option<Card> {
        // Every value missing: skipped, like the first page without data.
        weather_more_details(self.f, self.observed, self.hour(), self.units, self.now)
            .map(|card| card.marked_stale(self.stale))
    }

    fn hour_ahead(&self, ahead: u8) -> Option<Card> {
        let (i, _) = self.hour_now?;
        let hour = self.f.hourly.get(i + usize::from(ahead))?;
        Some(
            Card::new(
                weather_glyph(hour.code, hour.is_day),
                temp(hour.temperature),
                hour.time.format("%H:%M").to_string(),
                chance_or_condition(hour.precipitation_probability, hour.code),
            )
            .marked_stale(self.stale),
        )
    }

    fn day_ahead(&self, ahead: u8) -> Option<Card> {
        // Only a day the forecast still covers: `forecast` would wrap a
        // short one (an outage across midnight) back to today.
        let today = today_index(self.f, self.now)?;
        if self.f.daily.len() - today <= usize::from(ahead) {
            return None;
        }
        let days = ForecastView {
            days: i32::from(ahead),
            sun: false,
        };
        forecast(self.f, 0, days, self.now, self.stale)
    }

    /// The current conditions on the left, the next 12 hours from the
    /// current one on the right; nothing for "now" falls back to the
    /// resting screen (and its layout).
    fn timeline(&self) -> Option<Card> {
        let (i, h) = self.hour_now?;
        let (code, is_day, temperature) = now_conditions(self.observed, Some(h))?;
        let end = (i + chart::HOURS).min(self.f.hourly.len());
        Some(
            Card::new(
                weather_glyph(code, is_day),
                temp(temperature),
                "Next 12h",
                "",
            )
            .with_timeline(chart::timeline(&self.f.hourly[i..end], self.units))
            .marked_stale(self.stale),
        )
    }

    fn resting(&self, location_name: &str) -> Card {
        let Some((code, is_day, temperature)) = now_conditions(self.observed, self.hour()) else {
            return no_data(location_name);
        };
        // The rain line takes the dial's location line whenever there is
        // something to say; a key gives up the condition only for rain
        // starting or stopping, so a dry day still shows the sky there.
        let outlook = next_rain(self.f, self.now, self.observed.map(|c| c.code));
        let card = Card::new(
            weather_glyph(code, is_day),
            temp(temperature),
            condition(code),
            rain_line(outlook).unwrap_or_else(|| location_name.to_string()),
        );
        let card = if matches!(outlook, RainOutlook::StartsAt(_) | RainOutlook::StopsAt(_)) {
            let line = card.detail.clone();
            card.with_key_label(line)
        } else {
            card
        };
        card.marked_stale(self.stale)
    }
}

pub fn weather(
    f: &Forecast,
    location_name: &str,
    units: Units,
    view: WeatherView,
    now: NaiveDateTime,
    stale: bool,
    warning: Option<&ipma::Active>,
) -> Card {
    let hour_now = current_hour(f, now);
    let screen = WeatherNow {
        f,
        // A stale observation is hours old by now, so the forecast for the
        // current hour is the better estimate of "now" (every screen agrees).
        observed: f.current.as_ref().filter(|_| !stale || hour_now.is_none()),
        hour_now,
        units,
        now,
        stale,
    };
    let card = match view {
        WeatherView::Details => screen.details(warning),
        WeatherView::MoreDetails => screen.more_details(),
        WeatherView::Hour(ahead) => screen.hour_ahead(ahead),
        WeatherView::Day(ahead) => screen.day_ahead(ahead),
        WeatherView::Timeline => screen.timeline(),
        WeatherView::Now => None,
    };
    card.unwrap_or_else(|| screen.resting(location_name))
}

/// `Rain until 18:00`, or `Wind until Thu 06:00` when the warning ends on
/// another day than `now` (both in the location's local time).
fn warning_line(f: &Forecast, w: &ipma::Active, now: NaiveDateTime) -> String {
    let end = f.local_now(w.end);
    let format = if end.date() == now.date() {
        "%H:%M"
    } else {
        "%a %H:%M"
    };
    format!("{} until {}", w.kind.name(), end.format(format))
}

/// High/low, feels-like, wind and humidity. `observed` is the observation
/// the resting screen would use (none when it is missing or stale); without
/// it the screen falls back to the current hour, with the hour's condition
/// for the label and `--` for wind and humidity. `None` only when there is
/// neither, so the resting screen shows "No data".
fn weather_details(
    f: &Forecast,
    observed: Option<&Current>,
    hour_now: Option<&Hour>,
    units: Units,
    now: NaiveDateTime,
) -> Option<Card> {
    let (code, is_day, temperature) = now_conditions(observed, hour_now)?;
    // Today's range only when the forecast really has today; otherwise the
    // current temperature rather than another day's range.
    let value = f
        .daily
        .iter()
        .find(|d| d.date == now.date())
        .map_or_else(|| temp(temperature), |d| high_low(d.max, d.min));
    let (label, detail) = match observed {
        Some(c) => (
            format!("Feels {}", temp(c.apparent_temperature)),
            format!(
                "Wind {} {} · Hum {}%",
                whole(c.wind_speed),
                units.wind_label(),
                whole(c.humidity)
            ),
        ),
        None => (condition(code), "Wind -- · Hum --".to_string()),
    };
    Some(Card::new(weather_glyph(code, is_day), value, label, detail))
}

/// 16-point compass name of a meteorological wind direction (degrees the
/// wind comes from, 0 = north).
fn compass(degrees: f64) -> &'static str {
    const POINTS: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    // Each point covers 22.5°, centred on it: N is 348.75..11.25.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let i = ((degrees.rem_euclid(360.0) / 22.5).round() as usize) % POINTS.len();
    POINTS[i]
}

/// The WHO UV-index band colour for a rounded index: Low 0-2, Moderate 3-5,
/// High 6-7, Very high 8-10, Extreme 11+.
fn uv_colour(index: i64) -> &'static str {
    match index {
        ..=2 => palette::UV_LOW,
        3..=5 => palette::UV_MODERATE,
        6..=7 => palette::UV_HIGH,
        8..=10 => palette::UV_VERY_HIGH,
        _ => palette::UV_EXTREME,
    }
}

/// hPa per inch of mercury.
const HPA_PER_INHG: f64 = 33.863_886;

fn pressure(hpa: Option<f64>, units: Units) -> String {
    match (hpa, units) {
        (Some(p), Units::Metric) => format!("{} hPa", whole(p)),
        (Some(p), Units::Imperial) => format!("{:.2} inHg", p / HPA_PER_INHG),
        (None, Units::Metric) => "-- hPa".to_string(),
        (None, Units::Imperial) => "-- inHg".to_string(),
    }
}

/// How far ahead the sun line counts down; past it the line shows a clock.
const SUN_COUNTDOWN_HOURS: i64 = 12;

/// The next sunrise or sunset after `now`: `Sunset 2h10` (or `Sunset 45m`)
/// within the countdown window, `Sunrise 07:26` beyond it. `None` when the
/// forecast has no sun times for today or tomorrow.
fn next_sun(f: &Forecast, now: NaiveDateTime) -> Option<String> {
    let (name, at) = f
        .daily
        .iter()
        .filter(|d| d.date >= now.date())
        .take(2)
        .flat_map(|d| [("Sunrise", d.sunrise), ("Sunset", d.sunset)])
        .filter_map(|(name, t)| t.filter(|t| *t > now).map(|t| (name, t)))
        .min_by_key(|(_, t)| *t)?;
    let left = at - now;
    Some(if left >= Duration::hours(SUN_COUNTDOWN_HOURS) {
        format!("{name} {}", at.format("%H:%M"))
    } else if left >= Duration::hours(1) {
        format!("{name} {}h{:02}", left.num_hours(), left.num_minutes() % 60)
    } else {
        // At least a minute, so it never reads "0m" while still ahead.
        format!("{name} {}m", left.num_minutes().max(1))
    })
}

/// The second details page: the UV index (coloured by its band) as the
/// value, wind direction, speed and gusts as the label (and a key's line),
/// pressure and the next sunrise or sunset as the dial's detail. A missing
/// value shows `--` in its place; `None` when all of UV, direction, gusts,
/// pressure and the sun line are missing (or there is nothing for "now" at
/// all), so the press shows the resting screen rather than a page of dashes.
fn weather_more_details(
    f: &Forecast,
    observed: Option<&Current>,
    hour_now: Option<&Hour>,
    units: Units,
    now: NaiveDateTime,
) -> Option<Card> {
    let extra = observed.map(|c| c.extra).unwrap_or_default();
    let sun = next_sun(f, now);
    if extra.uv_index.is_none()
        && extra.wind_direction.is_none()
        && extra.wind_gusts.is_none()
        && extra.pressure.is_none()
        && sun.is_none()
    {
        return None;
    }
    // As on the first page: nothing for "now" means "No data".
    let (code, is_day, _) = now_conditions(observed, hour_now)?;
    let glyph = weather_glyph(code, is_day);
    let dashes = |x: Option<f64>| x.map_or("--".to_string(), |x| whole(x).to_string());
    let wind = match observed {
        Some(c) => format!(
            "{} {} · gusts {}",
            extra.wind_direction.map_or("--", compass),
            whole(c.wind_speed),
            dashes(extra.wind_gusts)
        ),
        None => "Wind --".to_string(),
    };
    let detail = match sun {
        Some(sun) => format!("{} · {sun}", pressure(extra.pressure, units)),
        None => pressure(extra.pressure, units),
    };
    let accent = extra.uv_index.map(|uv| uv_colour(whole(uv)));
    Some(
        Card::new(
            glyph,
            format!("UV {}", dashes(extra.uv_index)),
            wind,
            detail,
        )
        .with_accent(accent),
    )
}

/// The day `base_day` days after today, stepped `view.days` further and
/// wrapped within the days the forecast still covers. `None` when it covers
/// none (every entry is in the past).
pub fn forecast(
    f: &Forecast,
    base_day: u8,
    view: ForecastView,
    now: NaiveDateTime,
    stale: bool,
) -> Option<Card> {
    let today = today_index(f, now)?;
    let available = (f.daily.len() - today) as i64;
    let ahead = (i64::from(base_day) + i64::from(view.days)).rem_euclid(available);
    let day = &f.daily[today + ahead as usize];

    // Named from the date itself, not the list position: the parser may have
    // dropped a day, so "one entry after today" isn't necessarily tomorrow.
    let name = match (day.date - now.date()).num_days() {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        _ => day.date.format("%a %-d").to_string(),
    };

    let card = if view.sun {
        let clock = |t: Option<NaiveDateTime>| {
            t.map_or("--".to_string(), |t| t.format("%H:%M").to_string())
        };
        Card::new(
            weather_glyph(day.code, true),
            high_low(day.max, day.min),
            condition(day.code),
            format!("↑{} ↓{}", clock(day.sunrise), clock(day.sunset)),
        )
    } else {
        // A key has one line under the value: the day, plus the chance of
        // rain when there is one (the dial has room for it on its own line).
        let key_label = match chance(day.precipitation_probability) {
            Some(p) => format!("{name} · {p}%"),
            None => name.clone(),
        };
        Card::new(
            weather_glyph(day.code, true),
            high_low(day.max, day.min),
            name,
            chance_or_condition(day.precipitation_probability, day.code),
        )
        .with_key_label(key_label)
    };
    Some(card.marked_stale(stale))
}

/// A scale's categories: the upper bound (inclusive) of each, its name and
/// color, from the scale's own official breakpoints. Anything above the
/// last bound is the scale's top category.
type Breakpoints = [(f64, &'static str, &'static str)];

const US_AQI: &Breakpoints = &[
    (50.0, "Good", palette::AQI_GOOD),
    (100.0, "Moderate", palette::AQI_MODERATE),
    (150.0, "Unhealthy (SG)", palette::AQI_POOR),
    (200.0, "Unhealthy", palette::AQI_VERY_POOR),
    (300.0, "Very unhealthy", palette::AQI_HAZARDOUS),
];
const US_AQI_TOP: (&str, &str) = ("Hazardous", palette::AQI_HAZARDOUS);

const EUROPEAN_AQI: &Breakpoints = &[
    (20.0, "Good", palette::AQI_GOOD),
    (40.0, "Fair", palette::AQI_FAIR),
    (60.0, "Moderate", palette::AQI_MODERATE),
    (80.0, "Poor", palette::AQI_POOR),
    (100.0, "Very poor", palette::AQI_VERY_POOR),
];
const EUROPEAN_AQI_TOP: (&str, &str) = ("Extremely poor", palette::AQI_HAZARDOUS);

/// Category name and color, using each scale's own official breakpoints.
fn aqi_category(scale: AqiScale, aqi: f64) -> (&'static str, &'static str) {
    let (breakpoints, top) = match scale {
        AqiScale::Us => (US_AQI, US_AQI_TOP),
        AqiScale::European => (EUROPEAN_AQI, EUROPEAN_AQI_TOP),
    };
    breakpoints
        .iter()
        .find(|(bound, _, _)| aqi <= *bound)
        .map_or(top, |&(_, name, color)| (name, color))
}

fn concentration(v: Option<f64>) -> String {
    match v {
        Some(v) if v < 10.0 => format!("{v:.1}"),
        Some(v) => whole(v).to_string(),
        None => "--".into(),
    }
}

pub fn air_quality(aq: &AirQuality, scale: AqiScale, page: AirQualityPage, stale: bool) -> Card {
    let (aqi, scale_name) = match scale {
        AqiScale::Us => (aq.us_aqi, "US AQI"),
        AqiScale::European => (aq.european_aqi, "European AQI"),
    };
    let (category, color) = aqi.map_or(("No data", palette::MUTED), |a| aqi_category(scale, a));
    let glyph = Glyph::Ring(color);

    let pollutant =
        |value: Option<f64>, name: &str| Card::new(glyph, concentration(value), name, "µg/m³");

    let card = match page {
        AirQualityPage::Index => Card::new(
            glyph,
            aqi.map_or("--".into(), |a| whole(a).to_string()),
            category,
            scale_name,
        )
        .with_accent(aqi.map(|_| color)),
        AirQualityPage::Pm25 => pollutant(aq.pm2_5, "PM2.5"),
        AirQualityPage::Pm10 => pollutant(aq.pm10, "PM10"),
        AirQualityPage::Ozone => pollutant(aq.ozone, "Ozone"),
        AirQualityPage::NitrogenDioxide => pollutant(aq.nitrogen_dioxide, "NO₂"),
        // Raw grains/m³, uncoloured: pollen has no standard category scale.
        AirQualityPage::Pollen => match aq.pollen.dominant() {
            Some((kind, v)) => Card::new(
                glyph,
                concentration(Some(v)),
                format!("{} pollen", kind.name()),
                "grains/m³",
            ),
            None => Card::new(glyph, "--", "Pollen", "No pollen data"),
        },
    };
    card.marked_stale(stale)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::card::key_svg;
    use crate::model::{Current, CurrentExtra, Day, Hour, Pollen};
    use chrono::NaiveDate;

    fn at(day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 9, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    pub(crate) fn sample() -> Forecast {
        Forecast {
            utc_offset_seconds: 3600,
            current: Some(Current {
                temperature: 21.6,
                apparent_temperature: 20.4,
                humidity: 46.0,
                wind_speed: 12.3,
                code: 2,
                is_day: true,
                extra: CurrentExtra {
                    wind_direction: Some(315.0),
                    wind_gusts: Some(34.6),
                    pressure: Some(1016.2),
                    uv_index: Some(6.6),
                },
            }),
            hourly: (0..48)
                .map(|h| Hour {
                    time: at(25 + h / 24, h % 24, 0),
                    temperature: f64::from(h),
                    code: if h == 16 { 61 } else { 0 },
                    precipitation_probability: Some(if h == 16 { 40.0 } else { 0.0 }),
                    is_day: (7..20).contains(&(h % 24)),
                })
                .collect(),
            daily: (0..3)
                .map(|d| Day {
                    date: NaiveDate::from_ymd_opt(2026, 9, 25 + d).unwrap(),
                    code: [2, 61, 95][d as usize],
                    max: 28.0 + f64::from(d),
                    min: 17.6,
                    precipitation_probability: Some([0.0, 70.0, 90.0][d as usize]),
                    sunrise: Some(at(25 + d, 7, 26)),
                    sunset: Some(at(25 + d, 19, 28)),
                })
                .collect(),
        }
    }

    /// `sample()` with no rain in its hourly series: hour 16 is clear.
    fn dry_sample() -> Forecast {
        let mut f = sample();
        set_hour(&mut f, 16, 0, Some(0.0));
        f
    }

    /// Sets hour `h` (counted from 00:00 on the 25th) of `f`'s hourly series.
    fn set_hour(f: &mut Forecast, h: usize, code: u8, probability: Option<f64>) {
        f.hourly[h].code = code;
        f.hourly[h].precipitation_probability = probability;
    }

    pub(crate) fn now() -> NaiveDateTime {
        at(25, 14, 40)
    }

    /// `sample()` with its daily series replaced by `count` days starting on
    /// September `first`.
    pub(crate) fn sample_days(first: u32, count: u32) -> Forecast {
        let mut f = sample();
        f.daily = (0..count)
            .map(|d| Day {
                date: NaiveDate::from_ymd_opt(2026, 9, first + d).unwrap(),
                code: 0,
                max: 20.0 + f64::from(d),
                min: 10.0,
                precipitation_probability: Some(10.0 * f64::from(d)),
                sunrise: None,
                sunset: None,
            })
            .collect();
        f
    }

    fn lisbon(f: &Forecast, view: WeatherView, now: NaiveDateTime) -> Card {
        weather(f, "Lisbon", Units::Metric, view, now, false, None)
    }

    fn day(f: &Forecast, base: u8, days: i32) -> Card {
        forecast(f, base, ForecastView { days, sun: false }, now(), false).unwrap()
    }

    #[test]
    fn weather_at_rest_shows_current_temperature_and_condition() {
        let c = lisbon(&dry_sample(), WeatherView::Now, now());
        assert_eq!(c.value, "22°");
        assert_eq!(c.label, "Partly cloudy");
        assert_eq!(c.detail, "Dry next 12h");
        let key = key_svg(&c);
        assert!(
            key.contains(">22°<") && key.contains(">Partly cloudy<"),
            "{key}"
        );
    }

    #[test]
    fn rain_starting_soon_shows_on_the_dial_and_the_key() {
        // Rain (code 61) at 16:00; it is 14:40 and partly cloudy.
        let c = lisbon(&sample(), WeatherView::Now, now());
        assert_eq!(c.label, "Partly cloudy");
        assert_eq!(c.detail, "Rain at 16:00");
        let key = key_svg(&c);
        assert!(key.contains(">Rain at 16:00<"), "{key}");
        assert!(!key.contains(">Partly cloudy<"), "{key}");
    }

    #[test]
    fn rain_stopping_shows_until_when() {
        let mut f = sample();
        f.current.as_mut().unwrap().code = 63;
        for h in 14..=17 {
            set_hour(&mut f, h, 61, Some(80.0));
        }
        let c = lisbon(&f, WeatherView::Now, now());
        assert_eq!(c.label, "Rain");
        assert_eq!(c.detail, "Rain until 18:00");
        assert!(key_svg(&c).contains(">Rain until 18:00<"));
    }

    #[test]
    fn a_dry_day_keeps_the_condition_on_the_key() {
        let c = lisbon(&dry_sample(), WeatherView::Now, now());
        assert_eq!(c.key_line(), "Partly cloudy");
        assert_eq!(c.detail, "Dry next 12h");
    }

    #[test]
    fn an_unknown_outlook_keeps_the_location_and_condition() {
        let mut f = dry_sample();
        set_hour(&mut f, 15, 0, None);
        let c = lisbon(&f, WeatherView::Now, now());
        assert_eq!(c.detail, "Lisbon");
        assert_eq!(c.key_line(), "Partly cloudy");
    }

    #[test]
    fn a_stale_card_still_gets_the_rain_line_from_the_forecast() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::Now,
            now(),
            true,
            None,
        );
        assert!(c.stale);
        assert_eq!(c.detail, "Rain at 16:00");
    }

    #[test]
    fn next_rain_finds_the_first_wet_hour_when_dry_now() {
        assert_eq!(
            next_rain(&sample(), now(), Some(2)),
            RainOutlook::StartsAt(at(25, 16, 0))
        );
    }

    #[test]
    fn next_rain_finds_the_first_dry_hour_when_raining_now() {
        let mut f = sample();
        for h in 14..=17 {
            set_hour(&mut f, h, 61, Some(90.0));
        }
        assert_eq!(
            next_rain(&f, now(), None),
            RainOutlook::StopsAt(at(25, 18, 0))
        );
    }

    #[test]
    fn next_rain_is_dry_when_every_hour_in_the_window_is_known_dry() {
        assert_eq!(next_rain(&dry_sample(), now(), Some(2)), RainOutlook::Dry);
        assert_eq!(rain_line(RainOutlook::Dry).unwrap(), "Dry next 12h");
    }

    #[test]
    fn an_unknown_chance_before_any_rain_is_unknown_not_dry() {
        let mut f = sample();
        set_hour(&mut f, 15, 2, None);
        assert_eq!(next_rain(&f, now(), Some(2)), RainOutlook::Unknown);
        assert_eq!(rain_line(RainOutlook::Unknown), None);
    }

    #[test]
    fn rain_past_the_lookahead_does_not_count() {
        // The window is the 12 hours after the current one (14:00): up to
        // 02:00 on the 26th, which is hour 26 of the series.
        let mut f = dry_sample();
        set_hour(&mut f, 27, 61, Some(90.0));
        assert_eq!(next_rain(&f, now(), Some(2)), RainOutlook::Dry);
        set_hour(&mut f, 26, 61, Some(90.0));
        assert_eq!(
            next_rain(&f, now(), Some(2)),
            RainOutlook::StartsAt(at(26, 2, 0))
        );
    }

    #[test]
    fn a_gap_in_the_hourly_series_is_unknown() {
        let mut f = dry_sample();
        f.hourly.remove(17);
        assert_eq!(next_rain(&f, now(), Some(2)), RainOutlook::Unknown);
    }

    #[test]
    fn the_rain_threshold_is_fifty_percent() {
        let mut f = dry_sample();
        set_hour(&mut f, 16, 0, Some(49.0));
        assert_eq!(next_rain(&f, now(), Some(2)), RainOutlook::Dry);
        set_hour(&mut f, 16, 0, Some(50.0));
        assert_eq!(
            next_rain(&f, now(), Some(2)),
            RainOutlook::StartsAt(at(25, 16, 0))
        );
    }

    #[test]
    fn the_observation_decides_whether_it_is_raining_now() {
        // Observed rain beats a dry current hour: rain until the next dry hour.
        assert_eq!(
            next_rain(&dry_sample(), now(), Some(61)),
            RainOutlook::StopsAt(at(25, 15, 0))
        );
        // Observed clear beats a wet current hour: look for the next wet one.
        let mut f = sample();
        set_hour(&mut f, 14, 61, Some(90.0));
        assert_eq!(
            next_rain(&f, now(), Some(0)),
            RainOutlook::StartsAt(at(25, 16, 0))
        );
    }

    #[test]
    fn without_an_observation_an_unknown_current_hour_is_unknown() {
        let mut f = dry_sample();
        set_hour(&mut f, 14, 0, None);
        assert_eq!(next_rain(&f, now(), None), RainOutlook::Unknown);
    }

    #[test]
    fn rain_through_the_whole_window_is_unknown() {
        let mut f = sample();
        for h in 14..=26 {
            set_hour(&mut f, h, 61, Some(90.0));
        }
        assert_eq!(next_rain(&f, now(), None), RainOutlook::Unknown);
    }

    #[test]
    fn rain_lines_use_the_hour() {
        assert_eq!(
            rain_line(RainOutlook::StartsAt(at(25, 16, 0))).unwrap(),
            "Rain at 16:00"
        );
        assert_eq!(
            rain_line(RainOutlook::StopsAt(at(25, 18, 0))).unwrap(),
            "Rain until 18:00"
        );
    }

    #[test]
    fn weather_detail_shows_todays_range_and_feels_like() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Imperial,
            WeatherView::Details,
            now(),
            false,
            None,
        );
        assert_eq!(c.value, "28°/18°");
        assert_eq!(c.label, "Feels 20°");
        assert_eq!(c.detail, "Wind 12 mph · Hum 46%");
        let key = key_svg(&c);
        assert!(
            key.contains(">28°/18°<") && key.contains(">Feels 20°<"),
            "{key}"
        );
    }

    fn warned(kind: ipma::Kind, end_utc: (u32, u32)) -> ipma::Active {
        ipma::Active {
            kind,
            level: ipma::Level::Orange,
            end: at(end_utc.0, end_utc.1, 0).and_utc(),
        }
    }

    #[test]
    fn a_warning_takes_the_details_label_with_its_local_end() {
        // `sample()` is UTC+1: 17:00 UTC ends at 18:00 local, today.
        let w = warned(ipma::Kind::Rain, (25, 17));
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::Details,
            now(),
            false,
            Some(&w),
        );
        assert_eq!(c.label, "Rain until 18:00");
        assert_eq!(c.value, "28°/18°");
        assert_eq!(c.detail, "Wind 12 km/h · Hum 46%");
        assert!(key_svg(&c).contains(">Rain until 18:00<"));
        // Ending on another day names it.
        let w = warned(ipma::Kind::RoughSea, (26, 5));
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::Details,
            now(),
            false,
            Some(&w),
        );
        assert_eq!(c.label, "Rough sea until Sat 06:00");
    }

    #[test]
    fn the_timeline_charts_twelve_hours_from_the_current_one() {
        let f = sample();
        let c = lisbon(&f, WeatherView::Timeline, now());
        let (i, _) = current_hour(&f, now()).unwrap();
        assert_eq!(
            c.timeline.as_deref(),
            Some(chart::timeline(&f.hourly[i..i + 12], Units::Metric).as_str())
        );
        assert_eq!(c.label, "Next 12h");
        assert_eq!(c.layout(), crate::card::Layout::Timeline);
        // The left column is the resting screen's icon and temperature.
        let rest = lisbon(&f, WeatherView::Now, now());
        assert_eq!((c.glyph, &c.value), (rest.glyph, &rest.value));
        assert!(rest.timeline.is_none());
    }

    #[test]
    fn the_timeline_near_the_end_of_the_data_charts_what_is_left() {
        let f = sample();
        let last = f.hourly.last().unwrap().time;
        let c = lisbon(&f, WeatherView::Timeline, last);
        assert_eq!(
            c.timeline.as_deref(),
            Some(chart::timeline(&f.hourly[f.hourly.len() - 1..], Units::Metric).as_str())
        );
        // Past the data entirely: the resting screen's fallback, no chart.
        let c = lisbon(&f, WeatherView::Timeline, last + Duration::hours(2));
        assert!(c.timeline.is_none());
    }

    #[test]
    fn a_warning_changes_no_other_screen() {
        let w = warned(ipma::Kind::Wind, (25, 17));
        for view in [
            WeatherView::Now,
            WeatherView::MoreDetails,
            WeatherView::Hour(2),
            WeatherView::Day(1),
        ] {
            assert_eq!(
                weather(
                    &sample(),
                    "Lisbon",
                    Units::Metric,
                    view,
                    now(),
                    false,
                    Some(&w)
                ),
                lisbon(&sample(), view, now()),
                "{view:?}"
            );
        }
    }

    #[test]
    fn weather_detail_without_todays_entry_shows_current_values_and_wind() {
        // Only tomorrow onwards: tomorrow's range must not pass for today's.
        let f = sample_days(26, 3);
        let c = lisbon(&f, WeatherView::Details, now());
        assert_eq!(c.value, "22°");
        assert_eq!(c.detail, "Wind 12 km/h · Hum 46%");
    }

    #[test]
    fn weather_details_without_current_conditions_still_differ_from_now() {
        let mut f = sample();
        f.current = None;
        let details = lisbon(&f, WeatherView::Details, now());
        assert_eq!(details.value, "28°/18°");
        assert_eq!(details.label, "Clear", "the current hour's condition");
        assert_eq!(details.detail, "Wind -- · Hum --");
        assert_ne!(details, lisbon(&f, WeatherView::Now, now()));
    }

    #[test]
    fn stale_weather_details_ignore_the_old_observation() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::Details,
            now(),
            true,
            None,
        );
        assert_eq!(c.value, "28°/18°");
        assert_eq!(c.label, "Clear", "not the old observation's feels-like");
        assert_eq!(c.detail, "Wind -- · Hum --");
        assert!(c.stale);
    }

    #[test]
    fn weather_details_without_today_or_current_use_the_current_hour() {
        let mut f = sample_days(26, 3);
        f.current = None;
        let c = lisbon(&f, WeatherView::Details, now());
        assert_eq!(c.value, "14°");
        assert_eq!(c.label, "Clear");
    }

    #[test]
    fn second_weather_details_page_shows_wind_uv_pressure_and_sunset() {
        let c = lisbon(&sample(), WeatherView::MoreDetails, now());
        assert_eq!(c.value, "UV 7");
        assert_eq!(c.accent, Some(palette::UV_HIGH));
        assert_eq!(c.label, "NW 12 · gusts 35");
        assert_eq!(c.detail, "1016 hPa · Sunset 4h48");
        assert_eq!(c.key_line(), "NW 12 · gusts 35", "a key shows the wind");
        let key = key_svg(&c);
        assert!(
            key.contains(">UV 7<") && key.contains(">NW 12 · gusts 35<"),
            "{key}"
        );
        assert!(!key.contains("hPa"), "pressure is dial-only: {key}");
        assert_ne!(c, lisbon(&sample(), WeatherView::Details, now()));
    }

    #[test]
    fn second_details_page_gives_pressure_in_inches_of_mercury_under_imperial() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Imperial,
            WeatherView::MoreDetails,
            now(),
            false,
            None,
        );
        assert_eq!(c.detail, "30.01 inHg · Sunset 4h48");
        assert_eq!(c.label, "NW 12 · gusts 35", "already in mph");
    }

    #[test]
    fn compass_points_split_at_their_boundaries() {
        assert_eq!(compass(0.0), "N");
        assert_eq!(compass(11.24), "N");
        assert_eq!(compass(11.25), "NNE");
        assert_eq!(compass(348.74), "NNW");
        assert_eq!(compass(348.75), "N");
        assert_eq!(compass(360.0), "N");
        assert_eq!(compass(90.0), "E");
        assert_eq!(compass(180.0), "S");
        assert_eq!(compass(270.0), "W");
        assert_eq!(compass(315.0), "NW");
        assert_eq!(compass(-45.0), "NW");
    }

    #[test]
    fn uv_bands_follow_the_who_boundaries() {
        for (index, colour) in [
            (0, palette::UV_LOW),
            (2, palette::UV_LOW),
            (3, palette::UV_MODERATE),
            (5, palette::UV_MODERATE),
            (6, palette::UV_HIGH),
            (7, palette::UV_HIGH),
            (8, palette::UV_VERY_HIGH),
            (10, palette::UV_VERY_HIGH),
            (11, palette::UV_EXTREME),
            (14, palette::UV_EXTREME),
        ] {
            assert_eq!(uv_colour(index), colour, "UV {index}");
        }
        let mut f = sample();
        f.current.as_mut().unwrap().extra.uv_index = Some(2.4);
        let c = lisbon(&f, WeatherView::MoreDetails, now());
        assert_eq!(
            (c.value.as_str(), c.accent),
            ("UV 2", Some(palette::UV_LOW))
        );
    }

    #[test]
    fn the_sun_line_counts_down_to_the_next_event_then_shows_a_clock() {
        let f = sample();
        assert_eq!(next_sun(&f, at(25, 19, 0)).unwrap(), "Sunset 28m");
        assert_eq!(next_sun(&f, at(25, 19, 27)).unwrap(), "Sunset 1m");
        assert_eq!(next_sun(&f, at(25, 17, 28)).unwrap(), "Sunset 2h00");
        // At sunset and after: tomorrow's sunrise, still within 12 hours.
        assert_eq!(next_sun(&f, at(25, 19, 28)).unwrap(), "Sunrise 11h58");
        assert_eq!(next_sun(&f, at(25, 20, 0)).unwrap(), "Sunrise 11h26");
        // Before dawn: today's sunrise.
        assert_eq!(next_sun(&f, at(25, 5, 0)).unwrap(), "Sunrise 2h26");
        assert_eq!(next_sun(&f, at(25, 7, 0)).unwrap(), "Sunrise 26m");
        // Twelve hours or more ahead: the clock time.
        assert_eq!(next_sun(&f, at(25, 7, 28)).unwrap(), "Sunset 19:28");
        assert_eq!(next_sun(&f, at(25, 7, 29)).unwrap(), "Sunset 11h59");
        assert_eq!(next_sun(&sample_days(25, 3), now()), None, "no sun times");
    }

    #[test]
    fn a_missing_value_shows_dashes_on_its_own_line_only() {
        let mut f = sample();
        f.current.as_mut().unwrap().extra = CurrentExtra {
            uv_index: None,
            wind_gusts: None,
            ..f.current.as_ref().unwrap().extra
        };
        let c = lisbon(&f, WeatherView::MoreDetails, now());
        assert_eq!((c.value.as_str(), c.accent), ("UV --", None));
        assert_eq!(c.label, "NW 12 · gusts --");
        assert_eq!(c.detail, "1016 hPa · Sunset 4h48");
        // The resting screen and the first page don't need the new values.
        assert_eq!(lisbon(&f, WeatherView::Now, now()).value, "22°");
        assert_eq!(lisbon(&f, WeatherView::Details, now()).label, "Feels 20°");
    }

    #[test]
    fn a_second_details_page_with_nothing_to_show_is_skipped() {
        let mut f = sample_days(25, 3); // no sun times
        f.current.as_mut().unwrap().extra = CurrentExtra::default();
        let c = lisbon(&f, WeatherView::MoreDetails, now());
        assert_eq!(c, lisbon(&f, WeatherView::Now, now()), "the resting screen");
    }

    #[test]
    fn a_stale_second_details_page_ignores_the_old_observation() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::MoreDetails,
            now(),
            true,
            None,
        );
        assert_eq!(c.value, "UV --");
        assert_eq!(c.label, "Wind --");
        assert_eq!(c.detail, "-- hPa · Sunset 4h48");
        assert!(c.stale);
    }

    #[test]
    fn a_weather_day_view_shows_that_forecast_day() {
        let f = sample();
        let c = lisbon(&f, WeatherView::Day(1), now());
        let expected = day(&f, 0, 1);
        assert_eq!(c, expected, "what a Forecast dial shows for tomorrow");
        assert_eq!(c.value, "29°/18°");
        let stale = weather(
            &f,
            "Lisbon",
            Units::Metric,
            WeatherView::Day(1),
            now(),
            true,
            None,
        );
        assert!(stale.stale);
    }

    #[test]
    fn a_weather_day_past_the_forecast_falls_back_to_now_instead_of_wrapping() {
        let f = sample(); // three days from today
        let c = lisbon(&f, WeatherView::Day(3), now());
        assert_eq!(c, lisbon(&f, WeatherView::Now, now()));
    }

    #[test]
    fn a_weather_day_past_the_end_falls_back_when_the_series_starts_before_today() {
        // Yesterday, today, tomorrow: only one day ahead is still covered.
        let f = sample_days(24, 3);
        let rest = lisbon(&f, WeatherView::Now, now());
        assert_ne!(lisbon(&f, WeatherView::Day(1), now()), rest);
        assert_eq!(lisbon(&f, WeatherView::Day(2), now()), rest);
    }

    #[test]
    fn weather_offset_scrolls_hourly_from_the_current_hour() {
        let c = lisbon(&sample(), WeatherView::Hour(2), now());
        assert_eq!(c.label, "16:00");
        assert_eq!(c.value, "16°");
        assert_eq!(c.detail, "Rain 40%");
    }

    #[test]
    fn on_the_hour_the_current_hour_is_the_one_starting_now() {
        let c = lisbon(&sample(), WeatherView::Hour(1), at(25, 15, 0));
        assert_eq!(c.label, "16:00");
    }

    #[test]
    fn weather_offset_past_the_forecast_falls_back_to_now() {
        let c = lisbon(&sample(), WeatherView::Hour(24), at(26, 23, 30));
        assert_eq!(c.value, "22°");
    }

    #[test]
    fn weather_without_current_conditions_uses_the_current_hour() {
        let mut f = sample();
        f.current = None;
        let c = lisbon(&f, WeatherView::Now, now());
        assert_eq!(c.value, "14°");
        assert_eq!(c.label, "Clear");
    }

    #[test]
    fn stale_weather_prefers_the_current_hours_forecast_and_is_marked() {
        let c = weather(
            &sample(),
            "Lisbon",
            Units::Metric,
            WeatherView::Now,
            now(),
            true,
            None,
        );
        assert_eq!(
            c.value, "14°",
            "the forecast for 14:00, not the old observation"
        );
        assert!(c.stale);
        let fresh = lisbon(&sample(), WeatherView::Now, now());
        assert!(!fresh.stale);
    }

    #[test]
    fn stale_forecast_and_air_quality_cards_are_marked() {
        let f = sample();
        assert!(
            forecast(&f, 1, ForecastView::default(), now(), true)
                .unwrap()
                .stale
        );
        assert!(air_quality(&aq(), AqiScale::Us, AirQualityPage::Index, true).stale);
        assert!(!air_quality(&aq(), AqiScale::Us, AirQualityPage::Index, false).stale);
    }

    #[test]
    fn temperatures_never_render_negative_zero() {
        assert_eq!(temp(-0.4), "0°");
        assert_eq!(temp(-0.6), "-1°");
    }

    #[test]
    fn forecast_names_today_and_tomorrow_and_dates_after() {
        let f = sample();
        assert_eq!(day(&f, 0, 0).label, "Today");
        assert_eq!(day(&f, 1, 0).label, "Tomorrow");
        assert_eq!(day(&f, 1, 0).value, "29°/18°");
        assert_eq!(day(&f, 1, 0).detail, "Rain 70%");
        assert_eq!(day(&f, 1, 1).label, "Sun 27");
    }

    #[test]
    fn a_forecast_key_shows_the_day_and_the_chance_of_rain() {
        let key = key_svg(&day(&sample(), 1, 0));
        assert!(key.contains(">Tomorrow · 70%<"), "{key}");
        assert!(key.contains(">29°/18°<"), "{key}");
        // No chance worth showing: just the day.
        let key = key_svg(&day(&sample(), 0, 0));
        assert!(key.contains(">Today<"), "{key}");
    }

    #[test]
    fn forecast_labels_come_from_the_date_not_the_list_position() {
        // The parser dropped today's entry: the first day is tomorrow.
        let f = sample_days(26, 5);
        let c = day(&f, 0, 0);
        assert_eq!(c.label, "Tomorrow");
        assert_eq!(c.value, "20°/10°");
        assert_eq!(day(&f, 1, 0).label, "Sun 27");
    }

    #[test]
    fn forecast_wraps_around_the_available_days() {
        let f = sample();
        assert_eq!(day(&f, 1, 2).label, "Today");
        // A configured day beyond the horizon wraps too, rather than panicking:
        // 6 mod 3 available days is today.
        assert_eq!(day(&f, 6, 0).label, "Today");
        assert_eq!(day(&f, 7, 0).label, "Tomorrow");
        assert_eq!(day(&f, 255, i32::MAX).label, day(&f, 0, 1).label.as_str());
    }

    #[test]
    fn forecast_detail_shows_sunrise_and_sunset() {
        let view = ForecastView { days: 0, sun: true };
        let c = forecast(&sample(), 0, view, now(), false).unwrap();
        assert_eq!(c.label, "Partly cloudy");
        assert_eq!(c.detail, "↑07:26 ↓19:28");
    }

    #[test]
    fn forecast_with_only_past_days_has_nothing_to_show() {
        let c = forecast(&sample(), 0, ForecastView::default(), at(30, 0, 0), false);
        assert!(c.is_none());
    }

    #[test]
    fn us_aqi_breakpoints() {
        for (scale, at, name) in [
            (AqiScale::Us, 50.0, "Good"),
            (AqiScale::Us, 51.0, "Moderate"),
            (AqiScale::Us, 100.0, "Moderate"),
            (AqiScale::Us, 101.0, "Unhealthy (SG)"),
            (AqiScale::Us, 150.0, "Unhealthy (SG)"),
            (AqiScale::Us, 151.0, "Unhealthy"),
            (AqiScale::Us, 200.0, "Unhealthy"),
            (AqiScale::Us, 201.0, "Very unhealthy"),
            (AqiScale::Us, 300.0, "Very unhealthy"),
            (AqiScale::Us, 301.0, "Hazardous"),
            (AqiScale::European, 20.0, "Good"),
            (AqiScale::European, 21.0, "Fair"),
            (AqiScale::European, 40.0, "Fair"),
            (AqiScale::European, 41.0, "Moderate"),
            (AqiScale::European, 60.0, "Moderate"),
            (AqiScale::European, 61.0, "Poor"),
            (AqiScale::European, 80.0, "Poor"),
            (AqiScale::European, 81.0, "Very poor"),
            (AqiScale::European, 100.0, "Very poor"),
            (AqiScale::European, 101.0, "Extremely poor"),
        ] {
            assert_eq!(aqi_category(scale, at).0, name, "{scale:?} {at}");
        }
        assert_eq!(aqi_category(AqiScale::Us, 50.0).0, "Good");
        assert_eq!(aqi_category(AqiScale::Us, 51.0).0, "Moderate");
        assert_eq!(aqi_category(AqiScale::Us, 151.0).0, "Unhealthy");
        assert_eq!(aqi_category(AqiScale::Us, 301.0).0, "Hazardous");
    }

    #[test]
    fn every_aqi_category_has_its_color() {
        use palette::*;
        for (scale, at, category) in [
            (AqiScale::Us, 50.0, ("Good", AQI_GOOD)),
            (AqiScale::Us, 100.0, ("Moderate", AQI_MODERATE)),
            (AqiScale::Us, 150.0, ("Unhealthy (SG)", AQI_POOR)),
            (AqiScale::Us, 200.0, ("Unhealthy", AQI_VERY_POOR)),
            (AqiScale::Us, 300.0, ("Very unhealthy", AQI_HAZARDOUS)),
            (AqiScale::Us, 301.0, ("Hazardous", AQI_HAZARDOUS)),
            (AqiScale::European, 20.0, ("Good", AQI_GOOD)),
            (AqiScale::European, 40.0, ("Fair", AQI_FAIR)),
            (AqiScale::European, 60.0, ("Moderate", AQI_MODERATE)),
            (AqiScale::European, 80.0, ("Poor", AQI_POOR)),
            (AqiScale::European, 100.0, ("Very poor", AQI_VERY_POOR)),
            (AqiScale::European, 101.0, ("Extremely poor", AQI_HAZARDOUS)),
        ] {
            assert_eq!(aqi_category(scale, at), category, "{scale:?} {at}");
        }
        // A NaN index matches no bound: the top category, as before.
        assert_eq!(aqi_category(AqiScale::Us, f64::NAN).0, "Hazardous");
    }

    #[test]
    fn european_aqi_breakpoints() {
        assert_eq!(aqi_category(AqiScale::European, 20.0).0, "Good");
        assert_eq!(aqi_category(AqiScale::European, 24.0).0, "Fair");
        assert_eq!(aqi_category(AqiScale::European, 101.0).0, "Extremely poor");
    }

    pub(crate) fn aq() -> AirQuality {
        AirQuality {
            us_aqi: Some(43.0),
            european_aqi: Some(24.0),
            pm2_5: Some(6.54),
            pm10: Some(10.9),
            ozone: Some(67.0),
            nitrogen_dioxide: None,
            pollen: Pollen::default(),
        }
    }

    #[test]
    fn the_pollen_page_names_the_highest_series() {
        let mut a = aq();
        a.pollen = Pollen {
            grass: Some(120.4),
            olive: Some(48.0),
            ..Pollen::default()
        };
        let c = air_quality(&a, AqiScale::Us, AirQualityPage::Pollen, false);
        assert_eq!(
            (c.value.as_str(), c.label.as_str(), c.detail.as_str()),
            ("120", "Grass pollen", "grains/m³")
        );
        assert_eq!(c.glyph, Glyph::Ring(palette::AQI_GOOD));
        assert_eq!(c.accent, None);
        let key = key_svg(&c);
        assert!(
            key.contains(">120<") && key.contains(">Grass pollen<"),
            "{key}"
        );
    }

    #[test]
    fn the_pollen_page_says_so_when_there_is_no_pollen_data() {
        let c = air_quality(&aq(), AqiScale::Us, AirQualityPage::Pollen, false);
        assert_eq!(
            (c.value.as_str(), c.label.as_str(), c.detail.as_str()),
            ("--", "Pollen", "No pollen data")
        );
    }

    #[test]
    fn air_quality_first_page_is_the_colored_index() {
        let c = air_quality(&aq(), AqiScale::Us, AirQualityPage::Index, false);
        assert_eq!(c.value, "43");
        assert_eq!(c.label, "Good");
        assert_eq!(c.accent, Some(palette::AQI_GOOD));
        assert_eq!(c.glyph, Glyph::Ring(palette::AQI_GOOD));
        let key = key_svg(&c);
        assert!(key.contains(">43<") && key.contains(">Good<"), "{key}");
        let eu = air_quality(&aq(), AqiScale::European, AirQualityPage::Index, false);
        assert_eq!((eu.value.as_str(), eu.label.as_str()), ("24", "Fair"));
    }

    #[test]
    fn air_quality_pages_through_pollutants() {
        let page = |p| air_quality(&aq(), AqiScale::Us, p, false);
        let pm25 = page(AirQualityPage::Pm25);
        assert_eq!((pm25.label.as_str(), pm25.value.as_str()), ("PM2.5", "6.5"));
        assert_eq!(page(AirQualityPage::Pm10).value, "11");
        assert_eq!(page(AirQualityPage::Ozone).label, "Ozone");
        assert_eq!(page(AirQualityPage::NitrogenDioxide).value, "--");
        assert_eq!(page(AirQualityPage::NitrogenDioxide).label, "NO₂");
        let key = key_svg(&pm25);
        assert!(key.contains(">6.5<") && key.contains(">PM2.5<"), "{key}");
    }

    #[test]
    fn missing_aqi_is_neutral_not_good() {
        let c = air_quality(
            &AirQuality::default(),
            AqiScale::Us,
            AirQualityPage::Index,
            false,
        );
        assert_eq!(c.value, "--");
        assert_eq!(c.label, "No data");
        assert_eq!(c.accent, None);
        assert_eq!(c.glyph, Glyph::Ring(palette::MUTED));
    }

    #[test]
    fn placeholder_keys_say_what_is_missing() {
        assert!(key_svg(&no_location()).contains(">Set location<"));
        assert!(key_svg(&no_data("Lisbon")).contains(">No data<"));
    }
}
