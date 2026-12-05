//! Kilocalories, MET and the fallback body weight: the arithmetic half of the upload packet.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/run/upload/CalorieMath.kt`.
//! Nothing in the packet is read here (no JSON, no signature, no track row), so this is the
//! simplest module in the layer and the one that pins the numeric contract.
//!
//! Two rules are easy to get wrong and are pinned by the tests the client already had:
//!
//! - [`met_for_pace`] is piecewise with breakpoints at 10 and 12 min/km, and the three branches are
//!   convex, so the sum of per-segment values is **not** the value at the whole-run average pace
//!   (Jensen). [`calorie`] is the whole-run form and is kept only for a caller with no 10-second
//!   rows; the official live path is [`calories_by_ten_second_segments`];
//! - `Math.rint` rounds half to **even**, not half up: 9.05 met is 9.0, not 9.1. Rust's
//!   `f64::round` is half away from zero and would move the third digit of every figure.
//!
//! The formulas are traced to the business dex in
//! ``.agents/knowledge/run-session-contract.md``; the numbers are what the server stores.

/// The official accumulator's window: `while (time >= last + 10)`.
pub const SEGMENT_SECONDS: u64 = 10;

/// Whether the seconds past the last whole 10-second window are billed.
///
/// **False**, and it stays false without new evidence. The official `timeChanged` only advances on
/// `time >= last + 10`, so the remainder never entered `RunConsumption`, and the packet reads the
/// table's `MAX(total_kcal)` (`E/entity/room/RunConsumptionDao_Impl.java:105`). Flipping this to
/// `true` adds the tail segment, which changes a 105-second run from 16 kcal to 17.
pub const TAIL_SEGMENT_INCLUDED: bool = false;

/// The dex's own fallbacks (`core/o0000O0O.java:13-23`).
const MALE_FALLBACK_WEIGHT_KG: f64 = 67.0;
const OTHER_FALLBACK_WEIGHT_KG: f64 = 54.0;

/// `o0000O0O.OooO0O0()`: the profile weight, or the official fallback when the profile has none or
/// could not be read: 67 kg for a male account (`sex == 1`), 54 kg otherwise.
pub fn weight_of(profile_weight_kg: f64, male: bool) -> f64 {
    if profile_weight_kg > 0.0 {
        profile_weight_kg
    } else if male {
        MALE_FALLBACK_WEIGHT_KG
    } else {
        OTHER_FALLBACK_WEIGHT_KG
    }
}

/// `o0000O0O.OooO00o`: the kilocalories burned over `duration_seconds`, in one shot from the
/// whole-run average pace, truncated toward zero like the dex's `(int)` cast.
///
/// Not the official live path. The official accumulator is
/// [`calories_by_ten_second_segments`], and the two disagree on any run whose pace crosses a
/// breakpoint. Kept for a caller that has no 10-second row at all.
pub fn calorie(
    profile_weight_kg: f64,
    male: bool,
    distance_meters: f64,
    duration_seconds: u64,
) -> i64 {
    if distance_meters <= 0.0 || duration_seconds == 0 {
        return 0;
    }
    let kilometres = distance_meters / 1000.0;
    let pace_minutes = (duration_seconds as f64 / 60.0) / kilometres;
    let met = met_for_pace(pace_minutes);
    (met * weight_of(profile_weight_kg, male) * (duration_seconds as f64 / 3600.0)) as i64
}

/// The official live chain: every whole 10 running seconds bills one MET at the *then-current*
/// cumulative time and distance, and the run is truncated to an integer exactly once at the end.
///
/// `distances` is `speed_json`'s rows in running order, each row being the window's **increment**
/// in metres, not a cumulative value. Three details come from `BaseRunPImpl.timeChanged`
/// (`B/mvi/sport/BaseRunPImpl.java:2278-2305`):
///
/// - the number of segments is decided by the run clock, not by the row count: `duration = 25`
///   bills two segments, and a third window does not exist;
/// - a segment with no row keeps the distance already accumulated (the official `mTotalDis` stops
///   growing then too);
/// - no row at all is **zero**, not the whole-run formula: the official chain has no distance to
///   derive a pace from, and `COALESCE(MAX(total_kcal), 0)` finds no row to report.
///
/// A resumed run needs no extra state: this is a pure function of the stored rows, and a row that
/// was already billed is not fed twice by the caller.
pub fn calories_by_ten_second_segments(
    distances: &[f64],
    duration_seconds: u64,
    profile_weight_kg: f64,
    male: bool,
) -> i64 {
    let weight = weight_of(profile_weight_kg, male);
    let segments = duration_seconds / SEGMENT_SECONDS;
    if segments > 0 && distances.is_empty() {
        return 0;
    }
    let mut total_kcal = 0.0;
    let mut cumulative_distance = 0.0;
    for segment in 1..=segments {
        if let Some(distance) = distances.get((segment - 1) as usize) {
            cumulative_distance += distance;
        }
        total_kcal += kilocalories_for_segment(
            segment * SEGMENT_SECONDS,
            cumulative_distance,
            SEGMENT_SECONDS,
            weight,
        );
    }
    if TAIL_SEGMENT_INCLUDED && duration_seconds > segments * SEGMENT_SECONDS {
        total_kcal += kilocalories_for_segment(
            duration_seconds,
            cumulative_distance,
            duration_seconds - segments * SEGMENT_SECONDS,
            weight,
        );
    }
    total_kcal as i64
}

/// `o0000O0O.OooO0OO(j, d, i)` → `OooO00o`: **this segment's** kilocalories, in double precision,
/// which is why the caller accumulates in `f64` and truncates once.
///
/// A segment under 10 m of cumulative distance is priced as a 12 min/km walk, not at its real pace:
/// the dex guards with `d2 <= 0 || d < 10`, where a pace is meaningless anyway. `segment_seconds` is
/// the segment length, not the run length, the mistake that turns a per-segment sum into a
/// whole-run product.
fn kilocalories_for_segment(
    cumulative_seconds: u64,
    cumulative_distance: f64,
    segment_seconds: u64,
    weight: f64,
) -> f64 {
    let kilometres = cumulative_distance / 1000.0;
    let pace = if kilometres <= 0.0 || cumulative_distance < 10.0 {
        12.0
    } else {
        (cumulative_seconds as f64 / 60.0) / kilometres
    };
    met_for_pace(pace) * weight * (segment_seconds as f64 / 3600.0)
}

/// `o0000O0O.OooO0Oo(pace)`: pace in min/km → MET, rounded to one decimal half-to-even.
///
/// The rounding happens **inside** the MET table, before the weight and the hours are applied; the
/// live 6168 m / 2609 s record gives 8.781 → 8.8 there.
pub fn met_for_pace(pace_minutes_per_km: f64) -> f64 {
    if pace_minutes_per_km <= 0.0 {
        return 1.0;
    }
    let met = if pace_minutes_per_km >= 12.0 {
        1.0 + 33.6 / pace_minutes_per_km
    } else if pace_minutes_per_km >= 10.0 {
        102.0 / pace_minutes_per_km - 3.7
    } else {
        33.0 / pace_minutes_per_km + 4.1
    };
    // `round_ties_even` is `Math.rint`: 90.5 → 90, so 9.05 met → 9.0. `f64::round` would give 91.
    (met * 10.0).round_ties_even() / 10.0
}

#[cfg(test)]
mod tests {
    use super::{
        calorie, calories_by_ten_second_segments, met_for_pace, weight_of, TAIL_SEGMENT_INCLUDED,
    };

    /// The client's own fixture: rows of `distance` metres, one per 10-second window.
    fn calories(distances: &[f64], duration_seconds: u64, weight: f64, male: bool) -> i64 {
        calories_by_ten_second_segments(distances, duration_seconds, weight, male)
    }

    #[test]
    fn a_run_with_no_ten_second_row_burns_zero() {
        assert_eq!(calories(&[], 8, 67.0, true), 0);
        // Any duration: no row = no 10-second point = nothing stored = 0.
        assert_eq!(calories(&[], 3_600, 67.0, true), 0);
        assert_eq!(calories(&[], 10, 67.0, true), 0);
    }

    #[test]
    fn ten_rows_of_twenty_five_metres_are_added_up_segment_by_segment() {
        let rows = [25.0; 10];
        assert_eq!(calories(&rows, 100, 67.0, true), 16);
        let hundred = [25.0; 100];
        assert_eq!(calories(&hundred, 1_000, 67.0, true), 167);
        assert_eq!(calories(&[25.0, 40.0], 20, 67.0, true), 3);
    }

    #[test]
    fn the_met_is_rounded_half_to_even_not_half_up() {
        // 25 m per 10 s is 6.6667 min/km → 33/6.6667 + 4.1 = 9.05 met. Half-to-even gives 9.0 and
        // 167 kcal over 1000 s; half-up would give 9.1 and 169.
        let rows = [25.0; 100];
        assert_eq!(calories(&rows, 1_000, 67.0, true), 167);
        assert_eq!(met_for_pace(6.6667), 9.0);
        assert_eq!(met_for_pace(12.0), 3.8);
        assert_eq!(met_for_pace(10.0), 6.5);
        assert_eq!(met_for_pace(6.0), 9.6);
        // A pace of zero or less is the dex's short-circuit, not a division.
        assert_eq!(met_for_pace(0.0), 1.0);
        assert_eq!(met_for_pace(-1.0), 1.0);
    }

    #[test]
    fn a_segment_under_ten_metres_is_priced_as_a_twelve_minute_walk() {
        // 5 m / 10 s is really 33 min/km; the guard forces 12, so 1 + 33.6/12 = 3.8 met. At 500 kg
        // that is 3.8 * 500 * 10/3600 = 5.28 → 5; the unguarded 2.0 met would give 2.
        assert_eq!(calories(&[5.0], 10, 500.0, true), 5);
        // A zero-distance segment lands in the same branch (`d2 <= 0`), not on the 1.0 met
        // short-circuit, which would give 1 kcal instead of 5.
        assert_eq!(calories(&[0.0], 10, 500.0, true), 5);
    }

    #[test]
    fn the_segment_sum_is_not_the_whole_run_average() {
        // 5 rows of 40 m then 5 of 12 m: 260 m in 100 s. Reversing the order must move the answer
        // the other way, and the whole-run formula must land between them.
        let mut fast_then_slow = vec![40.0; 5];
        fast_then_slow.extend([12.0; 5]);
        let mut slow_then_fast = vec![12.0; 5];
        slow_then_fast.extend([40.0; 5]);
        assert_eq!(calories(&fast_then_slow, 100, 67.0, true), 20);
        assert_eq!(calories(&slow_then_fast, 100, 67.0, true), 10);
        assert_eq!(calorie(67.0, true, 260.0, 100), 17);
    }

    #[test]
    fn the_remainder_under_ten_seconds_is_not_counted() {
        // The disposition itself, pinned: flipping the constant has to change this test's numbers
        // too, not slide past them. Checked at compile time so the constant cannot drift silently.
        const { assert!(!TAIL_SEGMENT_INCLUDED, "the tail segment is not billed") };
        let rows = [25.0; 10];
        assert_eq!(calories(&rows, 100, 67.0, true), 16);
        // 105 s: the 5-second remainder is not a 10-second point, so the stored max is unchanged.
        assert_eq!(calories(&rows, 105, 67.0, true), 16);
    }

    #[test]
    fn a_segment_with_no_row_keeps_the_distance_it_already_had() {
        // Two rows, three billed segments: the third one re-prices the same 50 m at 30 s.
        let three = calories(&[25.0, 25.0], 30, 67.0, true);
        let two = calories(&[25.0, 25.0], 20, 67.0, true);
        assert!(three > two, "{three} vs {two}");
        assert_eq!(
            three,
            calories(&[25.0, 25.0, 0.0], 30, 67.0, true),
            "a missing row is a zero increment, not a dropped segment"
        );
    }

    #[test]
    fn the_weight_fallback_is_sixty_seven_and_fifty_four() {
        assert_eq!(weight_of(0.0, true), 67.0);
        assert_eq!(weight_of(0.0, false), 54.0);
        assert_eq!(weight_of(72.5, false), 72.5);
        assert_eq!(weight_of(-3.0, true), 67.0);
        assert_eq!(calories(&[25.0; 10], 100, 0.0, true), 16);
        assert_eq!(calories(&[25.0; 10], 100, 0.0, false), 13);
        assert_eq!(calories(&[25.0; 10], 100, 70.0, false), 17);
    }

    #[test]
    fn the_whole_run_formula_truncates_and_refuses_a_zero_input() {
        // 6168 m / 2609 s at the 67 kg fallback: 7.049 min/km → 8.8 met → 8.8*67*(2609/3600) =
        // 427.4 → 427. The live record stores 512, which is why the profile weight is read at all.
        assert_eq!(calorie(67.0, true, 6_168.0, 2_609), 427);
        assert_eq!(calorie(67.0, true, 0.0, 100), 0);
        assert_eq!(calorie(67.0, true, 250.0, 0), 0);
    }
}
