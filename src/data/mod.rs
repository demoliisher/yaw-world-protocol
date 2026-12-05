//! The data layer: the pure half of the client's `data/` package, with the keyed file cache it
//! runs on.
//!
//! Five things the Kotlin client decides in `data/` become functions here: the school-name digest
//! the manifest is keyed by (`school_key`), the GeoJSON → road network parse (`school_roads`), the
//! reverse-geocoding *responses* the upload's `address` comes from (`geocode`), the packet's
//! kilocalories (`calorie`), and the answered-body container shape (`entity`, behind
//! `campus_entity_decode`). The cache underneath them (`cache`) is the one from
//! `data/location/KeyedFileCache.kt`, byte for byte on disk.
//!
//! **The caller owns every path.** No function here creates a directory, chooses a root, or
//! remembers one: `FileCache::new` takes the root it is handed and the only directory it makes is
//! that root, on the first write. There is deliberately no `data::init(data_dir)` global: two caches
//! with different roots, bounds and key rules are live at once today (the basemap and the school
//! road network), they are constructed in different places, and a process global would make
//! `cargo test` order-dependent. Kotlin's `filesDir` stays Kotlin's.
//!
//! **No clock is read.** Where a caller needs "now" (cache freshness) it passes it, the same way
//! `collect/` takes `nowElapsedMillis` from Kotlin. A state machine with a platform clock in it
//! cannot be tested, and this layer is tested.
//!
//! **No `geojson` module, on purpose.** `data/map/GeoJsonFeatures.kt` builds MapLibre feature
//! specs: it is the drawing half of the map, and core has no drawing consumer for it. The one
//! piece of that file that core does care about, the GeoJSON `[lon, lat]` → `GeoPoint` swap, lives
//! in `school_roads::point_of`, the single place the axis order changes, exactly where the client
//! puts it, because a swap in the wrong place draws a campus in another hemisphere without
//! failing anything.
//!
//! The Kotlin classes these were ported from, and what stayed behind, are listed per module.

pub mod cache;
pub mod calorie;
pub mod entity;
pub mod geocode;
pub mod school_key;
pub mod school_roads;

use crate::api::report::GeoPoint;
use serde::Serialize;

/// A latitude/longitude box around a campus; `CampusRoads.Frame` in the client.
///
/// It is the basemap cache's key (`cache::frame_key`) and the camera fallback when no fence is
/// known, which is why the road-network parse hands one back.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Frame {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl Frame {
    /// `CampusRoads.Frame.of`: the box around every vertex, or `None` when there is none.
    pub fn of(points: &[GeoPoint]) -> Option<Frame> {
        let first = points.first()?;
        let mut frame = Frame {
            south: first.latitude,
            west: first.longitude,
            north: first.latitude,
            east: first.longitude,
        };
        for point in &points[1..] {
            frame.south = frame.south.min(point.latitude);
            frame.north = frame.north.max(point.latitude);
            frame.west = frame.west.min(point.longitude);
            frame.east = frame.east.max(point.longitude);
        }
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::{Frame, GeoPoint};

    fn point(latitude: f64, longitude: f64) -> GeoPoint {
        GeoPoint {
            latitude,
            longitude,
        }
    }

    #[test]
    fn a_frame_covers_every_vertex() {
        let points = [
            point(22.4768, 113.4123),
            point(22.4801, 113.4088),
            point(22.4740, 113.4160),
        ];
        let frame = Frame::of(&points).expect("a frame");
        assert_eq!(frame.south, 22.4740);
        assert_eq!(frame.north, 22.4801);
        assert_eq!(frame.west, 113.4088);
        assert_eq!(frame.east, 113.4160);
    }

    #[test]
    fn one_vertex_is_a_degenerate_frame_and_none_is_none() {
        let frame = Frame::of(&[point(22.4768, 113.4123)]).expect("a frame");
        assert_eq!(frame.south, frame.north);
        assert_eq!(frame.west, frame.east);
        assert!(Frame::of(&[]).is_none());
    }
}
