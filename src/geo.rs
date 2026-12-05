//! Plane geometry shared by the track generator (`track.rs`) and the run collector (`collect/`).
//!
//! The polygon test is a lat/lon ray cast, not a spherical one. At campus scale (a few kilometres)
//! the equirectangular plane and the sphere answer "is this point inside this ring" the same way
//! for every point that is not within a few metres of the boundary, and the official client's own
//! fence test (`changeInArea`) is planar as well. Both callers must give the same answer for the
//! same ring, otherwise a generated track could be "inside" while the same coordinates collected
//! from a receiver are "outside".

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
