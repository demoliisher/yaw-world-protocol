//! Plane geometry shared by the track generator (`track.rs`), the run collector (`collect/`) and
//! every layer that names a coordinate: `GeoPoint` lives here rather than under `api/report/`
//! because the data layer (`data/`) and the session layer (`session/checkpoints`) hold points
//! without reading anything else of the packet, and a data-layer import of the protocol layer
//! would be a layering inversion.
//!
//! The polygon test is a lat/lon ray cast, not a spherical one. At campus scale (a few kilometres)
//! the equirectangular plane and the sphere answer "is this point inside this ring" the same way
//! for every point that is not within a few metres of the boundary, and the official client's own
//! fence test (`changeInArea`) is planar as well. Both callers must give the same answer for the
//! same ring, otherwise a generated track could be "inside" while the same coordinates collected
//! from a receiver are "outside".

/// A GCJ-02 coordinate, in the client's `GeoMath` / `GeoPoint` shape.
///
/// `Serialize`/`Deserialize` because it crosses the FFI as `{"latitude":..,"longitude":..}` — the
/// checkpoint tracker in `session/checkpoints.rs` takes its points this way, and these are the field
/// names the client's own `GeoPoint` writes.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GeoPoint {
    pub latitude: f64,
    pub longitude: f64,
}

const EARTH_RADIUS_METERS: f64 = 6_371_008.8;

impl GeoPoint {
    /// `GeoMath.distanceMeters`: haversine with the clamped intermediate.
    pub fn distance_meters(self, other: GeoPoint) -> f64 {
        let lat1 = self.latitude.to_radians();
        let lat2 = other.latitude.to_radians();
        let d_lat = lat2 - lat1;
        let d_lng = (other.longitude - self.longitude).to_radians();
        let h = (d_lat / 2.0).sin() * (d_lat / 2.0).sin()
            + lat1.cos() * lat2.cos() * (d_lng / 2.0).sin() * (d_lng / 2.0).sin();
        2.0 * EARTH_RADIUS_METERS * h.clamp(0.0, 1.0).sqrt().asin()
    }

    /// `GeoMath.bearingDegrees`: clockwise from north in `[0, 360)`.
    pub fn bearing_degrees(self, other: GeoPoint) -> f64 {
        let lat1 = self.latitude.to_radians();
        let lat2 = other.latitude.to_radians();
        let d_lng = (other.longitude - self.longitude).to_radians();
        let y = d_lng.sin() * lat2.cos();
        let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * d_lng.cos();
        ((y.atan2(x).to_degrees() % 360.0) + 360.0) % 360.0
    }

    /// `CoordinateTransforms.gcj02ToBd09`.
    pub fn to_bd09(self) -> GeoPoint {
        let x_pi = std::f64::consts::PI * 3000.0 / 180.0;
        let z = (self.longitude * self.longitude + self.latitude * self.latitude).sqrt()
            + 0.00002 * (self.latitude * x_pi).sin();
        let theta = self.latitude.atan2(self.longitude) + 0.000003 * (self.longitude * x_pi).cos();
        GeoPoint {
            latitude: z * theta.sin() + 0.006,
            longitude: z * theta.cos() + 0.0065,
        }
    }
}

/// Ray casting over a closed ring whose first vertex is not repeated, on the lat/lon plane.
///
/// `vertex(i)` returns the `i`-th `(lat, lon)`; an accessor instead of a slice keeps the generator's
/// `Pt` and the collector's `[f64; 2]` on one implementation without copying a ring per call.
pub fn point_in_ring(
    vertices: usize,
    vertex: impl Fn(usize) -> (f64, f64),
    lat: f64,
    lon: f64,
) -> bool {
    let mut inside = false;
    let mut j = vertices.wrapping_sub(1);
    for i in 0..vertices {
        let (a_lat, a_lon) = vertex(i);
        let (b_lat, b_lon) = vertex(j);
        if (a_lat > lat) != (b_lat > lat) {
            let x = (b_lon - a_lon) * (lat - a_lat) / (b_lat - a_lat) + a_lon;
            if lon < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::point_in_ring;

    /// A 100 m square around (30.5, 114.4): 0.0009° of latitude is ~100 m.
    const RING: [(f64, f64); 4] = [
        (30.4995, 114.3995),
        (30.4995, 114.4005),
        (30.5005, 114.4005),
        (30.5005, 114.3995),
    ];

    fn contains(lat: f64, lon: f64) -> bool {
        point_in_ring(RING.len(), |i| RING[i], lat, lon)
    }

    #[test]
    fn a_point_in_the_middle_is_inside() {
        assert!(contains(30.5, 114.4));
    }

    #[test]
    fn points_beyond_every_edge_are_outside() {
        assert!(!contains(30.5015, 114.4));
        assert!(!contains(30.4985, 114.4));
        assert!(!contains(30.5, 114.4015));
        assert!(!contains(30.5, 114.3985));
    }

    #[test]
    fn an_empty_ring_contains_nothing() {
        assert!(!point_in_ring(0, |_| (0.0, 0.0), 0.0, 0.0));
    }

    /// A concave ring: the notch between the two arms is outside even though it sits inside the
    /// bounding box, which is what separates a real ray cast from a bounding-box test.
    #[test]
    fn a_notch_in_a_concave_ring_is_outside() {
        let ring = [
            (0.0, 0.0),
            (0.0, 4.0),
            (1.0, 4.0),
            (1.0, 1.0),
            (3.0, 1.0),
            (3.0, 4.0),
            (4.0, 4.0),
            (4.0, 0.0),
        ];
        assert!(!point_in_ring(ring.len(), |i| ring[i], 2.0, 2.0));
        assert!(point_in_ring(ring.len(), |i| ring[i], 0.5, 2.0));
    }
}
