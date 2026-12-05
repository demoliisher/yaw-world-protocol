//! The official point filter: `SportJniUtils.isValidPoint` as a weighted score.
//!
//! Ported from the client's `TrackPointScore.kt` (arm64 `libswsport.so` `0x10e84`), which the
//! collector replaces. The official client adds four dimensions and keeps a fix only when the total
//! is **strictly greater** than 65:
//!
//! | dimension | official source | value → points |
//! | --- | --- | --- |
//! | satellites `count` | `AMapLocation.getSatellites()` | `<3 / 3–4 / 5–7 / 8–14 / >=15` → `0 / 5 / 15 / 25 / 30` |
//! | GPS grade `bdG` | `AMapLocation.getGpsAccuracyStatus()` | `1 / 2 / other` → `30 / 20 / 15` |
//! | accuracy `radius` | `AMapLocation.getAccuracy()` (m) | `<10 / [10,50) / [50,100) / >=100` → `30 / 20 / 10 / 0` |
//! | speed `bdS` | `AMapLocation.getSpeed()` (m/s) | `>0` → `10`, else `0` |
//!
//! Three of the four are observable on Android: satellites from `GnssStatus.usedInFix`, accuracy
//! from `Location.getAccuracy()`, speed from `Location.getSpeed()`. `bdG` is not — the dex only
//! ever calls its setter, and no platform API grades GPS quality — so it is pinned to the lowest
//! band (15, the official `other` branch) instead of being derived from accuracy, which would count
//! accuracy twice and invent a grade. The consequence is one-directional: the same three real
//! dimensions can only ever score at or below the official total, so this gate can reject a fix the
//! official one would keep, never the reverse.
//!
//! Two hard conditions sit outside the score and are applied by the collector in order: the fix
//! must be `provider == "gps"` (`locationType == 1` approximation) and its coordinates must differ
//! from the last accepted point.
//!
//! Two known risks, not bugs:
//!
//! 1. `satellites == 0` lands in the `<3` band for 0 points. A cold start, a device without GNSS or
//!    a network-only fix therefore tops out at `0 + 15 + 30 + 10 = 55` and is rejected (row `-1`)
//!    even when it is accurate and moving. "Unknown scores worst" is the rule; the official client
//!    has the same hole when its location SDK reports no satellite count.
//! 2. `speed == NaN` scores 0 (`NaN > 0` is false). Do not special-case it to 10.

/// The official `cmp w8, 0x41` + `cset hi`: a fix is kept only when the total is **above** 65.
pub const ACCEPT_THRESHOLD: i32 = 65;

/// The `bdG` dimension's fixed score: the official `other` (neither GOOD=1 nor BAD=2) band, the
/// only honest value this client can supply. See the module doc.
pub const GPS_STATUS_POINTS: i32 = 15;

/// The provider string Android gives a GNSS fix; the `locationType == 1` approximation.
pub const GPS_PROVIDER: &str = "gps";

/// `AMapLocation.getLocationType()`: 1 = GPS, 4 = network, 5 = offline cache.
pub const LOCATION_TYPE_GPS: i32 = 1;
pub const LOCATION_TYPE_NETWORK: i32 = 4;
pub const LOCATION_TYPE_CACHE: i32 = 5;

/// `0x10e88`: `satellites < 3` → 0; `<5` → 5; `<8` → 15; `<15` → 25; else 30.
pub fn satellite_points(satellites: i32) -> i32 {
    match satellites {
        i32::MIN..=2 => 0,
        3..=4 => 5,
        5..=7 => 15,
        8..=14 => 25,
        _ => 30,
    }
}

/// The float branches from `0x10f18`: `< 10` → 30; `[10, 50)` → 20; `[50, 100)` → 10; `>= 100` →
/// 0. `None` is a fix the platform did not measure, and a `NaN` compares false against every bound
/// in the dex too, so it lands in the same 0 band. Do not fold it into 20 or 30.
pub fn accuracy_points(accuracy_meters: Option<f32>) -> i32 {
    match accuracy_meters {
        Some(value) if value < 10.0 => 30,
        Some(value) if value < 50.0 => 20,
        Some(value) if value < 100.0 => 10,
        _ => 0,
    }
}

/// `0x10fcc`: `speed > 0` → 10, else 0. `0.0`, negatives and `NaN` all score 0.
pub fn speed_points(speed_meters_per_second: f32) -> i32 {
    if speed_meters_per_second > 0.0 {
        10
    } else {
        0
    }
}

/// The three observable dimensions plus the `bdG` floor.
pub fn score(satellites: i32, accuracy_meters: Option<f32>, speed_meters_per_second: f32) -> i32 {
    satellite_points(satellites)
        + GPS_STATUS_POINTS
        + accuracy_points(accuracy_meters)
        + speed_points(speed_meters_per_second)
}

pub fn accepts(score: i32) -> bool {
    score > ACCEPT_THRESHOLD
}

/// `locationType == 1` approximation: only a provider named `"gps"` is a GPS fix.
pub fn is_gps(provider: &str) -> bool {
    provider == GPS_PROVIDER
}

/// `AMapLocation.getLocationType()` for a platform provider name: GNSS → 1, network → 4, anything
/// else (passive, fused, an empty string from a restored row) → 5.
///
/// This is the collector's own mapping, not a reconstruction of the official one: the official
/// value comes from its location SDK's own verdict and cannot be re-derived from a provider name.
/// It only ever shows up on rows the score already rejected, because `is_gps` refuses every
/// provider but `"gps"`, which is why a coarse mapping is enough to keep the column honest.
pub fn location_type_of(provider: &str) -> i32 {
    match provider {
        GPS_PROVIDER => LOCATION_TYPE_GPS,
        "network" => LOCATION_TYPE_NETWORK,
        _ => LOCATION_TYPE_CACHE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satellite_bands_match_the_native_branches() {
        assert_eq!(satellite_points(0), 0);
        assert_eq!(satellite_points(2), 0);
        assert_eq!(satellite_points(3), 5);
        assert_eq!(satellite_points(4), 5);
        assert_eq!(satellite_points(5), 15);
        assert_eq!(satellite_points(7), 15);
        assert_eq!(satellite_points(8), 25);
        assert_eq!(satellite_points(14), 25);
        assert_eq!(satellite_points(15), 30);
        assert_eq!(satellite_points(48), 30);
    }

    #[test]
    fn accuracy_bands_match_the_native_branches() {
        assert_eq!(accuracy_points(Some(0.0)), 30);
        assert_eq!(accuracy_points(Some(9.99)), 30);
        assert_eq!(accuracy_points(Some(10.0)), 20);
        assert_eq!(accuracy_points(Some(49.9)), 20);
        assert_eq!(accuracy_points(Some(50.0)), 10);
        assert_eq!(accuracy_points(Some(99.9)), 10);
        assert_eq!(accuracy_points(Some(100.0)), 0);
        assert_eq!(accuracy_points(Some(260.45)), 0);
        assert_eq!(accuracy_points(Some(f32::NAN)), 0);
        assert_eq!(accuracy_points(None), 0);
    }

    #[test]
    fn speed_scores_only_when_it_is_positive() {
        assert_eq!(speed_points(0.0), 0);
        assert_eq!(speed_points(-1.5), 0);
        assert_eq!(speed_points(f32::NAN), 0);
        assert_eq!(speed_points(0.01), 10);
    }

    /// The gate is strict: 65 itself is refused (`cset hi` on `> 0x41`).
    #[test]
    fn the_threshold_is_exclusive() {
        assert!(!accepts(65));
        assert!(accepts(66));
        // A perfect three-dimensional fix is 30 + 15 + 30 + 10.
        assert_eq!(score(30, Some(1.0), 3.0), 85);
        // The "no satellites" ceiling the module doc warns about.
        assert_eq!(score(0, Some(1.0), 3.0), 55);
        assert!(!accepts(score(0, Some(1.0), 3.0)));
    }

    #[test]
    fn only_the_gps_provider_is_a_gps_fix() {
        assert!(is_gps("gps"));
        assert!(!is_gps("network"));
        assert!(!is_gps("passive"));
        assert!(!is_gps(""));
    }

    #[test]
    fn the_location_type_mapping_covers_the_three_official_values() {
        assert_eq!(location_type_of("gps"), LOCATION_TYPE_GPS);
        assert_eq!(location_type_of("network"), LOCATION_TYPE_NETWORK);
        assert_eq!(location_type_of("passive"), LOCATION_TYPE_CACHE);
        assert_eq!(location_type_of(""), LOCATION_TYPE_CACHE);
    }
}
