//! The official client's end-of-run verdicts, ported from the client's
//! `data/run/upload/RunCompletion.kt` (`CreditRunPIml.getSportRecord` and the per-policy status
//! machines it dispatches to).
//!
//! The server reads `complete` to decide whether a submitted run met the rule set it handed
//! out, so the verdict has to come from the run itself — packets that claim `complete=true`
//! unconditionally contradict what the server can re-check. Three status machines answer,
//! selected by the server's `policy` (`RandomConfigBean.policy`, not the `RunLaunch.sequential`
//! flag — those disagree for a destination run): 0/unknown → random, 1 → sequential, 2 →
//! destination.
//!
//! Porting notes, where the Kotlin original left a seam:
//!
//! - **The two-decimal-kilometre distance comparison.** `mDisEnough` compares
//!   `Utils.OooOOOO(d)` — `BigDecimal(d / 1000 + 1e-7).setScale(2, HALF_UP)` — on both sides.
//!   Comparing raw metres would flip a 1499.7 m run against a 1500 m rule that the original
//!   accepts. [`round2_half_up`] mirrors the BigDecimal construction: it rounds the double's
//!   **shortest decimal representation** (what `Double.toString` and Rust's `Display` both
//!   produce), not the binary value, with HALF_UP on the first discarded digit.
//! - A recorded deviation stays as it was: official rounds HALF_UP, so the ported comparison
//!   disagrees with the official only for a distance inside the 1490..1495 m band against a
//!   1500 m rule (≤ 5 m) — see `.agents/knowledge/run-session-contract.md` on the client side.

/// `o00OoO0o.OooO0OO.OooO0o0()`: below this clock the official client keeps the run local.
pub const MIN_UPLOAD_TIME_SECONDS: i64 = 30;

/// `OutdoorRunViewModel.finishRun`: below this distance the run is never sent at all.
pub const MIN_UPLOAD_DISTANCE_METERS: f64 = 100.0;

/// `RandomConfigBean.policy = 2`: the destination (`RunEndPImpl`) machine.
pub const POLICY_DESTINATION: i32 = 2;

/// Status 2 (too short) and 4 (assessment point missed / destination far) both map to 2.
pub const REASON_SHORT: i32 = 2;

/// Status 5: not enough of the random checkpoints were collected.
pub const REASON_PASS: i32 = 3;

/// Status 6: distance short of `selDistance`.
pub const REASON_DISTANCE: i32 = 1;

/// Status 9: the sequence did not finish. Sequential runs only.
pub const REASON_SEQUENCE: i32 = 9;

/// Status 10: `minRunTime` not reached.
pub const REASON_TIME: i32 = 10;

/// `Config.RAIN`: the `position` the server gives a checkpoint no run can pass. The sequence
/// machine skips it when looking for the last real point, so completion does too.
pub const SENTINEL_POSITION: i32 = 999;

/// The `(complete, unCompleteReason)` pair a finished run reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub complete: bool,
    /// 0 when complete; otherwise the status machine's reason code.
    pub un_complete_reason: i32,
}

/// `OutdoorRunViewModel.finishRun`'s guard: `mTotalTime <= 30 || mTotalDis < 100.0` → the
/// official client keeps the run and uploads nothing.
pub fn uploadable(duration_seconds: i64, distance_meters: f64) -> bool {
    duration_seconds > MIN_UPLOAD_TIME_SECONDS && distance_meters >= MIN_UPLOAD_DISTANCE_METERS
}

/// The `(complete, unCompleteReason)` pair for a finished run. `policy` selects the status
/// machine; 0 and unknown (-1) both fall to the random machine — an unknown policy must not be
/// judged as a destination run. `destination_distance_meters` is only read for the destination
/// policy: the distance from the last accepted fix to the finish (GCJ-02), or NaN when there is
/// no fix to measure from. The destination checkpoint list may be out of `position` order; the
/// finish is list index 0, exactly as `RunEndPImpl` reads `mFivePoints.get(0)`.
pub fn outcome(
    duration_seconds: i64,
    distance_meters: f64,
    sel_distance_meters: i32,
    sel_run_time_seconds: i32,
    checkpoints: &[CheckpointVerdict],
    policy: i32,
    destination_distance_meters: f64,
) -> Outcome {
    if policy == POLICY_DESTINATION {
        destination_outcome(duration_seconds, distance_meters, sel_distance_meters, sel_run_time_seconds, checkpoints, destination_distance_meters)
    } else if policy == 1 {
        sequential_outcome(duration_seconds, distance_meters, sel_distance_meters, sel_run_time_seconds, checkpoints)
    } else {
        random_outcome(duration_seconds, distance_meters, sel_distance_meters, sel_run_time_seconds, checkpoints)
    }
}

/// One checkpoint as the verdict machines read it: reached or not, its kind, and its place in
/// the server's `pointsResModels[]` array.
#[derive(Debug, Clone, Copy)]
pub struct CheckpointVerdict {
    pub is_pass: bool,
    pub is_fixed: bool,
    pub position: i32,
}

/// `RunEndPImpl.getTipMsgAndSetStatus` and `getUnCompleteReason`. The order is the whole point:
/// `<= 30` wins over everything, then the three-flag success, then `!mDisEnough` (status 6),
/// then the clock (status 10), and only then "not near the finish" (status 4 → 2). Status 4
/// maps to 2 — not `REASON_SEQUENCE`, which no destination branch produces.
fn destination_outcome(
    duration_seconds: i64,
    distance_meters: f64,
    sel_distance_meters: i32,
    sel_run_time_seconds: i32,
    checkpoints: &[CheckpointVerdict],
    destination_distance_meters: f64,
) -> Outcome {
    if duration_seconds <= MIN_UPLOAD_TIME_SECONDS {
        return Outcome { complete: false, un_complete_reason: REASON_SHORT };
    }
    let distance_enough = distance_enough(distance_meters, sel_distance_meters);
    // `isAroundEnd()` only overwrites `mIsAroundEnd` when the list is non-empty; an empty list
    // leaves the field at its initial `false`, so a missing finish is never "arrived".
    let around_end = !checkpoints.is_empty()
        && destination_distance_meters.is_finite()
        && destination_distance_meters <= crate::session::checkpoints::CHECKPOINT_RADIUS_METERS;
    let time_enough = duration_seconds >= i64::from(sel_run_time_seconds);
    if distance_enough && around_end && time_enough {
        Outcome { complete: true, un_complete_reason: 0 }
    } else if !distance_enough {
        Outcome { complete: false, un_complete_reason: REASON_DISTANCE }
    } else if !time_enough {
        Outcome { complete: false, un_complete_reason: REASON_TIME }
    } else {
        Outcome { complete: false, un_complete_reason: REASON_SHORT }
    }
}

/// `RunSequencePImpl.getTipMsgAndSetStatus` and `getUnCompleteReason` (inherited from
/// `RunRandomPImpl`): the sequence flag is checked before the clock and the distance, and a
/// missing last point is status 9.
fn sequential_outcome(
    duration_seconds: i64,
    distance_meters: f64,
    sel_distance_meters: i32,
    sel_run_time_seconds: i32,
    checkpoints: &[CheckpointVerdict],
) -> Outcome {
    if duration_seconds <= MIN_UPLOAD_TIME_SECONDS {
        return Outcome { complete: false, un_complete_reason: REASON_SHORT };
    }
    let distance_enough = distance_enough(distance_meters, sel_distance_meters);
    let time_enough = duration_seconds >= i64::from(sel_run_time_seconds);
    // `RunSequencePImpl.drawOldLocus` scans from the end and skips `position == 999` (the
    // sentinel the server uses for a point that can never be passed) before fixing
    // `mPointSize = position + 1`; `mSequenceFinish` is that point's `isPass`.
    let last = checkpoints
        .iter()
        .filter(|checkpoint| checkpoint.position != SENTINEL_POSITION)
        .max_by_key(|checkpoint| checkpoint.position);
    if distance_enough && last.is_some_and(|checkpoint| checkpoint.is_pass) && time_enough {
        Outcome { complete: true, un_complete_reason: 0 }
    } else if !last.is_some_and(|checkpoint| checkpoint.is_pass) {
        Outcome { complete: false, un_complete_reason: REASON_SEQUENCE }
    } else if !time_enough {
        Outcome { complete: false, un_complete_reason: REASON_TIME }
    } else {
        Outcome { complete: false, un_complete_reason: REASON_DISTANCE }
    }
}

/// `RunRandomPImpl.getTipMsgAndSetStatus`: too short → 2, `!mAssesPass` → 4 → 2,
/// `!mPassEnough` → 5 → 3, clock → 10, else 6 → 1.
fn random_outcome(
    duration_seconds: i64,
    distance_meters: f64,
    sel_distance_meters: i32,
    sel_run_time_seconds: i32,
    checkpoints: &[CheckpointVerdict],
) -> Outcome {
    if duration_seconds <= MIN_UPLOAD_TIME_SECONDS {
        return Outcome { complete: false, un_complete_reason: REASON_SHORT };
    }
    let distance_enough = distance_enough(distance_meters, sel_distance_meters);
    let time_enough = duration_seconds >= i64::from(sel_run_time_seconds);
    let assess_pass = checkpoints.iter().any(|checkpoint| checkpoint.is_pass && checkpoint.is_fixed);
    let pass_enough = checkpoints.iter().filter(|checkpoint| checkpoint.is_pass && !checkpoint.is_fixed).count() >= 2;
    if distance_enough && pass_enough && assess_pass && time_enough {
        Outcome { complete: true, un_complete_reason: 0 }
    } else if !assess_pass {
        Outcome { complete: false, un_complete_reason: REASON_SHORT }
    } else if !pass_enough {
        Outcome { complete: false, un_complete_reason: REASON_PASS }
    } else if !time_enough {
        Outcome { complete: false, un_complete_reason: REASON_TIME }
    } else {
        Outcome { complete: false, un_complete_reason: REASON_DISTANCE }
    }
}

/// `mDisEnough`'s final value comes from `distanceChanged` — every distance callback while
/// running, i.e. the one that fires at the end of a normal run — so the two-decimal-kilometre
/// comparison is the official verdict: `Utils.OooOOOO(mTotalDis) >= Utils.OooOOOO(mSelDistance)`
/// (`core/Utils.java:338-340`: `BigDecimal(d / 1000 + 1e-7).setScale(2, HALF_UP)`). The epsilon
/// here is `1e-7`, not the packet layer's `dex_round2` (whose is `1e-4`); the generic
/// `decimal_round_half_up` carries the BigDecimal-from-shortest-string semantics both share.
/// The raw-metre comparison in `drawOldLocus` is the restore path's, and is not re-applied here.
fn distance_enough(distance_meters: f64, sel_distance_meters: i32) -> bool {
    let km = |meters: f64| crate::api::report::decimal_round_half_up(meters / 1000.0 + 1e-7, 2);
    km(distance_meters) >= km(f64::from(sel_distance_meters))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(is_fixed: bool, is_pass: bool, position: i32) -> CheckpointVerdict {
        CheckpointVerdict { is_fixed, is_pass, position }
    }

    /// One fixed assessment point at position 0 plus four ordinary ones at positions 1..4.
    fn random_points(passed_non_fixed: usize, fixed_passed: bool) -> Vec<CheckpointVerdict> {
        let mut points = vec![checkpoint(true, fixed_passed, 0)];
        for position in 1..5i32 {
            points.push(checkpoint(false, (position as usize) <= passed_non_fixed, position));
        }
        points
    }

    /// Three points in the server's sequential order; only the last one's flag is the variable.
    fn sequential_points(last_passed: bool) -> Vec<CheckpointVerdict> {
        vec![checkpoint(true, true, 0), checkpoint(false, true, 1), checkpoint(false, last_passed, 2)]
    }

    /// The finish is `mFivePoints.get(0)` — the first point, not the last one.
    fn destination_points() -> Vec<CheckpointVerdict> {
        (0..5).map(|position| checkpoint(position == 0, false, position)).collect()
    }

    #[test]
    fn a_run_of_thirty_seconds_or_ninety_nine_metres_is_never_uploaded() {
        // `mTotalTime <= 30` — exactly 30 s is on the giving-up side even with plenty of distance.
        assert!(!uploadable(30, 1500.0));
        // `mTotalDis < 100.0` — 99 m is below the line even after a long enough clock.
        assert!(!uploadable(600, 99.0));
        // The other side of both bounds: 31 s and exactly 100 m are accepted.
        assert!(uploadable(31, 100.0));
    }

    #[test]
    fn a_run_under_thirty_seconds_is_short_whatever_else_it_carries() {
        // A perfect run on every other axis; status 2 is taken before any checkpoint is inspected.
        let answer = outcome(27, 5000.0, 1500, 0, &random_points(4, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn a_random_run_that_missed_the_fixed_point_is_reason_two_even_when_the_distance_is_short() {
        // `!mAssesPass` → status 4 → 2, checked before the distance and the clock, so the
        // 289 m / 1500 m shortfall must not turn this into status 6 (reason 1).
        let mut points = vec![checkpoint(true, false, 0)];
        for position in 1..5 {
            points.push(checkpoint(false, false, position));
        }
        let answer = outcome(600, 289.0, 1500, 0, &points, 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn a_random_run_with_only_one_ordinary_point_is_reason_three() {
        // Fixed passed, one non-fixed passed → `!mPassEnough` → status 5 → 3.
        let answer = outcome(600, 2000.0, 1500, 0, &random_points(1, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_PASS });
    }

    #[test]
    fn a_random_run_meeting_every_requirement_is_complete() {
        let answer = outcome(600, 2000.0, 1500, 0, &random_points(2, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
    }

    #[test]
    fn a_random_run_under_the_rules_minimum_clock_is_reason_ten() {
        // Everything but the clock: 300 s against `mSelMinRunTime` 600 s → status 10.
        let answer = outcome(300, 2000.0, 1500, 600, &random_points(2, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_TIME });
    }

    #[test]
    fn a_random_run_short_of_the_selected_distance_is_reason_one() {
        // 1.40 km against a 1.50 km rule, every other flag satisfied → status 6 → 1.
        let answer = outcome(600, 1400.0, 1500, 0, &random_points(2, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_DISTANCE });
    }

    #[test]
    fn a_sequential_run_that_never_reached_the_last_point_is_reason_nine_even_when_short() {
        // The highest `position` is the last point, even when it is first in the list. Distance is
        // also short, which must not win over status 9.
        let points = vec![checkpoint(true, false, 2), checkpoint(false, true, 0), checkpoint(false, true, 1)];
        let answer = outcome(600, 300.0, 1500, 0, &points, 1, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SEQUENCE });
    }

    #[test]
    fn a_sequential_run_with_the_last_point_passed_but_a_short_distance_is_reason_one() {
        let answer = outcome(600, 1400.0, 1500, 0, &sequential_points(true), 1, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_DISTANCE });
    }

    #[test]
    fn a_sequential_run_with_enough_distance_but_a_short_clock_is_reason_ten() {
        let answer = outcome(300, 2000.0, 1500, 600, &sequential_points(true), 1, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_TIME });
    }

    #[test]
    fn a_sequential_run_meeting_every_requirement_is_complete() {
        let answer = outcome(600, 2000.0, 1500, 0, &sequential_points(true), 1, f64::NAN);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
    }

    /// `Utils.OooOOOO(d) = BigDecimal(d/1000 + 1e-7).setScale(2, HALF_UP)`, applied to both
    /// sides by `mDisEnough`. 1499.7 m therefore rounds to 1.50 km and satisfies a 1500 m rule,
    /// while 1490 m rounds to 1.49 and does not.
    #[test]
    fn the_distance_verdict_compares_both_sides_rounded_to_two_decimal_kilometres() {
        let answer = outcome(600, 1499.7, 1500, 0, &random_points(2, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
        let answer = outcome(600, 1490.0, 1500, 0, &random_points(2, true), 0, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_DISTANCE });
    }

    #[test]
    fn a_destination_run_that_reached_the_finish_inside_the_radius_is_complete() {
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 10.0);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
    }

    #[test]
    fn a_destination_run_that_stopped_forty_metres_from_the_finish_is_reason_two_not_nine() {
        // Status 4 (`msg_not_around_end`) → 2. Reusing the sequential code 9 here would tell the
        // server the sequence broke, which is not a status this machine can produce.
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 40.0);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn a_destination_run_short_of_the_distance_is_reason_one_even_at_the_finish() {
        // The finish being reached does not rescue a distance shortfall.
        let answer = outcome(600, 1400.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 10.0);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_DISTANCE });
    }

    #[test]
    fn a_destination_run_under_the_rules_minimum_clock_is_reason_ten() {
        let answer = outcome(300, 2000.0, 1500, 600, &destination_points(), POLICY_DESTINATION, 10.0);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_TIME });
    }

    #[test]
    fn exactly_thirty_seconds_is_short_before_any_other_flag_is_looked_at() {
        // `<= 30` is the first branch, even with distance met and the runner standing on the finish.
        let answer = outcome(30, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 10.0);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn a_destination_run_with_no_checkpoints_is_never_complete() {
        // `isAroundEnd()` returns the cached `mIsAroundEnd` when the list is empty, and that field
        // starts `false`; with no point there is no finish to stand on. A fabricated 0 m distance
        // must not be read as "at the finish".
        let answer = outcome(600, 2000.0, 1500, 0, &[], POLICY_DESTINATION, 0.0);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn destination_the_finish_radius_is_a_closed_twenty_five_metre_interval() {
        // `core/sport/OooOO0.java:13-15`: `... <= 25.0d`. 25.0 m is on the finish, 25.1 m is not.
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 25.0);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 25.1);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn a_run_without_a_final_fix_cannot_be_at_the_finish() {
        // `Double.NaN` = no last sample; the official `isAroundEnd()` would also leave the flag false.
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, f64::NAN);
        assert_eq!(answer, Outcome { complete: false, un_complete_reason: REASON_SHORT });
    }

    #[test]
    fn destination_completion_ignores_every_other_point_and_follows_only_the_finish() {
        // The other points were never reached: the destination machine judges `mDisEnough`,
        // `mIsAroundEnd` and the clock — no `mPassEnough` / `mAssesPass` equivalent exists.
        let answer = outcome(600, 2000.0, 1500, 0, &destination_points(), POLICY_DESTINATION, 9.0);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
    }

    #[test]
    fn an_unknown_policy_still_falls_back_to_the_random_machine() {
        // `policy = -1` = 规则还没读回来。旧行为按随机跑判，不能因为多了一档就变成终点跑：
        // 这里随机规则全满足、终点却在 40 m 外，两支会给出相反的答案（true / reason 2）。
        let answer = outcome(600, 2000.0, 1500, 0, &random_points(2, true), -1, 40.0);
        assert_eq!(answer, Outcome { complete: true, un_complete_reason: 0 });
    }
}
