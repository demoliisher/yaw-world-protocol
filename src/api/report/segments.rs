//! The analysis segment table (`segment_json`) and the settlement state it hands to the 10-second
//! pace rows.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/run/track/AnalysisSegment.kt`
//! (`AnalysisSegments.rowsOf`, `stateOf`, `applyStepBottomRewrite`, `useMobilityToolsOf`).

use super::json::{JObj, JVal};
use super::rows::RowPoint;
use super::series::Window;
use super::{
    ceil2, MIN_ANALYSIS_SEGMENT_SECONDS, STATE_OTHER_512, STATE_OTHER_65536, STATE_SPEED_FAST,
    STATE_STEP_SLOW, TEN_SECOND_STATE_REJECTED,
};

/// One `AnalysisStateDB` row, in its column order.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisSegment {
    pub avg_speed: f64,
    pub avg_step: i32,
    pub distance: f64,
    pub end_time: i64,
    pub flag: i64,
    pub id: i32,
    pub interval_step_model: i32,
    pub origin_avg_step: i32,
    pub speed_standard: i32,
    pub start_time: i64,
    pub state: i32,
}

impl AnalysisSegment {
    pub fn to_json(&self) -> JObj {
        let mut row = JObj::new();
        row.put("avgSpeed", JVal::F64(self.avg_speed))
            .put("avgStep", JVal::Int(self.avg_step as i64))
            .put("distance", JVal::F64(self.distance))
            .put("endTime", JVal::Int(self.end_time))
            .put("flag", JVal::Int(self.flag))
            .put("id", JVal::Int(self.id as i64))
            .put(
                "intervalStepModel",
                JVal::Int(self.interval_step_model as i64),
            )
            .put("originAvgStep", JVal::Int(self.origin_avg_step as i64))
            .put("speedStandard", JVal::Int(self.speed_standard as i64))
            .put("startTime", JVal::Int(self.start_time))
            .put("state", JVal::Int(self.state as i64));
        row
    }

    /// `AnalysisSegment.is131017()` — the method name is the official typo, the constant is 131072.
    pub fn is_step_slow(&self) -> bool {
        self.state == STATE_STEP_SLOW
    }

    pub fn is_speed_fast(&self) -> bool {
        self.state == STATE_SPEED_FAST
    }
}

/// The segment table plus the state each pace row ends up with. Both come out of one pass: the
/// official settlement writes the pace row's `state` at the same moment it settles the segment.
pub struct SegmentSettlement {
    pub segments: Vec<AnalysisSegment>,
    pub speed_row_states: Vec<i32>,
}

/// `AnalysisSegments.rowsOf`. A segment is a run of consecutive rows with the same `queueNum`;
/// `baseline` is the row **before** the segment (the first row itself for the opening segment), so
/// the totals are differences of cumulative columns, not sums of fistfuls.
pub fn segments_of(
    points: &[RowPoint],
    steps: &[Window],
    flag_millis: i64,
    interval_step_model: i32,
    speed_standard: i32,
    step_bottom: f64,
    step_top: i32,
    speed_top: f64,
    time_interval_seconds: i32,
) -> SegmentSettlement {
    // A row the settlement never reached keeps 0: no real `speed_json` row carries anything but
    // 0 (settled clean) or 2 (settled against a rejected segment).
    let mut speed_row_states = vec![0; steps.len()];
    if points.is_empty() {
        return SegmentSettlement {
            segments: Vec::new(),
            speed_row_states,
        };
    }

    let mut rows: Vec<AnalysisSegment> = Vec::new();
    let mut window_cursor = 0;
    let mut first = 0;
    while first < points.len() {
        let queue_num = points[first].queue_num;
        let mut end = first;
        while end + 1 < points.len() && points[end + 1].queue_num == queue_num {
            end += 1;
        }
        let first_row = &points[first];
        let last_row = &points[end];
        let baseline = if first == 0 {
            first_row
        } else {
            &points[first - 1]
        };
        first = end + 1;

        let total_time = last_row.total_time - baseline.total_time;
        // A zero-length segment writes no row and consumes no window: the official loop continues
        // before touching the 10-second cursor.
        if total_time == 0 {
            continue;
        }
        let total_dis = last_row.total_dis - baseline.total_dis;
        let windows_from = window_cursor;
        let mut steps_num = 0;
        while window_cursor < steps.len()
            && steps[window_cursor].end_time <= last_row.timestamp_millis
        {
            steps_num += steps[window_cursor].steps_num;
            window_cursor += 1;
        }
        let avg_step = ((steps_num as i64 * 60) / total_time) as i32;
        let avg_speed = if total_dis > 0.0 {
            (1000.0 * total_time as f64) / (ceil2(total_dis) * 60.0)
        } else {
            0.0
        };
        let state = state_of(
            total_time,
            avg_speed,
            avg_step,
            step_top,
            speed_top,
            step_bottom,
            time_interval_seconds,
        );
        for index in windows_from..window_cursor {
            speed_row_states[index] = if state == 0 {
                0
            } else {
                TEN_SECOND_STATE_REJECTED
            };
        }
        rows.push(AnalysisSegment {
            avg_speed,
            avg_step,
            distance: total_dis,
            end_time: last_row.timestamp_millis,
            flag: flag_millis,
            id: rows.len() as i32 + 1,
            interval_step_model,
            origin_avg_step: avg_step,
            speed_standard,
            start_time: baseline.timestamp_millis,
            state,
        });
    }

    SegmentSettlement {
        segments: apply_step_bottom_rewrite(rows, step_bottom, time_interval_seconds),
        speed_row_states,
    }
}

/// The official state bits: a short segment uses 0.7 of each threshold, and both thresholds compare
/// against `avgStep` in **steps per minute**, never against a step count.
fn state_of(
    total_time: i64,
    pace: f64,
    avg_step: i32,
    step_top: i32,
    speed_top: f64,
    step_bottom: f64,
    time_interval_seconds: i32,
) -> i32 {
    if total_time <= 5 {
        return 0;
    }
    let mut state = 0;
    if total_time <= time_interval_seconds as i64 / 2 {
        if pace < speed_top * 0.7 {
            state |= STATE_SPEED_FAST;
        }
        if step_top > 0 && (avg_step as f64) < step_bottom * 0.7 {
            state |= STATE_STEP_SLOW;
        }
    } else {
        if pace < speed_top {
            state |= STATE_SPEED_FAST;
        }
        if step_top > 0 && (avg_step as f64) < step_bottom {
            state |= STATE_STEP_SLOW;
        }
    }
    state
}

/// The pre-upload rewrite: rows with no cadence get the rule's bottom cadence and a clean state,
/// and every row keeps its pre-rewrite cadence in `originAvgStep`.
fn apply_step_bottom_rewrite(
    rows: Vec<AnalysisSegment>,
    step_bottom: f64,
    time_interval_seconds: i32,
) -> Vec<AnalysisSegment> {
    if time_interval_seconds < MIN_ANALYSIS_SEGMENT_SECONDS {
        return rows;
    }
    if step_bottom <= 0.0 {
        return rows;
    }
    if !rows.iter().any(|row| row.avg_step > 0) {
        return rows;
    }
    rows.into_iter()
        .map(|row| {
            let original = row.avg_step;
            let mut rewritten = if row.avg_step <= 0 {
                AnalysisSegment {
                    avg_step: step_bottom as i32,
                    state: 0,
                    ..row
                }
            } else {
                row
            };
            rewritten.origin_avg_step = original;
            rewritten
        })
        .collect()
}

/// `useMobilityToolsOf`: the signed/body switch, computed from the same settled table the envelope
/// carries. `percent` is an **integer** division before the multiply, exactly like the original.
pub fn use_mobility_tools_of(
    segments: &[AnalysisSegment],
    unqualified_rate: i32,
    open_time_interval: bool,
) -> i32 {
    if segments.is_empty() {
        return 0;
    }
    let unqualified = segments
        .iter()
        .filter(|segment| {
            if segment.interval_step_model == 1 {
                segment.state == STATE_SPEED_FAST
                    || (segment.state == STATE_STEP_SLOW
                        && segment.avg_speed < (segment.speed_standard as f32 / 60.0f32) as f64)
            } else {
                segment.state != 0
                    && segment.state != STATE_OTHER_512
                    && segment.state != STATE_OTHER_65536
            }
        })
        .count();
    let percent = ((unqualified / segments.len()) as f32 * 100.0) as i32;
    i32::from(percent >= unqualified_rate && open_time_interval)
}

/// `statusOf(useMobilityTools)`.
pub fn status_of(use_mobility_tools: i32) -> i32 {
    if use_mobility_tools == 1 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(
        index: usize,
        timestamp: i64,
        total_time: i64,
        total_dis: f64,
        queue_num: i32,
    ) -> RowPoint {
        RowPoint {
            index,
            timestamp_millis: timestamp,
            total_time,
            total_dis,
            queue_num,
            altitude_meters: 0.0,
        }
    }

    fn window(steps_num: i32, end_time: i64) -> Window {
        Window {
            distance: 30.0,
            steps_num,
            begin_time: end_time - 10_000,
            end_time,
            id: None,
            flag: None,
        }
    }

    /// A 1 km, 360 s segment (6 min/km) with 36 windows of 28 steps, i.e. 168 steps/min.
    fn qualified_points() -> Vec<RowPoint> {
        let mut points = vec![point(0, 1_000, 0, 0.0, 0)];
        for index in 1..=36 {
            let total_time = index as i64 * 10;
            let total_dis = 1000.0 * total_time as f64 / 360.0;
            points.push(point(
                index as usize,
                1_000 + total_time * 1000,
                total_time,
                total_dis,
                0,
            ));
        }
        points
    }

    fn qualified_steps(count: usize) -> Vec<Window> {
        (0..count)
            .map(|index| window(28, 11_000 + index as i64 * 10_000))
            .collect()
    }

    #[test]
    fn a_qualified_segment_is_state_zero_and_carries_steps_per_minute() {
        let points = qualified_points();
        let steps = qualified_steps(36);
        let settlement = segments_of(&points, &steps, 1_000, 0, 240, 120.0, 180, 4.0, 30);
        assert_eq!(settlement.segments.len(), 1);
        let segment = &settlement.segments[0];
        assert_eq!(segment.state, 0);
        assert_eq!(segment.avg_speed, 6.0);
        assert_eq!(segment.avg_step, 168, "36 windows of 28 steps over 360 s");
        assert_eq!(segment.distance, 1000.0);
        assert_eq!(segment.start_time, 1_000);
        assert_eq!(segment.end_time, 361_000);
        assert!(settlement.speed_row_states.iter().all(|state| *state == 0));
    }

    #[test]
    fn a_fast_segment_sets_the_speed_bit_and_rejects_its_pace_rows() {
        // 250 m in 120 s is 8 min/km, faster than the 9 min/km top.
        let mut points = vec![point(0, 1_000, 0, 0.0, 0)];
        for index in 1..=12 {
            let total_time = index as i64 * 10;
            let total_dis = 250.0 * total_time as f64 / 120.0;
            points.push(point(
                index as usize,
                1_000 + total_time * 1000,
                total_time,
                total_dis,
                0,
            ));
        }
        let steps: Vec<Window> = (0..12)
            .map(|index| window(28, 11_000 + index as i64 * 10_000))
            .collect();
        let settlement = segments_of(&points, &steps, 1_000, 0, 240, 120.0, 180, 9.0, 30);
        let segment = &settlement.segments[0];
        assert_eq!(segment.avg_speed, 8.0);
        assert_eq!(segment.state, STATE_SPEED_FAST, "256 is the pace bit");
        assert_eq!(settlement.speed_row_states.len(), 12);
        assert!(settlement.speed_row_states.iter().all(|state| *state == 2));
    }

    #[test]
    fn a_short_segment_uses_seventy_percent_of_both_thresholds() {
        // 10 s segments (<= 30/2) use 0.7 of each gate; 30 s segments use the full gate.
        // 7.0 min/km sits between 0.7 * 9 and 9; 102 steps/min sits between 0.7 * 120 and 120.
        assert_eq!(state_of(10, 7.0, 102, 180, 9.0, 120.0, 30), 0);
        assert_eq!(
            state_of(30, 7.0, 130, 180, 9.0, 120.0, 30),
            STATE_SPEED_FAST
        );
        assert_eq!(state_of(10, 9.5, 80, 180, 9.0, 120.0, 30), STATE_STEP_SLOW);
        assert_eq!(state_of(10, 9.5, 102, 180, 9.0, 120.0, 30), 0);
        // Five seconds or less is always clean, whatever the pace.
        assert_eq!(state_of(5, 1.0, 0, 180, 9.0, 120.0, 30), 0);
        // `stepTop` of zero disables the cadence gate entirely.
        assert_eq!(state_of(30, 9.5, 10, 0, 9.0, 120.0, 30), 0);
    }

    #[test]
    fn a_zero_length_segment_writes_no_row_and_consumes_no_window() {
        // Two rows with the same queueNum and the same totalTime: the segment's time is 0.
        let points = vec![point(0, 1_000, 0, 0.0, 0), point(1, 1_000, 0, 0.0, 0)];
        let steps = qualified_steps(2);
        let settlement = segments_of(&points, &steps, 1_000, 0, 240, 120.0, 180, 4.0, 30);
        assert!(settlement.segments.is_empty());
        assert_eq!(
            settlement.speed_row_states,
            vec![0, 0],
            "nothing settled, rows carry 0"
        );
    }

    #[test]
    fn model_one_only_counts_the_speed_bit_below_the_standard() {
        let segment = AnalysisSegment {
            avg_speed: 2.0,
            avg_step: 100,
            distance: 300.0,
            end_time: 0,
            flag: 0,
            id: 1,
            interval_step_model: 1,
            origin_avg_step: 100,
            speed_standard: 240,
            start_time: 0,
            state: STATE_STEP_SLOW,
        };
        // speedStandard 240 per hour is 4 m/s; 2.0 is below it, so the row is unqualified.
        assert_eq!(
            use_mobility_tools_of(std::slice::from_ref(&segment), 100, true),
            1
        );
        let fast = AnalysisSegment {
            avg_speed: 4.5,
            ..segment
        };
        assert_eq!(
            use_mobility_tools_of(std::slice::from_ref(&fast), 1, true),
            0
        );
        assert_eq!(
            use_mobility_tools_of(std::slice::from_ref(&fast), 0, false),
            0
        );
    }

    #[test]
    fn model_zero_counts_every_state_except_the_exempt_ones() {
        let build = |state: i32| AnalysisSegment {
            avg_speed: 3.0,
            avg_step: 100,
            distance: 300.0,
            end_time: 0,
            flag: 0,
            id: 1,
            interval_step_model: 0,
            origin_avg_step: 100,
            speed_standard: 240,
            start_time: 0,
            state,
        };
        assert_eq!(
            use_mobility_tools_of(&[build(STATE_SPEED_FAST)], 100, true),
            1
        );
        assert_eq!(
            use_mobility_tools_of(&[build(STATE_STEP_SLOW)], 100, true),
            1
        );
        assert_eq!(
            use_mobility_tools_of(&[build(STATE_OTHER_512)], 100, true),
            0,
            "512 is exempt"
        );
        assert_eq!(
            use_mobility_tools_of(&[build(STATE_OTHER_65536)], 100, true),
            0,
            "65536 is exempt"
        );
        assert_eq!(
            use_mobility_tools_of(&[build(0)], 0, true),
            1,
            "a rate of 0 always trips"
        );
    }

    #[test]
    fn unqualified_percent_is_an_integer_division() {
        // Two of four unqualified is `2 / 4 * 100` = 0 %, not 50 %.
        let segments: Vec<AnalysisSegment> = (0..4)
            .map(|index| AnalysisSegment {
                avg_speed: 3.0,
                avg_step: 100,
                distance: 300.0,
                end_time: 0,
                flag: 0,
                id: index,
                interval_step_model: 0,
                origin_avg_step: 100,
                speed_standard: 240,
                start_time: 0,
                state: if index < 2 { STATE_SPEED_FAST } else { 0 },
            })
            .collect();
        assert_eq!(use_mobility_tools_of(&segments, 50, true), 0);
        assert_eq!(use_mobility_tools_of(&segments, 1, true), 0);
        assert_eq!(use_mobility_tools_of(&segments, 0, true), 1);

        let all_bad: Vec<AnalysisSegment> = segments
            .iter()
            .map(|segment| AnalysisSegment {
                state: STATE_SPEED_FAST,
                ..segment.clone()
            })
            .collect();
        assert_eq!(use_mobility_tools_of(&all_bad, 50, true), 1, "4/4 is 100 %");
    }

    #[test]
    fn a_table_without_any_cadence_is_left_alone() {
        let points = qualified_points();
        let settlement = segments_of(&points, &[], 1_000, 0, 240, 120.0, 180, 4.0, 30);
        let segment = &settlement.segments[0];
        assert_eq!(
            segment.avg_step, 0,
            "no row has a cadence, so the rewrite does not fire"
        );
        assert_eq!(segment.origin_avg_step, 0);
        assert_eq!(segment.state, STATE_STEP_SLOW, "the pre-rewrite state");
    }

    #[test]
    fn the_rewrite_fills_only_the_cadence_less_rows_and_keeps_the_original() {
        let build = |avg_step: i32, state: i32| AnalysisSegment {
            avg_speed: 3.0,
            avg_step,
            distance: 300.0,
            end_time: 0,
            flag: 0,
            id: 1,
            interval_step_model: 0,
            origin_avg_step: avg_step,
            speed_standard: 240,
            start_time: 0,
            state,
        };
        let rewritten =
            apply_step_bottom_rewrite(vec![build(168, 0), build(0, STATE_STEP_SLOW)], 120.0, 30);
        assert_eq!(rewritten[0].avg_step, 168);
        assert_eq!(rewritten[0].origin_avg_step, 168);
        assert_eq!(rewritten[1].avg_step, 120);
        assert_eq!(rewritten[1].origin_avg_step, 0);
        assert_eq!(rewritten[1].state, 0);

        let untouched =
            apply_step_bottom_rewrite(vec![build(168, 0), build(0, STATE_STEP_SLOW)], 0.0, 30);
        assert_eq!(
            untouched[1].avg_step, 0,
            "stepBottom 0 disables the rewrite"
        );
        let untouched =
            apply_step_bottom_rewrite(vec![build(168, 0), build(0, STATE_STEP_SLOW)], 120.0, 5);
        assert_eq!(
            untouched[1].avg_step, 0,
            "an interval below 10 s disables the rewrite"
        );
    }

    #[test]
    fn a_short_interval_leaves_the_pace_rows_unsettled() {
        let points = qualified_points();
        let settlement = segments_of(
            &points,
            &qualified_steps(36),
            1_000,
            0,
            240,
            120.0,
            180,
            4.0,
            5,
        );
        assert!(settlement.speed_row_states.iter().all(|state| *state == 0));
    }

    #[test]
    fn segment_json_field_order_is_the_entity_order() {
        let segment = AnalysisSegment {
            avg_speed: 2.7777777777777777,
            avg_step: 168,
            distance: 999.999,
            end_time: 61_000,
            flag: 1_000,
            id: 1,
            interval_step_model: 0,
            origin_avg_step: 168,
            speed_standard: 240,
            start_time: 1_000,
            state: 0,
        };
        assert_eq!(
            segment.to_json().to_json(),
            "{\"avgSpeed\":2.7777777777777777,\"avgStep\":168,\"distance\":999.999,\"endTime\":61000,\
             \"flag\":1000,\"id\":1,\"intervalStepModel\":0,\"originAvgStep\":168,\"speedStandard\":240,\
             \"startTime\":1000,\"state\":0}"
        );
    }
}
