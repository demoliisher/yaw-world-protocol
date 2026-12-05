//! Reverse-geocoding responses → the one string `SportRecord.address` stores.
//!
//! Ported from `AddressText` in `app/src/main/java/gh/shizkmoon/yawworld/data/location/
//! ReverseGeocoder.kt`. The HTTP calls are not here: the request bodies, the four-second budget and
//! the Amap → Nominatim fallback order are the next layer's business (`source/`), and core sends no
//! third-party request.
//!
//! The official client has exactly one source, the Amap SDK's reverse-geocode callback
//! (`map/gaode/OooO.java:19-29`):
//!
//! ```java
//! String str = (lat > 1 && lng > 1)
//!     ? (aMapLocation.getProvince() + aMapLocation.getCity() + aMapLocation.getDistrict())
//!     : "";
//! ```
//!
//! Real device records store **one segment, the city**, so [`amap_city`] takes `city` and nothing
//! else: the three-way concatenation the SDK does does not match what the server keeps. A failed
//! lookup writes `""`. That is the official failure state, not a fallback this crate invented.
//!
//! [`cache_key`] is the one thing here with no Kotlin counterpart: the client reverse-geocodes on
//! every upload and caches nothing. It is core's own shape, written once and pinned by a test, so a
//! cached answer and a fresh one can never be keyed differently.

use serde_json::Value;

/// The three segments Amap's `regeocode` calls `province`, `city` and `district`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressParts {
    pub province: String,
    pub city: String,
    pub district: String,
}

/// The official coordinate gate, `lat > 1 && lng > 1`, applied before either source is asked.
///
/// Both sources eat the same gate, so "bad coordinate" answers `""` the same way on both paths.
pub fn usable_coordinate(latitude: f64, longitude: f64) -> bool {
    latitude > 1.0 && longitude > 1.0 && !latitude.is_nan() && !longitude.is_nan()
}

/// Amap `v3/geocode/regeo` response → its three segments, or `None` when the call failed.
///
/// `status != "1"` is the failure (an invalid key and an exhausted quota look the same, both
/// `errorCode != 0` in the SDK); a response without `regeocode.addressComponent` is a failure too.
pub fn amap_parts(root: Option<&Value>) -> Option<AddressParts> {
    let root = root?.as_object()?;
    if field(root, "status") != "1" {
        return None;
    }
    let regeocode = root.get("regeocode")?.as_object()?;
    let component = regeocode.get("addressComponent")?.as_object()?;
    Some(AddressParts {
        province: field(component, "province"),
        city: field(component, "city"),
        district: field(component, "district"),
    })
}

/// Amap response → the segment the packet stores: `city`, or `province` when Amap left `city` empty
/// (it does that for the municipalities, putting the name in `province`).
pub fn amap_city(root: Option<&Value>) -> String {
    match amap_parts(root) {
        Some(parts) if !parts.city.is_empty() => parts.city,
        Some(parts) => parts.province,
        None => String::new(),
    }
}

/// Nominatim `reverse` response → the city segment, in the same shape as [`amap_city`].
///
/// Nominatim names one administrative level with different keys depending on the place: a city can
/// be `city` or `municipality`, a county town is `county`. The first non-empty of `CITY_KEYS`
/// wins; with none of them, the first `display_name` segment; with nothing at all, `""`.
pub fn nominatim_city(root: Option<&Value>) -> String {
    let Some(root) = root.and_then(Value::as_object) else {
        return String::new();
    };
    if let Some(address) = root.get("address").and_then(Value::as_object) {
        for key in CITY_KEYS {
            let value = field(address, key);
            if !value.is_empty() {
                return value;
            }
        }
    }
    let display = field(root, "display_name");
    display.split(',').next().unwrap_or("").trim().to_string()
}

/// Nominatim's keys for the "city" level, most common first.
const CITY_KEYS: [&str; 5] = ["city", "municipality", "county", "town", "village"];

/// The cache key for a coordinate's address, or `None` when the coordinate is not usable.
///
/// Both components are rounded to three decimals, the same ~100 m cell the basemap cache uses
/// (`cache::frame_key`): two fixes in the same square share one address, which is what a name is
/// for. The separators are `-` only, so `KeyPolicy::Slug` keeps the key unchanged and it equals
/// the file stem it is stored under. There is no Kotlin caller yet (the client reverse-geocodes
/// every upload and caches nothing), so this shape is core's own, pinned by a test.
pub fn cache_key(latitude: f64, longitude: f64) -> Option<String> {
    if !usable_coordinate(latitude, longitude) {
        return None;
    }
    Some(format!(
        "geo-{}-{}",
        crate::data::cache::milli(latitude),
        crate::data::cache::milli(longitude),
    ))
}

/// Gson's `JsonObject.get(key)?.asString` behind the client's own `string()` helper: a missing key,
/// a `null` and a nested object read as the empty string, and the value is trimmed.
fn field(map: &serde_json::Map<String, Value>, key: &str) -> String {
    match map.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        amap_city, amap_parts, cache_key, nominatim_city, usable_coordinate, AddressParts,
    };
    use serde_json::Value;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("json")
    }

    #[test]
    fn amap_takes_the_city_segment() {
        let root = json(
            r#"{"status":"1","info":"OK","regeocode":{"addressComponent":
                 {"province":"广东省","city":"深圳市","district":"南山区","citycode":"0755"}}}"#,
        );
        assert_eq!(amap_city(Some(&root)), "深圳市");
    }

    #[test]
    fn amap_takes_the_city_verbatim_even_in_a_municipality() {
        // Only `city`: a municipality repeats its name in `province`, and the stored form is one
        // segment, not three.
        let root = json(
            r#"{"status":"1","regeocode":{"addressComponent":
                 {"province":"北京市","city":"北京市","district":"海淀区"}}}"#,
        );
        assert_eq!(amap_city(Some(&root)), "北京市");
    }

    #[test]
    fn amap_failure_states_become_an_empty_string() {
        assert_eq!(amap_city(None), "");
        assert_eq!(
            amap_city(Some(&json(r#"{"status":"0","info":"INVALID_USER_KEY"}"#))),
            ""
        );
        assert_eq!(amap_city(Some(&json(r#"{"status":"1"}"#))), "");
        assert_eq!(
            amap_city(Some(&json(r#"{"status":"1","regeocode":{}}"#))),
            ""
        );
        // All three segments missing: the stored string is empty, not "null".
        assert_eq!(
            amap_city(Some(&json(
                r#"{"status":"1","regeocode":{"addressComponent":{}}}"#
            ))),
            ""
        );
    }

    #[test]
    fn a_municipality_with_an_empty_city_falls_back_to_the_province() {
        let root = json(
            r#"{"status":"1","regeocode":{"addressComponent":{"province":"北京市","city":""}}}"#,
        );
        assert_eq!(amap_city(Some(&root)), "北京市");
    }

    #[test]
    fn amap_parts_carry_all_three_segments() {
        let root = json(
            r#"{"status":"1","regeocode":{"addressComponent":
                 {"province":"广东省","city":"深圳市","district":"南山区"}}}"#,
        );
        assert_eq!(
            amap_parts(Some(&root)),
            Some(AddressParts {
                province: "广东省".to_string(),
                city: "深圳市".to_string(),
                district: "南山区".to_string(),
            })
        );
        assert_eq!(amap_parts(Some(&json(r#"{"status":"0"}"#))), None);
    }

    #[test]
    fn nominatim_takes_the_city_segment() {
        let root = json(
            r#"{"display_name":"南山区, 深圳市, 广东省, 中国","address":
                 {"state":"广东省","city":"深圳市","county":"南山区","country":"中国"}}"#,
        );
        assert_eq!(nominatim_city(Some(&root)), "深圳市");
    }

    #[test]
    fn nominatim_falls_back_through_the_alternate_city_keys() {
        // A county town has no `city`, so `county` answers; a prefecture-level city is often
        // `municipality`.
        assert_eq!(
            nominatim_city(Some(&json(
                r#"{"address":{"state":"广东省","county":"英德市","town":"浛洭镇"}}"#
            ))),
            "英德市"
        );
        assert_eq!(
            nominatim_city(Some(&json(
                r#"{"address":{"province":"广东省","municipality":"深圳市","district":"南山区"}}"#
            ))),
            "深圳市"
        );
    }

    #[test]
    fn nominatim_returns_the_city_once_when_the_state_repeats_it() {
        let root = json(r#"{"address":{"state":"北京市","city":"北京市","county":"海淀区"}}"#);
        assert_eq!(nominatim_city(Some(&root)), "北京市");
    }

    #[test]
    fn nominatim_falls_back_to_the_first_display_name_segment() {
        assert_eq!(
            nominatim_city(Some(&json(
                r#"{"display_name":"南山区, 深圳市, 广东省, 中国","address":{}}"#
            ))),
            "南山区"
        );
        assert_eq!(nominatim_city(Some(&json(r#"{"address":{}}"#))), "");
        assert_eq!(nominatim_city(None), "");
    }

    #[test]
    fn the_coordinate_gate_matches_the_official_one() {
        assert!(usable_coordinate(22.479294, 113.416801));
        // The official gate is `lat > 1 && lng > 1`, so exactly 1 does not pass.
        assert!(!usable_coordinate(1.0, 113.416801));
        assert!(!usable_coordinate(22.479294, 1.0));
        assert!(!usable_coordinate(0.0, 0.0));
        assert!(!usable_coordinate(f64::NAN, 113.416801));
    }

    #[test]
    fn a_cache_key_is_a_hundred_metre_cell_and_only_for_a_usable_coordinate() {
        assert_eq!(
            cache_key(22.479294, 113.416801).as_deref(),
            Some("geo-22479-113417")
        );
        // 0.0001° away: 11 m north, so the same cell.
        assert_eq!(
            cache_key(22.479394, 113.416801),
            cache_key(22.479294, 113.416801)
        );
        // 0.002° away: two cells north.
        assert_ne!(
            cache_key(22.481294, 113.416801),
            cache_key(22.479294, 113.416801)
        );
        assert_eq!(cache_key(0.0, 0.0), None);
        assert_eq!(cache_key(1.0, 113.0), None);
    }

    #[test]
    fn a_cache_key_is_a_key_the_slug_policy_accepts() {
        let key = cache_key(22.479294, 113.416801).expect("a key");
        assert_eq!(
            crate::data::cache::KeyPolicy::Slug
                .file_name(&key)
                .as_deref(),
            Some(key.as_str())
        );
    }
}
