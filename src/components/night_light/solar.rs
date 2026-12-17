use std::f64::consts::TAU;

use crate::config::SolarCoordinates;

use super::{WARM_UP_SECONDS, clock_second};

const APPARENT_HORIZON_DEGREES: f64 = -0.833;

/// Elapsed seconds since sunset, capped at the warm-up duration.
pub(super) fn night_elapsed(location: SolarCoordinates, utc: &libc::tm) -> Option<u32> {
    let year = i64::from(utc.tm_year) + 1900;
    let second = utc.tm_hour * 3600 + utc.tm_min * 60 + clock_second(utc) as i32;
    let was_night = |seconds_ago: u32| {
        let second = second - seconds_ago as i32;
        let minute = f64::from(second.rem_euclid(86_400)) / 60.0;
        if second >= 0 {
            is_below_horizon(location, year, utc.tm_yday, minute)
        } else if utc.tm_yday > 0 {
            is_below_horizon(location, year, utc.tm_yday - 1, minute)
        } else {
            let previous_year = year - 1;
            is_below_horizon(
                location,
                previous_year,
                days_in_year(previous_year) - 1,
                minute,
            )
        }
    };

    if !was_night(0) {
        return None;
    }

    // Find the most recent daylight sample, then refine that sunset to a second.
    // A bounded lookback also handles continuous darkness without a sunset.
    for before in (60..=WARM_UP_SECONDS).step_by(60) {
        if was_night(before) {
            continue;
        }
        let mut dark = before - 60;
        let mut light = before;
        while light - dark > 1 {
            let middle = (dark + light) / 2;
            if was_night(middle) {
                dark = middle;
            } else {
                light = middle;
            }
        }
        return Some(dark);
    }
    Some(WARM_UP_SECONDS)
}

fn days_in_year(year: i64) -> i32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    if leap { 366 } else { 365 }
}

fn is_below_horizon(
    location: SolarCoordinates,
    year: i64,
    day_index: i32,
    utc_minutes: f64,
) -> bool {
    // NOAA's solar position approximation works in UTC here. Comparing
    // elevation directly instead of solving for sunrise avoids polar singularities.
    // https://www.gml.noaa.gov/grad/solcalc/solareqns.PDF
    let days = f64::from(days_in_year(year));
    let phase = TAU / days * (f64::from(day_index) + utc_minutes / 1440.0 - 0.5);
    let (sin1, cos1) = phase.sin_cos();
    let (sin2, cos2) = (2.0 * phase).sin_cos();
    let (sin3, cos3) = (3.0 * phase).sin_cos();
    let equation_of_time =
        229.18 * (0.000075 + 0.001868 * cos1 - 0.032077 * sin1 - 0.014615 * cos2 - 0.040849 * sin2);
    let declination = 0.006918 - 0.399912 * cos1 + 0.070257 * sin1 - 0.006758 * cos2
        + 0.000907 * sin2
        - 0.002697 * cos3
        + 0.00148 * sin3;

    let solar_minutes =
        (utc_minutes + equation_of_time + 4.0 * location.longitude).rem_euclid(1440.0);
    let hour_angle = (solar_minutes / 4.0 - 180.0).to_radians();
    let (sin_latitude, cos_latitude) = location.latitude.to_radians().sin_cos();
    let sin_elevation =
        sin_latitude * declination.sin() + cos_latitude * declination.cos() * hour_angle.cos();
    sin_elevation < APPARENT_HORIZON_DEGREES.to_radians().sin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equatorial_warmth_switches_around_sunrise_and_sunset() {
        let equator = SolarCoordinates {
            latitude: 0.0,
            longitude: 0.0,
        };
        let night_at = |minutes| is_below_horizon(equator, 2024, 79, minutes);
        assert!(night_at(0.0));
        assert!(night_at(5.0 * 60.0));
        assert!(!night_at(7.0 * 60.0));
        assert!(!night_at(12.0 * 60.0));
        assert!(!night_at(17.0 * 60.0));
        assert!(night_at(19.0 * 60.0));
    }

    #[test]
    fn polar_day_and_night_reverse_between_hemispheres() {
        for latitude in [80.0, 90.0, -80.0, -90.0] {
            let pole = SolarCoordinates {
                latitude,
                longitude: 0.0,
            };
            for minutes in [0.0, 360.0, 720.0, 1080.0] {
                assert_eq!(is_below_horizon(pole, 2024, 172, minutes), latitude < 0.0);
                assert_eq!(is_below_horizon(pole, 2024, 355, minutes), latitude > 0.0);
            }
        }
    }

    #[test]
    fn solar_warmup_follows_sunset_across_utc_new_year() {
        let equator = SolarCoordinates {
            latitude: 0.0,
            longitude: -86.0,
        };
        let at = |year: i32, day_index: i32, hour: i32, minute: i32, second: i32| {
            let utc = libc::tm {
                tm_hour: hour,
                tm_min: minute,
                tm_sec: second,
                tm_year: year - 1900,
                tm_yday: day_index,
                tm_mon: if day_index == 0 { 0 } else { 11 },
                tm_mday: if day_index == 0 { 1 } else { 31 },
                tm_wday: if day_index == 0 { 3 } else { 2 },
                tm_isdst: 0,
                tm_gmtoff: 0,
                tm_zone: std::ptr::null(),
            };
            night_elapsed(equator, &utc)
        };

        assert_eq!(at(2024, 365, 23, 50, 17), None);
        assert_eq!(at(2024, 365, 23, 50, 18), Some(0));
        assert_eq!(at(2025, 0, 0, 5, 18), Some(900));
        assert_eq!(at(2025, 0, 0, 20, 17), Some(WARM_UP_SECONDS - 1));
        assert_eq!(at(2025, 0, 0, 20, 18), Some(WARM_UP_SECONDS));
    }

    #[test]
    fn longitude_wraps_solar_time_across_utc_midnight() {
        for longitude in [-180.0, -179.9, 179.9, 180.0] {
            let dateline = SolarCoordinates {
                latitude: 0.0,
                longitude,
            };
            assert!(!is_below_horizon(dateline, 2024, 365, 1439.0));
            assert!(!is_below_horizon(dateline, 2025, 0, 1.0));
            assert!(is_below_horizon(dateline, 2025, 0, 720.0));
        }
        let east = SolarCoordinates {
            latitude: 0.0,
            longitude: 90.0,
        };
        let west = SolarCoordinates {
            longitude: -90.0,
            ..east
        };
        assert!(!is_below_horizon(east, 2024, 60, 360.0));
        assert!(is_below_horizon(west, 2024, 60, 360.0));
    }
}
