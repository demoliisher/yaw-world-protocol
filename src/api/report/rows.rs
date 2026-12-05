//! Track rows: one `MyLocation` JSON object per sample, plus the per-point series the analysis
//! tables read back from those rows.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/run/upload/RunReportBuilder.kt`
//! (`rowsOf`, `measuredHops`, `rowPaceMinutesPerKm`, `dexRound2`, `bdAOf`) and
//! `.../track/RowSeries.kt` (`SegmentClock`, `RowPoint`, `pointsOf`).
//!
//! Row shape follows the official recordings: keys in dictionary order, `id` counted from 1,
//! `stepDistance` `0.0` on almost every row, `bdG` `1` on a graded GPS fix, `0` on a GPS fix too weak
//! to grade and `-1` on a network fallback, `locType` `1` for GPS and `4`/`5` for a fallback fix the
//! gate rejected, and `state` a phase counter that only ever steps 1 → 2 → 3.

use serde::Deserialize;

use super::json::{JObj, JVal};
use super::{
    bd_a_of, dex_round2, format_gain_time, row_avg_speed_meters_per_second,
    row_pace_minutes_per_km, ReportInput, BDG_NO_GRADE, BDG_UNKNOWN, COORD_TYPE_GCJ,
    GPS_ACCURACY_GOOD, LOCATION_TYPE_GPS, MAX_HOP_METERS, MIN_ANALYSIS_SEGMENT_SECONDS,
    MIN_HOP_PACE_MINUTES_PER_KM, RADIUS_UNKNOWN, TYPE_FINISH, TYPE_REJECTED, TYPE_START,
    TYPE_TOO_FAST, TYPE_VALID, WEAK_FIX_SATELLITES,
};

fn location_type_gps() -> i32 {
    LOCATION_TYPE_GPS
}

fn one() -> i32 {
    1
}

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

/// One accepted GPS fix: `TrackSample` in `app/.../data/run/track/TrackSample.kt`; only the
/// fields the packet reads.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSample {
    pub lat: f64,
    pub lng: f64,
    pub timestamp_millis: i64,
    #[serde(default)]
    pub accuracy_meters: Option<f32>,
    #[serde(default)]
    pub altitude_meters: Option<f64>,
    #[serde(default)]
    pub satellites: i32,
    #[serde(default)]
    pub row_type: i32,
    #[serde(default)]
    pub starts_new_segment: bool,
    /// `AMapLocation.getLocationType()`: `1` for a GPS fix, `4`/`5` for the network and cached
    /// fixes the official gate rejects but still archives. A fallback fix is the one row kind whose
    /// coordinates are the six-decimal ones the location SDK hands out.
    #[serde(default = "location_type_gps")]
    pub loc_type: i32,
    /// `MyLocation.state`, copied from the row the recorder archived. Real recordings only ever
    /// step `1` → `2` → `3` and never back, so this is a phase counter, not a per-fix verdict.
    #[serde(default = "one")]
    pub row_state: i32,
    /// `MyLocation.stepDistance`: the receiver's step distance at this fix. `0.0` on 22 of the 24
    /// real recordings; on two of them it latched to one value for the rest of the run
    /// (`99.94087409973136` on 71 rows, `8.97610263824463` on 705 rows), so the row repeats
    /// whatever the sample carries instead of writing a constant.
    #[serde(default)]
    pub step_distance: f64,
}

impl ReportSample {
    pub fn point(&self) -> GeoPoint {
        GeoPoint {
            latitude: self.lat,
            longitude: self.lng,
        }
    }

    /// `TrackSample.accuracyMeters` is `Float.NaN` when Android reports nothing.
    fn accuracy(&self) -> f32 {
        self.accuracy_meters.unwrap_or(f32::NAN)
    }

    fn starts_new_segment(&self) -> bool {
        self.starts_new_segment
    }

    /// `AMapLocation.getGpsAccuracyStatus()`: a GPS fix reports a grade, a network fallback does
    /// not and stores `-1`.
    ///
    /// A GPS fix too weak to grade (fewer than four satellites) stores `0` instead: the real 0 rows
    /// are all rejected fixes with two or three satellites, and every GPS row above that carries 1.
    fn gps_status(&self) -> i32 {
        if self.loc_type != LOCATION_TYPE_GPS {
            BDG_UNKNOWN
        } else if self.satellites < WEAK_FIX_SATELLITES {
            BDG_NO_GRADE
        } else {
            GPS_ACCURACY_GOOD
        }
    }

    /// A fallback fix keeps only the six decimals the location SDK returns.
    fn stored_point(&self, value: f64) -> f64 {
        if self.loc_type == LOCATION_TYPE_GPS {
            value
        } else {
            round_to_places(value, 6)
        }
    }
}

/// One row's worth of the numbers the analysis tables segment on. Read back from the built rows,
/// never recomputed, so `segment_json` and `laps_json` cannot disagree with `run_data`.
#[derive(Debug, Clone, PartialEq)]
pub struct RowPoint {
    pub index: usize,
    pub timestamp_millis: i64,
    pub total_time: i64,
    pub total_dis: f64,
    pub queue_num: i32,
    pub altitude_meters: f64,
}

/// `SegmentClock`: the official `queueNum` state machine. The row that crosses the interval keeps
/// the **old** number; the counter advances after that row is written.
pub struct SegmentClock {
    interval_seconds: i32,
    last_anchor_seconds: i64,
    queue_num: i32,
}

impl SegmentClock {
    pub fn new(interval_seconds: i32) -> Self {
        SegmentClock {
            interval_seconds,
            last_anchor_seconds: 0,
            queue_num: 0,
        }
    }

    pub fn next(&mut self, running_seconds: i64) -> i32 {
        if self.interval_seconds < MIN_ANALYSIS_SEGMENT_SECONDS {
            return 0;
        }
        let current = self.queue_num;
        if running_seconds - self.last_anchor_seconds >= self.interval_seconds as i64 {
            self.last_anchor_seconds = running_seconds;
            self.queue_num += 1;
        }
        current
    }
}

/// The two series a row build produces: the JSON rows and their read-back points.
pub struct Rows {
    pub rows: Vec<JObj>,
    pub points: Vec<RowPoint>,
}

/// `RunReportBuilder.rowsOf`. `duration` is the run clock in seconds, not the wall-clock span.
pub fn rows_of(input: &ReportInput, duration: i64) -> Rows {
    let samples = &input.samples;
    if samples.is_empty() {
        return Rows {
            rows: Vec::new(),
            points: Vec::new(),
        };
    }

    let mut clock = SegmentClock::new(input.time_interval_seconds);
    let (steps, hops) = measured_hops(samples);
    let path_length: f64 = steps.iter().sum();
    let first_ts = samples[0].timestamp_millis;
    let ts_span = (samples[samples.len() - 1].timestamp_millis - first_ts).max(0);
    let last_index = samples.len() - 1;
    let last_accepted_index = samples.iter().rposition(|s| s.row_type != TYPE_REJECTED);
    let derived_row_types = derived_row_types(
        samples,
        &steps,
        path_length,
        last_accepted_index,
        last_index,
    );

    let mut distance_so_far = 0.0;
    let mut rows = Vec::with_capacity(samples.len());
    for index in 0..samples.len() {
        let sample = &samples[index];
        let previous = if index == 0 {
            None
        } else {
            Some(&samples[index - 1])
        };
        distance_so_far += steps[index];
        let elapsed = (sample.timestamp_millis - first_ts).max(0);
        let last = index == last_index;

        let distance_share = if last {
            1.0
        } else if path_length > 0.0 {
            (distance_so_far / path_length).clamp(0.0, 1.0)
        } else if samples.len() > 1 {
            index as f64 / (samples.len() - 1) as f64
        } else {
            0.0
        };
        let time_share = if last {
            1.0
        } else if ts_span > 0 {
            elapsed as f64 / ts_span as f64
        } else if samples.len() > 1 {
            index as f64 / (samples.len() - 1) as f64
        } else {
            0.0
        };
        let total_time = if index == 0 {
            0
        } else {
            math_round_long(duration as f64 * time_share)
        };
        let total_dis = if index == 0 {
            0.0
        } else {
            input.distance_meters * distance_share
        };

        // A resume point re-opens the baseline: the wall-clock gap across the pause is not a
        // segment duration, and the official resume branch writes the row's 0 defaults.
        let segment_boundary = index > 0 && sample.starts_new_segment();
        let segment_milliseconds = match previous {
            None => 0,
            Some(_) if segment_boundary => 0,
            Some(prev) => (sample.timestamp_millis - prev.timestamp_millis).max(0),
        };
        // Type 7 rows still carry the real hop pace; only the distance accumulator is dropped.
        let pace_meters = if derived_row_types[index] == TYPE_TOO_FAST {
            hops[index]
        } else {
            steps[index]
        };
        let segment_pace = if index == 0 || segment_boundary {
            0.0
        } else {
            row_pace_minutes_per_km(pace_meters, segment_milliseconds)
        };
        let segment_speed = if index == 0 {
            0.0
        } else {
            dex_round2(segment_pace)
        };
        let average_speed = if index == 0 {
            0.0
        } else {
            dex_round2(row_avg_speed_meters_per_second(segment_pace))
        };
        let queue_num = clock.next(total_time);
        let bd_a = bd_a_of(sample);
        let bd_d = match previous {
            None => 0.0f32,
            Some(prev) => prev.point().bearing_degrees(sample.point()) as f32,
        };
        let bd_s = if previous.is_none() || segment_boundary || segment_milliseconds <= 0 {
            0.0f32
        } else {
            (pace_meters * 1000.0 / segment_milliseconds as f64) as f32
        };
        let accuracy = sample.accuracy();
        let radius = if accuracy.is_nan() {
            RADIUS_UNKNOWN
        } else {
            accuracy
        };
        let row_type = if index == 0 {
            TYPE_START
        } else if Some(index) == last_accepted_index {
            TYPE_FINISH
        } else {
            derived_row_types[index]
        };

        let mut row = JObj::new();
        row.put("avgSpeed", JVal::F64(average_speed))
            .put("bdA", JVal::F64(bd_a))
            .put("bdD", JVal::F32(bd_d))
            .put("bdG", JVal::Int(sample.gps_status() as i64))
            .put("bdS", JVal::F32(bd_s))
            .put("coorType", JVal::Str(COORD_TYPE_GCJ.to_string()))
            .put("count", JVal::Int(sample.satellites as i64))
            .put("dtr", JVal::F64(0.0))
            .put("flag", JVal::Int(input.flag_millis()))
            .put("gLat", JVal::F64(sample.stored_point(sample.lat)))
            .put("gLng", JVal::F64(sample.stored_point(sample.lng)))
            .put(
                "gainTime",
                JVal::Str(format_gain_time(sample.timestamp_millis)),
            )
            .put("id", JVal::Int(index as i64 + 1))
            .put("lat", JVal::F64(-1.0))
            .put("lng", JVal::F64(-1.0))
            .put("locType", JVal::Int(sample.loc_type as i64))
            .put("locationId", JVal::Str(String::new()))
            .put("queueNum", JVal::Int(queue_num as i64))
            .put("radius", JVal::F32(radius))
            .put("speed", JVal::F64(segment_speed))
            .put("state", JVal::Int(sample.row_state as i64))
            .put("stepDistance", JVal::F64(sample.step_distance))
            .put("totalDis", JVal::F64(total_dis))
            .put("totalTime", JVal::Int(total_time))
            .put("type", JVal::Int(row_type as i64))
            .put("validDis", JVal::F64(total_dis))
            .put("validTime", JVal::Int(total_time));
        rows.push(row);
    }

    let points = rows
        .iter()
        .enumerate()
        .map(|(index, row)| RowPoint {
            index,
            timestamp_millis: samples[index].timestamp_millis,
            total_time: row.int("totalTime"),
            total_dis: row.float("totalDis"),
            queue_num: row.int("queueNum") as i32,
            altitude_meters: bd_a_of(&samples[index]),
        })
        .collect();
    Rows { rows, points }
}

/// `Math.round(double)` — `floor(x + 0.5)`, i.e. half up, not half away from zero.
fn math_round_long(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// Row types archived at record time, back-filled for rows that predate the pace gate.
///
/// A rejected row (`-1`) never becomes the baseline; a resume row (`8`) returns from the official
/// resume branch before the pace gate and therefore stays `8` even when its hop counts nothing.
fn derived_row_types(
    samples: &[ReportSample],
    steps: &[f64],
    path_length: f64,
    last_accepted_index: Option<usize>,
    last_index: usize,
) -> Vec<i32> {
    samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            if sample.row_type == TYPE_VALID
                && !sample.starts_new_segment()
                && index != 0
                && index != last_index
                && Some(index) != last_accepted_index
                && path_length > 0.0
                && steps[index] == 0.0
            {
                TYPE_TOO_FAST
            } else {
                sample.row_type
            }
        })
        .collect()
}

/// `countedStepsMeters` / `rawHopsMeters` in one pass: the metres each hop contributes to
/// `totalDis`, and the raw hop the row-level pace columns use.
fn measured_hops(samples: &[ReportSample]) -> (Vec<f64>, Vec<f64>) {
    let mut steps = vec![0.0; samples.len()];
    let mut hops = vec![0.0; samples.len()];
    let mut last_accepted: Option<&ReportSample> = None;
    for (index, sample) in samples.iter().enumerate() {
        // A rejected point contributes no distance and never becomes the baseline, index 0
        // included.
        if sample.row_type == TYPE_REJECTED {
            continue;
        }
        if let Some(from) = last_accepted {
            let elapsed = (sample.timestamp_millis - from.timestamp_millis).max(0);
            hops[index] = from.point().distance_meters(sample.point());
            steps[index] = if sample.starts_new_segment() {
                0.0
            } else {
                hop_distance_meters(from, sample, elapsed)
            };
        }
        last_accepted = Some(sample);
    }
    (steps, hops)
}

/// `TrackMath.countsTowardDistance`: a hop over `MAX_HOP_METERS`, a zero/negative gap or an
/// impossible pace counts nothing. Shared with the run collector (`collect::Collector::fix`), so
/// the distance a runner is shown and the distance the packet recomputes cannot disagree.
pub(crate) fn counts_toward_distance(
    previous: &ReportSample,
    current: &ReportSample,
    elapsed_millis: i64,
) -> bool {
    if elapsed_millis <= 0 {
        return false;
    }
    let hop = previous.point().distance_meters(current.point());
    if hop > MAX_HOP_METERS {
        return false;
    }
    row_pace_minutes_per_km(hop, elapsed_millis) >= MIN_HOP_PACE_MINUTES_PER_KM
}

pub(crate) fn hop_distance_meters(
    previous: &ReportSample,
    current: &ReportSample,
    elapsed_millis: i64,
) -> f64 {
    if counts_toward_distance(previous, current, elapsed_millis) {
        previous.point().distance_meters(current.point())
    } else {
        0.0
    }
}

/// `float`/`double` rounded to `places` decimals, the way the location SDK hands a coordinate over:
/// `Math.round(value * 10^places) / 10^places`.
fn round_to_places(value: f64, places: u32) -> f64 {
    let scale = 10f64.powi(places as i32);
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(lat: f64, lng: f64, timestamp: i64, row_type: i32) -> ReportSample {
        ReportSample {
            lat,
            lng,
            timestamp_millis: timestamp,
            accuracy_meters: Some(8.0),
            altitude_meters: Some(10.0),
            satellites: 12,
            row_type,
            starts_new_segment: false,
            loc_type: LOCATION_TYPE_GPS,
            row_state: 1,
            step_distance: 0.0,
        }
    }

    #[test]
    fn haversine_matches_a_hand_computed_leg() {
        // 0.0009 degrees of latitude at the equator is ~100 m.
        let from = GeoPoint {
            latitude: 0.0,
            longitude: 0.0,
        };
        let to = GeoPoint {
            latitude: 0.0009,
            longitude: 0.0,
        };
        let metres = from.distance_meters(to);
        assert!((metres - 100.0).abs() < 0.5, "{metres}");
    }

    /// The bit-level haversine oracle pair is pinned once, in `core/src/ffi.rs`
    /// (`the_pinned_pair_keeps_its_haversine_bits`, through the `geo_distance` export).
    #[test]
    fn bearing_is_clockwise_from_north() {
        let origin = GeoPoint {
            latitude: 30.0,
            longitude: 120.0,
        };
        let east = GeoPoint {
            latitude: 30.0,
            longitude: 120.001,
        };
        let bearing = origin.bearing_degrees(east);
        assert!(bearing > 89.0 && bearing < 91.0, "{bearing}");
    }

    #[test]
    fn segment_clock_keeps_the_old_number_on_the_switching_row() {
        let mut clock = SegmentClock::new(30);
        // Rows every 10 running seconds: the number advances on the row that reaches 30 s, but
        // that row keeps 0, exactly like `OooOOO.java:443-444`.
        assert_eq!(clock.next(0), 0);
        assert_eq!(clock.next(10), 0);
        assert_eq!(clock.next(20), 0);
        assert_eq!(clock.next(30), 0);
        assert_eq!(clock.next(40), 1);
        assert_eq!(clock.next(60), 1);
        assert_eq!(clock.next(70), 2);
    }

    #[test]
    fn segment_clock_is_zero_below_the_minimum_interval() {
        let mut clock = SegmentClock::new(5);
        for seconds in [0, 10, 100, 1000] {
            assert_eq!(clock.next(seconds), 0);
        }
    }

    #[test]
    fn rejected_rows_never_become_the_baseline() {
        let samples = vec![
            sample(30.0, 120.0, 0, TYPE_REJECTED),
            sample(30.0005, 120.0, 5_000, TYPE_VALID),
            sample(30.0010, 120.0, 15_000, TYPE_VALID),
        ];
        let (steps, hops) = measured_hops(&samples);
        assert_eq!(steps[0], 0.0);
        assert_eq!(steps[1], 0.0, "first accepted point has no baseline");
        assert_eq!(hops[1], 0.0);
        assert!(steps[2] > 50.0, "{}", steps[2]);
        assert_eq!(steps[2], hops[2]);
    }
}
