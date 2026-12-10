// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Where a city's sun stands, for the colours of its face and card.

use std::f64::consts::PI;

const RADIANS: f64 = PI / 180.0;
const NIGHT_BELOW: f64 = -12.0;
const DAY_ABOVE: f64 = 6.0;

/// The sun's height above the horizon at a place and moment, in degrees:
/// negative below it. NOAA's low-precision formulas, within a few tenths
/// of a degree, which is plenty for the colour of a sky.
pub fn solar_elevation(latitude: f64, longitude: f64, utc_milliseconds: i64) -> f64 {
    // Julian centuries since J2000.0.
    let julian_day = utc_milliseconds as f64 / 86400000.0 + 2440587.5;
    let t = (julian_day - 2451545.0) / 36525.0;

    let mean_longitude = (280.46646 + t * (36000.76983 + t * 0.0003032)) % 360.0;
    let mean_anomaly = 357.52911 + t * (35999.05029 - 0.0001537 * t);
    let eccentricity = 0.016708634 - t * (0.000042037 + 0.0000001267 * t);
    let m = mean_anomaly * RADIANS;
    let center = m.sin() * (1.914602 - t * (0.004817 + 0.000014 * t))
        + (2.0 * m).sin() * (0.019993 - 0.000101 * t)
        + (3.0 * m).sin() * 0.000289;
    let omega = 125.04 - 1934.136 * t;
    let apparent_longitude = mean_longitude + center - 0.00569 - 0.00478 * (omega * RADIANS).sin();
    let obliquity = 23.0
        + (26.0 + (21.448 - t * (46.815 + t * (0.00059 - t * 0.001813))) / 60.0) / 60.0
        + 0.00256 * (omega * RADIANS).cos();
    let declination = ((obliquity * RADIANS).sin() * (apparent_longitude * RADIANS).sin()).asin();

    let y = (obliquity * RADIANS / 2.0).tan().powf(2.0);
    let l0 = mean_longitude * RADIANS;
    let equation_of_time = 4.0 / RADIANS
        * (y * (2.0 * l0).sin() - 2.0 * eccentricity * m.sin() + 4.0 * eccentricity * y * m.sin() * (2.0 * l0).cos()
            - 0.5 * y * y * (4.0 * l0).sin()
            - 1.25 * eccentricity * eccentricity * (2.0 * m).sin());

    let minutes_of_day = ((utc_milliseconds as f64 / 60000.0) % 1440.0 + 1440.0) % 1440.0;
    let solar_time = minutes_of_day + equation_of_time + 4.0 * longitude;
    let hour_angle = (solar_time / 4.0 - 180.0) * RADIANS;
    let phi = latitude * RADIANS;
    let cos_zenith = phi.sin() * declination.sin() + phi.cos() * declination.cos() * hour_angle.cos();
    90.0 - cos_zenith.clamp(-1.0, 1.0).acos() / RADIANS
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SkyPhase {
    Night,
    Dawn,
    #[default]
    Day,
    Dusk,
}

/// Where a city's sky stands: the phase, and how much daylight there is,
/// from 0 below -12 degrees (nautical dusk over) to 1 above +6, eased in
/// between, so faces and cards blend from night to day without steps.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Sky {
    pub phase: SkyPhase,
    pub daylight: f64,
    /// Within dawn or dusk, from 0 to 1; the warm glow peaks at sunrise and
    /// sunset, at the middle.
    pub twilight: f64,
    pub elevation: f64,
}

impl Default for Sky {
    fn default() -> Self {
        Sky { phase: SkyPhase::Day, daylight: 1.0, twilight: 0.0, elevation: 90.0 }
    }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn from_elevation(elevation: f64, rising: bool) -> Sky {
    let mut sky = Sky { elevation, daylight: smoothstep(NIGHT_BELOW, DAY_ABOVE, elevation), ..Sky::default() };
    if elevation <= NIGHT_BELOW {
        sky.phase = SkyPhase::Night;
    } else if elevation >= DAY_ABOVE {
        sky.phase = SkyPhase::Day;
    } else {
        sky.phase = if rising { SkyPhase::Dawn } else { SkyPhase::Dusk };
        sky.twilight = (elevation - NIGHT_BELOW) / (DAY_ABOVE - NIGHT_BELOW);
    }
    sky
}

impl Sky {
    /// Morning or evening is told by whether the sun is rising, from its
    /// height a few minutes later.
    pub fn at(latitude: f64, longitude: f64, utc_milliseconds: i64) -> Sky {
        let elevation = solar_elevation(latitude, longitude, utc_milliseconds);
        let later = solar_elevation(latitude, longitude, utc_milliseconds + 10 * 60000);
        from_elevation(elevation, later > elevation)
    }

    /// Without a place: day from 6:00 to 17:59 by the wall clock there, with
    /// an hour of dawn and dusk on either side.
    pub fn from_hour(hour: i32, minute: i32) -> Sky {
        // A sun that rises at 6:00 and sets at 18:00, 18 degrees of
        // twilight an hour.
        let hours = hour as f64 + minute as f64 / 60.0;
        let from_noon = (hours - 12.0).abs();
        from_elevation(6.0 + (6.0 - from_noon) * 18.0, hours < 12.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-06-21 00:00:00 UTC, near the June solstice.
    const JUNE_21: i64 = 1782000000000;
    const NOVEMBER_20: i64 = 1795132800000;

    fn at(day_start: i64, hours: f64) -> i64 {
        day_start + (hours * 3600000.0) as i64
    }

    // Sky.SolarElevationAtNoonAndMidnight
    #[test]
    fn solar_elevation_at_noon_and_midnight() {
        assert!((solar_elevation(0.0, 0.0, at(JUNE_21, 12.0)) - 66.5).abs() <= 0.6);
        assert!((solar_elevation(23.44, 0.0, at(JUNE_21, 12.0)) - 90.0).abs() <= 0.6);
        assert!(solar_elevation(89.0, 0.0, at(JUNE_21, 0.0)) > 20.0);
        assert!(solar_elevation(-89.0, 0.0, at(JUNE_21, 12.0)) < -20.0);
    }

    // Sky.PhasesOverADayInSingapore
    #[test]
    fn phases_over_a_day_in_singapore() {
        let (latitude, longitude) = (1.283, 103.85);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 4.0)).phase, SkyPhase::Day);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 4.0)).daylight, 1.0);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 11.0)).phase, SkyPhase::Dusk);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 16.0)).phase, SkyPhase::Night);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 16.0)).daylight, 0.0);
        assert_eq!(Sky::at(latitude, longitude, at(NOVEMBER_20, 22.8)).phase, SkyPhase::Dawn);
        let dusk = Sky::at(latitude, longitude, at(NOVEMBER_20, 11.0));
        assert!(dusk.daylight > 0.0 && dusk.daylight < 1.0);
        assert!(dusk.twilight > 0.0 && dusk.twilight < 1.0);
    }

    // Sky.DaylightChangesSmoothly
    #[test]
    fn daylight_changes_smoothly() {
        let mut previous = Sky::at(51.5, 0.0, at(NOVEMBER_20, 12.0)).daylight;
        for minute in 1..8 * 60 {
            let daylight = Sky::at(51.5, 0.0, at(NOVEMBER_20, 12.0 + minute as f64 / 60.0)).daylight;
            assert!(daylight <= previous + 1e-9);
            assert!(previous - daylight < 0.02);
            previous = daylight;
        }
        assert_eq!(previous, 0.0);
    }

    // Sky.FromHour
    #[test]
    fn from_hour() {
        assert_eq!(Sky::from_hour(3, 0).phase, SkyPhase::Night);
        assert_eq!(Sky::from_hour(5, 30).phase, SkyPhase::Dawn);
        assert_eq!(Sky::from_hour(12, 0).phase, SkyPhase::Day);
        assert_eq!(Sky::from_hour(18, 30).phase, SkyPhase::Dusk);
        assert_eq!(Sky::from_hour(23, 0).phase, SkyPhase::Night);
    }
}
