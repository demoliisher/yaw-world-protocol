//! The live run's checkpoint progress: which points are passed, and which one is next.
//!
//! This is `CheckpointTracker` from the client (`data/run/track/CheckpointTracker.kt`) — the last
//! piece of the run's judgement that was still being computed in Kotlin. The ten-second window
//! (`collect/sampler.rs`) and the accept/reject scoring (`collect/score.rs`) already live here; what
//! stayed behind was the loop over the server's `pointsResModels` and the answer to "which point is
//! the runner working towards", and both were duplicated by hand into `RunSessionState`.
//!
//! **The 25 m rule is one literal, here.** The server never sends a radius — every live
//! `pointsResModels[]` entry is `{lon,lat,isFixed,pointName,glon,glat}` — so the official client's
//! own constant *is* the standard. It is a closed interval, `<= 25.0`, in all four places that judge
//! it (`RunRandomPImpl.java:349`, `RunSequencePImpl.java:201`, `core/sport/OooOO0.java:14`,
//! `FivePointPlugin.java:262`), and [`CHECKPOINT_RADIUS_METERS`] is that value.
//!
//! **What the two rules mean.** `policy = 1` (`RunSequencePImpl`) only accepts the first unpassed
//! point, in array order: the official client asks the server about one position at a time.
//! `policy = 0` (`RunRandomPImpl`) accepts any unpassed point inside its radius. Both judge with the
//! same distance test, so only *which* points are eligible differs.
//!
//! **No clock, no I/O, no platform.** [`CheckpointTracker::update`] takes the fix it judges and
//! returns what changed; the caller owns the location subscription, the persistence and the
//! messages. That is what makes the whole file a `cargo test` subject.

use crate::api::report::GeoPoint;
use serde::{Deserialize, Serialize};

/// `CHECKPOINT_RADIUS_METERS`: the pass radius when the server sends none, in metres.
///
/// Closed interval on purpose — the official client passes at exactly `25.0`
/// (`core/sport/OooOO0.java:14`'s `<= 25.0d`).
pub const CHECKPOINT_RADIUS_METERS: f64 = 25.0;

/// One checkpoint as the run knows it: the server's point, its radius, and its pass state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointState {
    /// `pointsResModels[].id` when the server sends one, else its index.
    pub id: i32,
    /// `pointsResModels[].pointName`.
    pub name: String,
    /// GCJ-02, from `glat`/`glon`. The WGS-84 `lat`/`lon` pair is ~700 m away at this latitude, so
    /// reading the wrong one puts the point outside its own fence.
    pub point: GeoPoint,
    /// A server-supplied `radius`, or [`CHECKPOINT_RADIUS_METERS`].
    pub radius_meters: f64,
    /// `isFixed == 1`: the one fixed (assessment) point of this round.
    pub is_fixed: bool,
    pub passed: bool,
    /// Distance to the runner at the last update; `NaN` before the first fix.
    pub distance_meters: f64,
    /// 1-based position in the server's array. The only place an ordinal lives.
    pub order: i32,
}

/// What one fix changed.
#[derive(Debug, Clone, PartialEq)]
pub struct PassedNow {
    /// The points that flipped to passed, in array order. Empty when none did.
    pub newly_passed: Vec<CheckpointState>,
    /// The point the runner is working towards after this fix, under the run's rule.
    pub next: Option<CheckpointState>,
}

/// A checkpoint list with its pass state, and the rule it is judged under.
///
/// Constructed once per run from the server's `pointsResModels`; [`CheckpointTracker::update`] is
/// then the only thing that moves state. A checkpoint never un-passes: the run contract treats
/// arrival as an event, not a state.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointTracker {
    states: Vec<CheckpointState>,
    default_radius_meters: f64,
    /// `true` when the server said `policy = 1`: the points must be reached in array order.
    sequential: bool,
}

impl CheckpointTracker {
    /// A tracker over the given points.
    ///
    /// `default_radius_meters` applies to every point that carries no radius of its own. An empty
    /// list is not an error — a zone simply has no checkpoints.
    pub fn new(
        checkpoints: &[(i32, String, GeoPoint, Option<f64>)],
        default_radius_meters: f64,
        sequential: bool,
    ) -> Self {
        let states = checkpoints
            .iter()
            .enumerate()
            .map(|(index, (id, name, point, radius))| CheckpointState {
                id: *id,
                name: name.clone(),
                point: *point,
                radius_meters: radius.filter(|value| *value > 0.0).unwrap_or(default_radius_meters),
                is_fixed: false,
                passed: false,
                distance_meters: f64::NAN,
                order: index as i32 + 1,
            })
            .collect();
        Self {
            states,
            default_radius_meters,
            sequential,
        }
    }

    /// The tracker with the fixed-point flags set, which is what the completion verdict reads.
    pub fn with_fixed(mut self, fixed: &[bool]) -> Self {
        for (index, state) in self.states.iter_mut().enumerate() {
            state.is_fixed = fixed.get(index).copied().unwrap_or(false);
        }
        self
    }

    /// The tracker for a zone with no checkpoints.
    pub fn empty(sequential: bool) -> Self {
        Self::new(&[], CHECKPOINT_RADIUS_METERS, sequential)
    }

    pub fn all(&self) -> &[CheckpointState] {
        &self.states
    }

    pub fn total(&self) -> usize {
        self.states.len()
    }

    pub fn passed_count(&self) -> usize {
        self.states.iter().filter(|state| state.passed).count()
    }

    pub fn sequential(&self) -> bool {
        self.sequential
    }

    /// Re-judge every point against `fix` (GCJ-02) and report what changed.
    ///
    /// Distances are recorded for every point either way, because the map labels them all; only the
    /// pass flags are subject to the rule. In sequential mode one fix admits at most one point — the
    /// first unpassed one — so two overlapping points cannot both fall to the same sample.
    ///
    /// An invalid fix (a `NaN` or an out-of-range coordinate) changes nothing: a fix that is not a
    /// position must not pass a checkpoint.
    pub fn update(&mut self, fix: GeoPoint) -> PassedNow {
        if self.states.is_empty() || !is_valid(fix) {
            return PassedNow {
                newly_passed: Vec::new(),
                next: self.next(),
            };
        }
        let candidate = self.first_unpassed_index();
        let mut newly_passed = Vec::new();
        for (index, state) in self.states.iter_mut().enumerate() {
            let distance = fix.distance_meters(state.point);
            // A sequential run admits one point at a time; a random run admits any of them.
            let eligible = !self.sequential || Some(index) == candidate;
            let passed = state.passed || (eligible && distance <= state.radius_meters);
            let was_passed = state.passed;
            state.distance_meters = distance;
            state.passed = passed;
            if passed && !was_passed {
                newly_passed.push(state.clone());
            }
        }
        PassedNow {
            newly_passed,
            next: self.next(),
        }
    }

    /// The point the runner is working towards.
    ///
    /// Sequential: the first unpassed point — the only one that *can* be passed next, which is what
    /// `RunSequencePImpl` asks the server about. Random/unknown: the nearest unpassed point, which is
    /// what "next" means when any point is legal. A point whose distance is unknown sorts last, so
    /// the answer is never "a point we have never seen the runner near" while a measured one exists.
    pub fn next(&self) -> Option<CheckpointState> {
        if self.sequential {
            self.states.iter().find(|state| !state.passed).cloned()
        } else {
            self.states
                .iter()
                .filter(|state| !state.passed)
                .min_by(|left, right| {
                    let key = |state: &CheckpointState| {
                        if state.distance_meters.is_nan() {
                            f64::MAX
                        } else {
                            state.distance_meters
                        }
                    };
                    key(left).total_cmp(&key(right))
                })
                .cloned()
        }
    }

    /// Clear every pass flag and every measured distance.
    pub fn reset(&mut self) {
        for state in self.states.iter_mut() {
            state.passed = false;
            state.distance_meters = f64::NAN;
        }
    }

    /// A tracker for the same zone whose pass state was not thrown away.
    ///
    /// The zone reloads on every page resume, and a rebuild that started from zero would silently
    /// un-pass points the runner already reached. Pass flags move by `id`; a point the server no
    /// longer sends simply disappears, which is the server's call.
    pub fn rebuilt(&self, checkpoints: &[CheckpointState]) -> Self {
        let passed_ids: Vec<i32> = self
            .states
            .iter()
            .filter(|state| state.passed)
            .map(|state| state.id)
            .collect();
        let distances: Vec<(i32, f64)> = self
            .states
            .iter()
            .map(|state| (state.id, state.distance_meters))
            .collect();
        let mut fresh = Self {
            states: Vec::with_capacity(checkpoints.len()),
            default_radius_meters: self.default_radius_meters,
            sequential: self.sequential,
        };
        for (index, state) in checkpoints.iter().enumerate() {
            let mut next = state.clone();
            next.order = index as i32 + 1;
            if !(next.radius_meters > 0.0) {
                next.radius_meters = self.default_radius_meters;
            }
            if let Some((_, distance)) = distances.iter().find(|(id, _)| *id == next.id) {
                next.distance_meters = *distance;
            }
            next.passed = passed_ids.contains(&next.id);
            fresh.states.push(next);
        }
        fresh
    }

    /// Append one point, taking the radius the caller already resolved.
    ///
    /// This is how a tracker is rebuilt from a persisted document: the caller has the points and
    /// their flags, and this only has to keep them. [`CheckpointTracker::new`] is the path for a
    /// fresh zone, where the radius is a single value for every point.
    pub fn push(&mut self, mut state: CheckpointState, default_radius_meters: f64) {
        if !(state.radius_meters > 0.0) {
            state.radius_meters = default_radius_meters;
        }
        if state.order == 0 {
            state.order = self.states.len() as i32 + 1;
        }
        self.states.push(state);
    }

    /// Put one point's pass flag and measured distance back, by `id`.
    ///
    /// This is how a restored session gets its state back: the caller persisted `CheckpointState`
    /// rows, and a process death must not un-pass what the runner already reached. A point the
    /// tracker does not have is ignored — the server's list is the authority on which points exist.
    pub fn restore(&mut self, id: i32, passed: bool, distance_meters: f64) {
        if let Some(state) = self.states.iter_mut().find(|state| state.id == id) {
            state.passed = passed;
            state.distance_meters = distance_meters;
        }
    }

    /// Index of the first unpassed point, or `None` when every point is done.
    fn first_unpassed_index(&self) -> Option<usize> {
        self.states.iter().position(|state| !state.passed)
    }
}

/// A coordinate that can be judged against: finite and inside the valid lat/lng ranges.
fn is_valid(point: GeoPoint) -> bool {
    point.latitude.is_finite()
        && point.longitude.is_finite()
        && (-90.0..=90.0).contains(&point.latitude)
        && (-180.0..=180.0).contains(&point.longitude)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(latitude: f64, longitude: f64) -> GeoPoint {
        GeoPoint {
            latitude,
            longitude,
        }
    }

    /// A point `meters` north of the origin.
    ///
    /// The scale is derived from the same sphere the haversine uses
    /// (`EARTH_RADIUS_METERS * PI / 180` = 111_194.93 m per degree of latitude), not from the
    /// 111_320 m figure a different earth model gives: mixing the two would make a 25.02 m step
    /// land at 24.99 m and the radius test would pass for the wrong reason.
    fn north_of(origin: GeoPoint, meters: f64) -> GeoPoint {
        const METERS_PER_DEGREE_LATITUDE: f64 = 111_194.93;
        point(
            origin.latitude + meters / METERS_PER_DEGREE_LATITUDE,
            origin.longitude,
        )
    }

    fn zone(origin: GeoPoint, count: usize) -> Vec<(i32, String, GeoPoint, Option<f64>)> {
        (0..count)
            .map(|index| {
                (
                    index as i32,
                    format!("point-{index}"),
                    north_of(origin, index as f64 * 100.0),
                    None,
                )
            })
            .collect()
    }

    #[test]
    fn the_pass_radius_is_the_official_closed_interval() {
        // 25 m exactly is a pass; 25 m + 2 cm is not. `<=` is the whole point.
        let origin = point(22.479, 113.416);
        let checkpoints = vec![(1, "gate".to_string(), origin, None)];
        let mut tracker = CheckpointTracker::new(&checkpoints, CHECKPOINT_RADIUS_METERS, false);

        // A hair beyond the radius: not passed.
        let outside = tracker.update(north_of(origin, 25.02));
        assert!(
            outside.newly_passed.is_empty(),
            "25.02 m must not pass, measured {}",
            tracker.all()[0].distance_meters
        );
        assert_eq!(tracker.passed_count(), 0);

        // A hair inside: passed.
        let inside = tracker.update(north_of(origin, 24.98));
        assert_eq!(inside.newly_passed.len(), 1);
        assert_eq!(inside.newly_passed[0].id, 1);
    }

    #[test]
    fn a_server_radius_wins_over_the_default() {
        let origin = point(22.479, 113.416);
        let checkpoints = vec![(1, "wide".to_string(), north_of(origin, 40.0), Some(50.0))];
        let mut tracker = CheckpointTracker::new(&checkpoints, CHECKPOINT_RADIUS_METERS, false);
        let passed = tracker.update(origin);
        assert_eq!(passed.newly_passed.len(), 1, "40 m is inside a 50 m radius");
        assert_eq!(tracker.all()[0].radius_meters, 50.0);

        // A zero radius is "the server said nothing", not "a point nothing can reach".
        let zero = vec![(1, "zero".to_string(), north_of(origin, 10.0), Some(0.0))];
        let tracker = CheckpointTracker::new(&zero, CHECKPOINT_RADIUS_METERS, false);
        assert_eq!(tracker.all()[0].radius_meters, CHECKPOINT_RADIUS_METERS);
    }

    #[test]
    fn a_random_run_admits_any_point_in_range() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 3), CHECKPOINT_RADIUS_METERS, false);
        // Standing on the second point passes it even though the first is unpassed.
        let passed = tracker.update(north_of(origin, 100.0));
        assert_eq!(passed.newly_passed.len(), 1);
        assert_eq!(passed.newly_passed[0].id, 1);
        assert_eq!(tracker.passed_count(), 1);
    }

    #[test]
    fn a_sequential_run_admits_one_point_at_a_time() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 3), CHECKPOINT_RADIUS_METERS, true);
        // The second point is inside its radius, but the first is not passed yet.
        let passed = tracker.update(north_of(origin, 100.0));
        assert!(passed.newly_passed.is_empty(), "point 1 is not next");
        assert_eq!(tracker.passed_count(), 0);
        // Distances are still recorded for every point: the map labels them all.
        assert!(tracker.all()[1].distance_meters < 1.0);
        assert!(tracker.all()[0].distance_meters > 99.0);

        // Walking to the first point passes it, and only it.
        let first = tracker.update(origin);
        assert_eq!(first.newly_passed.len(), 1);
        assert_eq!(first.newly_passed[0].id, 0);
        assert_eq!(first.next.map(|state| state.id), Some(1));
    }

    #[test]
    fn a_checkpoint_never_un_passes() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 2), CHECKPOINT_RADIUS_METERS, false);
        tracker.update(origin);
        assert_eq!(tracker.passed_count(), 1);
        // Walking far away leaves the flag alone: arrival is an event, not a state.
        tracker.update(north_of(origin, 5_000.0));
        assert_eq!(tracker.passed_count(), 1);
    }

    #[test]
    fn an_invalid_fix_changes_nothing() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 2), CHECKPOINT_RADIUS_METERS, false);
        let answer = tracker.update(point(f64::NAN, f64::NAN));
        assert!(answer.newly_passed.is_empty());
        // `NaN != NaN`, so the whole struct cannot be compared; the state that matters is.
        assert_eq!(tracker.passed_count(), 0);
        assert!(tracker.all().iter().all(|state| state.distance_meters.is_nan()));
        // And an out-of-range coordinate is not a position either.
        let answer = tracker.update(point(95.0, 113.416));
        assert!(answer.newly_passed.is_empty());
        assert_eq!(tracker.passed_count(), 0);
        assert!(tracker.all().iter().all(|state| state.distance_meters.is_nan()));
    }

    #[test]
    fn the_next_point_is_the_first_unpassed_one_in_a_sequential_run() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 3), CHECKPOINT_RADIUS_METERS, true);
        assert_eq!(tracker.next().map(|state| state.id), Some(0));
        tracker.update(origin);
        assert_eq!(tracker.next().map(|state| state.id), Some(1));
    }

    #[test]
    fn the_next_point_is_the_nearest_unpassed_one_in_a_random_run() {
        let origin = point(22.479, 113.416);
        // Three points at 0 m, 100 m and 200 m; standing near the far one makes it "next".
        let mut tracker = CheckpointTracker::new(&zone(origin, 3), CHECKPOINT_RADIUS_METERS, false);
        // Before any fix no distance is known, so the first unpassed point answers.
        assert_eq!(tracker.next().map(|state| state.id), Some(0));
        // A fix 140 m out measures 140 / 40 / 60 m to the three points: nothing is inside a 25 m
        // radius, and the second point is the nearest, so it is "next" — not the first, which is
        // what a sequential run would say.
        tracker.update(north_of(origin, 140.0));
        assert_eq!(tracker.passed_count(), 0, "140 m is outside every 25 m radius");
        assert_eq!(tracker.next().map(|state| state.id), Some(1));
        // An unmeasured point never wins over a measured one.
        let fresh = CheckpointTracker::new(&zone(origin, 2), CHECKPOINT_RADIUS_METERS, false);
        assert_eq!(fresh.next().map(|state| state.id), Some(0));
    }

    #[test]
    fn an_empty_zone_has_no_next_point_and_judges_nothing() {
        let mut tracker = CheckpointTracker::empty(false);
        assert_eq!(tracker.total(), 0);
        let answer = tracker.update(point(22.479, 113.416));
        assert!(answer.newly_passed.is_empty());
        assert!(answer.next.is_none());
    }

    #[test]
    fn rebuilding_a_zone_keeps_the_points_already_reached() {
        let origin = point(22.479, 113.416);
        let original = zone(origin, 3);
        let mut tracker = CheckpointTracker::new(&original, CHECKPOINT_RADIUS_METERS, false);
        tracker.update(origin);
        assert_eq!(tracker.passed_count(), 1);

        // The zone reloads with the same ids: the pass flag and the measured distances survive.
        // A rebuild starts from the *states* (what the caller persisted), not the raw points.
        let persisted = tracker.all().to_vec();
        let rebuilt = tracker.rebuilt(&persisted);
        assert_eq!(rebuilt.passed_count(), 1);
        assert!(rebuilt.all()[0].passed);
        assert!(rebuilt.all()[1].distance_meters.is_finite());

        // A point the server no longer sends simply disappears.
        let shortened = tracker.rebuilt(&persisted[..2]);
        assert_eq!(shortened.total(), 2);
        assert_eq!(shortened.passed_count(), 1);
    }

    #[test]
    fn reset_clears_flags_and_distances() {
        let origin = point(22.479, 113.416);
        let mut tracker = CheckpointTracker::new(&zone(origin, 2), CHECKPOINT_RADIUS_METERS, false);
        tracker.update(origin);
        tracker.reset();
        assert_eq!(tracker.passed_count(), 0);
        assert!(tracker.all().iter().all(|state| state.distance_meters.is_nan()));
    }

    #[test]
    fn the_fixed_flags_are_set_where_the_completion_verdict_reads_them() {
        let origin = point(22.479, 113.416);
        let tracker = CheckpointTracker::new(&zone(origin, 3), CHECKPOINT_RADIUS_METERS, false)
            .with_fixed(&[false, true, false]);
        let fixed: Vec<bool> = tracker.all().iter().map(|state| state.is_fixed).collect();
        assert_eq!(fixed, vec![false, true, false]);
    }
}
