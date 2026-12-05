//! A school's road network: GeoJSON in, roads/rings/areas out.
//!
//! The input is a school mod's `roads` segment (a FeatureCollection, GCJ-02). The document is a
//! **routing graph**, not a
//! basemap: LineStrings are road centerlines, a Polygon is either `traverse: "ring"` (a ring road
//! or the running track, boundary only) or `traverse: "area"` (a plaza, freely traversable), and a
//! Polygon with no `traverse` at all is still a ring, which is how the roundabout is written.
//! Features whose `traverse` is `fence` are skipped: the fence is the server's.
//!
//! **The document is GCJ-02 already**, so no datum transform
//! runs here. Its coordinates are GeoJSON order, `[lon, lat]`, and [`GeoPoint`] stores latitude
//! first: `point_of` is the one place the axis order is swapped, and a test feeds a known vertex
//! through the parse because a swap in the wrong place draws the campus in another hemisphere
//! without failing anything.
//!
//! `random_exclude` features are kept, flagged: they exist in the graph but the server's checkpoint
//! generator never picks them, so the map draws them differently instead of merging them in.

use serde::Serialize;
use serde_json::{Map, Value};

use super::Frame;
use crate::api::report::GeoPoint;

/// One school's road network.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoadNetwork {
    /// [`crate::data::school_key::digest_of`] of the school this document answered.
    pub digest: String,
    /// Short label for logs and diagnostics. Not shown on the map.
    pub label: String,
    /// The URL this copy came from; empty for a debug-provided document.
    #[serde(rename = "sourceUrl")]
    pub source_url: String,
    pub roads: Vec<Way>,
    pub rings: Vec<Way>,
    pub areas: Vec<Area>,
    /// Box around every vertex, the camera fallback when no fence is known.
    pub frame: Option<Frame>,
}

impl RoadNetwork {
    /// Every vertex of every feature, in feature order.
    pub fn all_points(&self) -> Vec<GeoPoint> {
        let mut points = Vec::new();
        for way in self.roads.iter().chain(self.rings.iter()) {
            points.extend_from_slice(&way.points);
        }
        for area in &self.areas {
            points.extend_from_slice(&area.points);
        }
        points
    }
}

/// A centerline, or a boundary when the feature is a ring (its first vertex is repeated).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Way {
    pub name: String,
    #[serde(serialize_with = "points")]
    pub points: Vec<GeoPoint>,
    /// `random_exclude`: in the graph, never chosen by the server's checkpoint generator.
    pub excluded: bool,
}

/// A `traverse: "area"` polygon, closed and GCJ-02.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Area {
    pub name: String,
    #[serde(serialize_with = "points")]
    pub points: Vec<GeoPoint>,
}

/// A mod's `roads` FeatureCollection → [`RoadNetwork`], or `None` when nothing drawable survives.
///
/// `digest`, `label` and `source_url` come from the manifest entry the document was fetched for;
/// they are carried through rather than parsed out of the document, which does not contain them.
/// Parse failures degrade to "no document", never to a half-loaded network: an entry with fewer
/// than two valid vertices on a line, or fewer than three on a ring, is dropped, and a document
/// that loses every feature is `None` instead of an empty-but-valid map.
pub fn parse(text: &str, digest: &str, label: &str, source_url: &str) -> Option<RoadNetwork> {
    if text.trim().is_empty() {
        return None;
    }
    let root: Value = serde_json::from_str(text).ok()?;
    let features = root.get("features")?.as_array()?;

    let mut roads: Vec<Way> = Vec::new();
    let mut rings: Vec<Way> = Vec::new();
    let mut areas: Vec<Area> = Vec::new();

    for feature in features {
        let Some(geometry) = object(feature.get("geometry")) else {
            continue;
        };
        let properties = object(feature.get("properties"))
            .cloned()
            .unwrap_or_default();

        let name = {
            let desc = prop(&properties, "desc");
            if desc.trim().is_empty() {
                prop(&properties, "name")
            } else {
                desc
            }
        };
        let excluded = properties.get("random_exclude").is_some_and(gson_boolean);
        let traverse = prop(&properties, "traverse");

        match geometry.get("type").and_then(Value::as_str) {
            Some("LineString") => {
                let Some(points) = line(geometry.get("coordinates")) else {
                    continue;
                };
                roads.push(Way {
                    name,
                    points,
                    excluded,
                });
            }
            Some("Polygon") => {
                if traverse == "fence" {
                    continue;
                }
                let Some(outer) = geometry
                    .get("coordinates")
                    .and_then(Value::as_array)
                    .and_then(|rings| rings.first())
                    .and_then(ring)
                else {
                    continue;
                };
                if traverse == "area" {
                    areas.push(Area {
                        name,
                        points: outer,
                    });
                } else {
                    rings.push(Way {
                        name,
                        points: outer,
                        excluded,
                    });
                }
            }
            _ => {}
        }
    }

    if roads.is_empty() && rings.is_empty() && areas.is_empty() {
        return None;
    }
    let network = RoadNetwork {
        digest: digest.to_string(),
        label: label.to_string(),
        source_url: source_url.to_string(),
        roads,
        rings,
        areas,
        frame: None,
    };
    let frame = Frame::of(&network.all_points());
    Some(RoadNetwork { frame, ..network })
}

/// `[[lon, lat], …]` → points, or `None` when fewer than two survive validation.
fn line(coordinates: Option<&Value>) -> Option<Vec<GeoPoint>> {
    let pairs = coordinates?.as_array()?;
    let points: Vec<GeoPoint> = pairs.iter().filter_map(point_of).collect();
    (points.len() >= 2).then_some(points)
}

/// A Polygon's first ring, closed for drawing (the document already repeats the first vertex).
fn ring(element: &Value) -> Option<Vec<GeoPoint>> {
    let mut points = line(Some(element))?;
    if points.len() < 3 {
        return None;
    }
    if points.first() != points.last() {
        let first = points[0];
        points.push(first);
    }
    Some(points)
}

/// GeoJSON `[lon, lat]` → GCJ-02 [`GeoPoint`]. The one place the axis order is swapped.
fn point_of(element: &Value) -> Option<GeoPoint> {
    let pair = element.as_array()?;
    if pair.len() < 2 {
        return None;
    }
    let longitude = number(&pair[0])?;
    let latitude = number(&pair[1])?;
    if !is_plausible(latitude, longitude) {
        return None;
    }
    Some(GeoPoint {
        latitude,
        longitude,
    })
}

/// `GeoMath.isPlausible`: finite, inside the coordinate ranges, and not the (0, 0) a broken
/// provider emits before its first fix.
fn is_plausible(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
        && !(latitude == 0.0 && longitude == 0.0)
}

/// Gson's `asDouble`, which is what the client parses coordinates with: a number, or a string that
/// parses as one. Anything else (`null`, an object, `"12px"`) is a dropped vertex.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Gson's `JsonPrimitive.asBoolean`: a real boolean, or the string `"true"` in any case.
/// `"1"` and the number `1` are **false**, because `Boolean.parseBoolean("1")` is false.
fn gson_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// A JSON object as a map, or `None` when the value is absent or not an object.
fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value?.as_object()
}

/// Gson's `object.get(key)?.takeIf { it.isJsonPrimitive }?.asString.orEmpty()`, which is how a
/// feature property is read: a missing key, a `null` and a nested object all read as the empty
/// string instead of failing the parse. Untrimmed, as in the client; the blank check on `desc` is
/// what tolerates whitespace.
fn prop(properties: &Map<String, Value>, key: &str) -> String {
    match properties.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// The client's `GeoPoint` stored in GeoJSON's own order: `[lat, lng]`, which is the order every
/// caller in this crate already uses for a coordinate pair.
fn points<S>(points: &[GeoPoint], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeSeq;
    let mut sequence = serializer.serialize_seq(Some(points.len()))?;
    for point in points {
        sequence.serialize_element(&[point.latitude, point.longitude])?;
    }
    sequence.end()
}

#[cfg(test)]
mod tests {
    use super::RoadNetwork;
    use crate::data::Frame;

    /// A synthetic campus: two roads (one excluded), a ring road and a plaza, in `[lon, lat]` order.
    const DOCUMENT: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","properties":{"desc":"Main Road"},
       "geometry":{"type":"LineString","coordinates":[[113.41233331,22.47679758],[113.4130,22.4770]]}},
      {"type":"Feature","properties":{"desc":"Campus Road - Gate","random_exclude":true},
       "geometry":{"type":"LineString","coordinates":[[113.4140,22.4780],[113.4150,22.4790]]}},
      {"type":"Feature","properties":{"desc":"Running Track","traverse":"ring"},
       "geometry":{"type":"Polygon","coordinates":[[[113.4100,22.4750],[113.4110,22.4750],[113.4110,22.4760],[113.4100,22.4750]]]}},
      {"type":"Feature","properties":{"desc":"Plaza","traverse":"area"},
       "geometry":{"type":"Polygon","coordinates":[[[113.4200,22.4800],[113.4210,22.4800],[113.4210,22.4810],[113.4200,22.4800]]]}}
    ]}"#;

    fn parsed() -> RoadNetwork {
        super::parse(
            DOCUMENT,
            "digest",
            "Demo",
            "https://example.invalid/map.geojson",
        )
        .expect("the document parses")
    }

    #[test]
    fn the_document_parses_into_roads_rings_and_areas() {
        let roads = parsed();
        assert_eq!(roads.roads.len(), 2);
        assert_eq!(roads.rings.len(), 1);
        assert_eq!(roads.areas.len(), 1);
        assert_eq!(roads.digest, "digest");
        assert_eq!(roads.label, "Demo");
        assert_eq!(roads.source_url, "https://example.invalid/map.geojson");
        assert_eq!(roads.roads[0].name, "Main Road");
        assert_eq!(roads.rings[0].name, "Running Track");
        assert_eq!(roads.areas[0].name, "Plaza");
        assert!(roads.roads.iter().all(|road| road.points.len() >= 2));
        assert!(roads.rings.iter().all(|ring| ring.points.len() >= 4));
        assert_eq!(roads.rings[0].points.first(), roads.rings[0].points.last());
        assert_eq!(roads.areas[0].points.first(), roads.areas[0].points.last());
    }

    #[test]
    fn coordinates_are_swapped_from_geojson_order_exactly_once() {
        let roads = parsed();
        let first = roads.roads[0].points[0];
        assert_eq!(first.latitude, 22.47679758);
        assert_eq!(first.longitude, 113.41233331);
        for point in roads.all_points() {
            assert!(
                (22.46..22.49).contains(&point.latitude),
                "latitude out of campus range: {point:?}"
            );
            assert!(
                (113.40..113.43).contains(&point.longitude),
                "longitude out of campus range: {point:?}"
            );
        }
    }

    #[test]
    fn gate_roads_are_marked_instead_of_merged_into_the_network() {
        let roads = parsed();
        let gates: Vec<&super::Way> = roads.roads.iter().filter(|road| road.excluded).collect();
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].name, "Campus Road - Gate");
        assert_eq!(roads.roads.iter().filter(|road| !road.excluded).count(), 1);
    }

    #[test]
    fn a_frame_covers_every_vertex() {
        let roads = parsed();
        let frame = roads.frame.expect("a frame");
        for point in roads.all_points() {
            assert!(point.latitude >= frame.south && point.latitude <= frame.north);
            assert!(point.longitude >= frame.west && point.longitude <= frame.east);
        }
        assert_eq!(
            frame,
            Frame {
                south: 22.4750,
                west: 113.4100,
                north: 22.4810,
                east: 113.4210
            }
        );
    }

    #[test]
    fn a_document_with_nothing_drawable_is_rejected_rather_than_cached() {
        assert!(super::parse("", "d", "l", "").is_none());
        assert!(super::parse("not json", "d", "l", "").is_none());
        assert!(super::parse(
            r#"{"type":"FeatureCollection","features":[]}"#,
            "d",
            "l",
            ""
        )
        .is_none());
        // A single-point LineString cannot be drawn; it must not become an empty-but-valid map.
        assert!(super::parse(
            r#"{"type":"FeatureCollection","features":[{"type":"Feature",
               "geometry":{"type":"LineString","coordinates":[[113.41,22.47]]},
               "properties":{}}]}"#,
            "d",
            "l",
            ""
        )
        .is_none());
        // ... and neither can a ring with two vertices.
        assert!(super::parse(
            r#"{"type":"FeatureCollection","features":[{"type":"Feature",
               "geometry":{"type":"Polygon","coordinates":[[[113.41,22.47],[113.42,22.47]]]},
               "properties":{"traverse":"area"}}]}"#,
            "d",
            "l",
            ""
        )
        .is_none());
    }

    #[test]
    fn a_fence_feature_is_skipped_because_the_server_owns_the_fence() {
        let network = super::parse(
            r#"{"type":"FeatureCollection","features":[
              {"type":"Feature","properties":{"desc":"Server Fence","traverse":"fence"},
               "geometry":{"type":"Polygon","coordinates":[[[113.41,22.47],[113.42,22.47],[113.42,22.48],[113.41,22.47]]]}},
              {"type":"Feature","properties":{"desc":"Road"},
               "geometry":{"type":"LineString","coordinates":[[113.41,22.47],[113.42,22.48]]}}
            ]}"#,
            "d",
            "l",
            "",
        )
        .expect("the road survives");
        assert_eq!(network.roads.len(), 1);
        assert!(network.rings.is_empty(), "the fence must not become a ring");
        assert_eq!(network.roads[0].name, "Road");
    }

    #[test]
    fn an_implausible_vertex_is_dropped_and_the_line_with_it() {
        // (0, 0) is what a broken provider emits; 0/0 in a document is a dropped vertex, and a line
        // left with one vertex has nothing to draw.
        let network = super::parse(
            r#"{"type":"FeatureCollection","features":[
              {"type":"Feature","properties":{"desc":"Broken"},
               "geometry":{"type":"LineString","coordinates":[[0,0],[113.41,22.47]]}},
              {"type":"Feature","properties":{"desc":"Kept"},
               "geometry":{"type":"LineString","coordinates":[[113.41,22.47],[113.42,22.48]]}}
            ]}"#,
            "d",
            "l",
            "",
        )
        .expect("one line survives");
        assert_eq!(network.roads.len(), 1);
        assert_eq!(network.roads[0].name, "Kept");
    }

    #[test]
    fn a_desc_that_is_blank_falls_back_to_the_name_and_a_nested_value_reads_as_empty() {
        let network = super::parse(
            r#"{"type":"FeatureCollection","features":[
              {"type":"Feature","properties":{"desc":"  ","name":"Highway"},
               "geometry":{"type":"LineString","coordinates":[[113.41,22.47],[113.42,22.48]]}},
              {"type":"Feature","properties":{"desc":{"zh":"nested"}},
               "geometry":{"type":"LineString","coordinates":[[113.43,22.47],[113.44,22.48]]}}
            ]}"#,
            "d",
            "l",
            "",
        )
        .expect("two lines");
        assert_eq!(network.roads[0].name, "Highway");
        assert_eq!(network.roads[1].name, "");
    }
}
