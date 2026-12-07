//! The 10-second series: `step_freq_json` and `speed_json`.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/run/track/TenSecondRow.kt`
//! (`StepsPerTenSec`, `SpeedPerTenSec`) and `.../track/RowSeries.kt` (`queueNumAt`).
//!
//! Every row's keys are written in dictionary order, which is what a real recording carries: the
//! official client serialises its row entities through a sorted map, so `avgDiff` opens a steps row
//! and `beginTime` opens a pace row.

use serde::Deserialize;

use super::json::{JObj, JVal};
use super::rows::RowPoint;
use super::MIN_ANALYSIS_SEGMENT_SECONDS;

/// One 10-second window as it reaches the packet: the distance increment and the step increment.
///
/// The client records one of these per 10 running seconds; the packet layer adds the step-interval
/// jitter, the `queueNum` each row saw at write time, and the settlement state of the pace row.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub distance: f64,
    pub steps_num: i32,
    pub begin_time: i64,
    pub end_time: i64,
    /// The row's own `id` and `flag` columns as the client keeps them. When absent this row
    /// writes the row number and the constant `flagMillis`; when the client passes the values it
    /// stored, `step_freq_json` / `speed_json` match its on-disk rows byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag: Option<i64>,
}

/// One `step_freq_json` row as the client stores it (`StepsPerTenSec`): Gson's field spellings,
/// extra columns (`avgDiff`/`maxDiff`/`minDiff`/`state`) ignored.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepsRow {
    pub begin_time: i64,
    pub end_time: i64,
    pub flag: i64,
    /// 0 = the row was never numbered, the stored rows' constant; the packet then writes the row
    /// number, the same default the old Kotlin chain kept.
    pub id: i32,
    #[serde(default)]
    pub queue_num: i32,
    pub steps_num: i32,
}

/// One `speed_json` row as the client stores it (`SpeedPerTenSec`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedRow {
    pub begin_time: i64,
    pub distance: f64,
    pub end_time: i64,
    pub flag: i64,
    pub id: i32,
    #[serde(default)]
    pub queue_num: i32,
}

/// The client's two column arrays → one `Window` per 10-second row: the projection
/// `CoreRunPacket.windowsOf` used to make in Kotlin, moved here so the two shapes cannot drift.
///
/// The projection only holds when the two series are the same windows — both are hard
/// conditions, either one refuses the whole packet rather than sending an "almost" table:
///
/// - the columns must be the same length: a window writes both rows at once;
/// - a window's `beginTime`/`endTime`/`flag`/`id` must agree across the columns: one window
///   writes one set of those values.
pub fn windows_of_pairs(steps: &[StepsRow], speeds: &[SpeedRow]) -> Result<Vec<Window>, String> {
    if steps.len() != speeds.len() {
        return Err(format!(
            "step_freq_json has {} rows but speed_json has {}",
            steps.len(),
            speeds.len()
        ));
    }
    let mut windows = Vec::with_capacity(steps.len());
    for (index, (step, speed)) in steps.iter().zip(speeds.iter()).enumerate() {
        if step.begin_time != speed.begin_time || step.end_time != speed.end_time {
            return Err(format!("window {index}: beginTime/endTime differ between the columns"));
        }
        if step.flag != speed.flag || step.id != speed.id {
            return Err(format!("window {index}: flag/id differ between the columns"));
        }
        windows.push(Window {
            distance: speed.distance,
            steps_num: step.steps_num,
            begin_time: step.begin_time,
            end_time: step.end_time,
            // `id = 0` is "not numbered yet": stored rows carry 0 constantly, and the default
            // branch (the row number) is then the normal path.
            id: (step.id > 0).then_some(step.id),
            flag: Some(step.flag),
        });
    }
    Ok(windows)
}

/// Both series of one snapshot, always the same length and the same window order.
pub struct TenSecondRows {
    pub steps: Vec<JObj>,
    pub speeds: Vec<JObj>,
}

impl TenSecondRows {
    pub fn steps_json(&self) -> String {
        super::json::array_of(&self.steps)
    }

    pub fn speeds_json(&self) -> String {
        super::json::array_of(&self.speeds)
    }

    /// Distances of the pace rows in order, which is what the calorie accumulator sums.
    pub fn distances(&self) -> Vec<f64> {
        self.speeds
            .iter()
            .map(|row| row.float("distance"))
            .collect()
    }
}

/// `queueNumAt`: the segment counter's value at the moment a 10-second row was written. The row
/// after a switch already sees the advanced number, so this is one row ahead of the crossing row.
pub fn queue_num_at(points: &[RowPoint], wall_millis: i64, time_interval_seconds: i32) -> i32 {
    if time_interval_seconds < MIN_ANALYSIS_SEGMENT_SECONDS || points.is_empty() {
        return 0;
    }
    if let Some(next) = points
        .iter()
        .find(|point| point.timestamp_millis > wall_millis)
    {
        return next.queue_num;
    }
    let mut anchor = 0;
    for index in 0..points.len() - 1 {
        if points[index + 1].queue_num != points[index].queue_num {
            anchor = points[index].total_time;
        }
    }
    let last = &points[points.len() - 1];
    last.queue_num + i32::from(last.total_time - anchor >= time_interval_seconds as i64)
}

/// `RunReportBuilder.tenSecondRowsOf`: rows keep their own `beginTime`/`endTime`/`stepsNum`, and
/// pick up the segment number and (for pace rows) the state the settlement assigned them.
pub fn ten_second_rows_of(
    windows: &[Window],
    flag_millis: i64,
    time_interval_seconds: i32,
    points: &[RowPoint],
    speed_row_states: &[i32],
) -> TenSecondRows {
    let settled_state = time_interval_seconds >= MIN_ANALYSIS_SEGMENT_SECONDS;
    let mut steps = Vec::with_capacity(windows.len());
    let mut speeds = Vec::with_capacity(windows.len());
    for (index, window) in windows.iter().enumerate() {
        let queue_num = queue_num_at(points, window.end_time, time_interval_seconds);
        // The `id` / `flag` defaults are the rows this crate fabricates itself: row numbers start at 1
        // (a real record's row primary key is never 0) and `flag` is the constant `flagMillis` throughout.
        let row_id = window.id.unwrap_or(index as i32 + 1) as i64;
        let row_flag = window.flag.unwrap_or(flag_millis);
        // The official client never fills the three interval columns: every real row is
        // `avgDiff 0`, `maxDiff 0`, `minDiff 1000`, the "no sample" sentinel.
        let mut step_row = JObj::new();
        step_row
            .put("avgDiff", JVal::F32(STEP_DIFF_AVG))
            .put("beginTime", JVal::Int(window.begin_time))
            .put("endTime", JVal::Int(window.end_time))
            .put("flag", JVal::Int(row_flag))
            .put("id", JVal::Int(row_id))
            .put("maxDiff", JVal::F32(STEP_DIFF_MAX))
            .put("minDiff", JVal::F32(STEP_DIFF_MIN))
            .put("queueNum", JVal::Int(queue_num as i64))
            .put("state", JVal::Int(0))
            .put("stepsNum", JVal::Int(window.steps_num as i64));
        steps.push(step_row);

        let state = if settled_state {
            speed_row_states.get(index).copied().unwrap_or(0)
        } else {
            0
        };
        let mut speed_row = JObj::new();
        speed_row
            .put("beginTime", JVal::Int(window.begin_time))
            .put("distance", JVal::F64(window.distance))
            .put("endTime", JVal::Int(window.end_time))
            .put("flag", JVal::Int(row_flag))
            .put("id", JVal::Int(row_id))
            .put("queueNum", JVal::Int(queue_num as i64))
            .put("state", JVal::Int(state as i64));
        speeds.push(speed_row);
    }
    TenSecondRows { steps, speeds }
}

/// The three interval columns of a steps row, as the official client writes them: it never derives
/// an interval from the window's step count, so every row carries the no-sample sentinel.
pub const STEP_DIFF_MAX: f32 = 0.0;
pub const STEP_DIFF_MIN: f32 = 1000.0;
pub const STEP_DIFF_AVG: f32 = 0.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn window(distance: f64, steps_num: i32, begin: i64, end: i64) -> Window {
        Window {
            distance,
            steps_num,
            begin_time: begin,
            end_time: end,
            id: None,
            flag: None,
        }
    }

    fn point(timestamp_millis: i64, total_time: i64, total_dis: f64) -> RowPoint {
        RowPoint {
            index: 0,
            timestamp_millis,
            total_time,
            total_dis,
            queue_num: 0,
            altitude_meters: 0.0,
        }
    }

    /// The official client writes the three interval columns as constants on every row, from the
    /// empty window to the fattest one: `avgDiff 0`, `maxDiff 0`, `minDiff 1000`.
    #[test]
    fn the_interval_columns_are_the_official_constants() {
        let windows: Vec<Window> = [0, 1, 17, 33]
            .iter()
            .enumerate()
            .map(|(index, steps)| {
                window(
                    28.0,
                    *steps,
                    index as i64 * 10_000,
                    index as i64 * 10_000 + 10_000,
                )
            })
            .collect();
        let points = vec![point(0, 0, 0.0)];
        let rows = ten_second_rows_of(&windows, 1_730_999_000_000, 30, &points, &[0, 0, 0, 0]);
        for row in &rows.steps {
            assert_eq!(row.float("avgDiff"), 0.0);
            assert_eq!(row.float("maxDiff"), 0.0);
            assert_eq!(row.float("minDiff"), 1000.0);
        }
    }

    #[test]
    fn queue_num_reads_the_next_row_and_carries_one_past_the_end() {
        let points = vec![
            point(1_000, 0, 0.0),
            point(11_000, 10, 30.0),
            RowPoint {
                index: 2,
                timestamp_millis: 31_000,
                total_time: 30,
                total_dis: 90.0,
                queue_num: 1,
                altitude_meters: 0.0,
            },
            RowPoint {
                index: 3,
                timestamp_millis: 41_000,
                total_time: 40,
                total_dis: 120.0,
                queue_num: 1,
                altitude_meters: 0.0,
            },
        ];
        assert_eq!(queue_num_at(&points, 1_000, 30), 0);
        assert_eq!(
            queue_num_at(&points, 20_000, 30),
            1,
            "the row after the switch already carries 1"
        );
        // Past the last point: the anchor is the row before the last switch (total_time 10), and
        // 40 - 10 >= 30, so the counter has moved on by one.
        assert_eq!(queue_num_at(&points, 90_000, 30), 2);
        assert_eq!(queue_num_at(&points, 90_000, 5), 0);
    }

    #[test]
    fn rows_carry_the_state_the_settlement_assigned() {
        let windows = vec![
            window(30.0, 18, 0, 10_000),
            window(31.0, 19, 10_000, 20_000),
        ];
        let points = vec![point(0, 0, 0.0)];
        let rows = ten_second_rows_of(&windows, 1_730_999_000_000, 30, &points, &[0, 2]);
        assert_eq!(rows.speeds[0].int("state"), 0);
        assert_eq!(rows.speeds[1].int("state"), 2);
        assert_eq!(rows.steps[0].int("state"), 0);
        assert_eq!(rows.steps[1].int("state"), 0);
        assert_eq!(rows.distances(), vec![30.0, 31.0]);
    }

    /// A run whose rows were never settled (`timeIntervalSeconds` under the 10 s floor) writes 0,
    /// not a pending marker: no real `speed_json` row carries a state other than 0 or 2.
    #[test]
    fn an_unsettled_run_writes_state_zero() {
        let windows = vec![window(30.0, 18, 0, 10_000)];
        let points = vec![point(0, 0, 0.0)];
        let rows = ten_second_rows_of(&windows, 1_730_999_000_000, 0, &points, &[2]);
        assert_eq!(rows.speeds[0].int("state"), 0);
    }

    /// Row keys are dictionary-ordered, keyed from 1, and both series agree on `id` and `flag`.
    #[test]
    fn rows_are_sorted_by_key_and_counted_from_one() {
        let windows = vec![
            window(30.0, 18, 0, 10_000),
            window(31.0, 19, 10_000, 20_000),
        ];
        let points = vec![point(0, 0, 0.0)];
        let rows = ten_second_rows_of(&windows, 1_730_999_000_000, 30, &points, &[0, 0]);
        assert_eq!(
            rows.steps[0].keys(),
            vec![
                "avgDiff",
                "beginTime",
                "endTime",
                "flag",
                "id",
                "maxDiff",
                "minDiff",
                "queueNum",
                "state",
                "stepsNum"
            ]
        );
        assert_eq!(
            rows.speeds[1].keys(),
            vec![
                "beginTime",
                "distance",
                "endTime",
                "flag",
                "id",
                "queueNum",
                "state"
            ]
        );
        assert_eq!(rows.steps[0].int("id"), 1);
        assert_eq!(rows.speeds[1].int("id"), 2);
        assert_eq!(rows.speeds[0].int("flag"), 1_730_999_000_000);
    }

    /// The client's stored rows carry their own `id` and `flag`; when the request spells them out
    /// the two series rows must copy those values instead of the row number and `flagMillis`, which
    /// is what makes the core's packet identical to the one the Kotlin chain builds from the same
    /// rows.
    #[test]
    fn a_window_carrying_its_own_id_and_flag_keeps_them() {
        let windows = vec![
            Window {
                distance: 30.0,
                steps_num: 18,
                begin_time: 0,
                end_time: 10_000,
                id: Some(1575),
                flag: Some(7),
            },
            Window {
                distance: 31.0,
                steps_num: 19,
                begin_time: 10_000,
                end_time: 20_000,
                id: Some(1576),
                flag: Some(7),
            },
        ];
        let points = vec![point(0, 0, 0.0)];
        let rows = ten_second_rows_of(&windows, 1_730_999_000_000, 30, &points, &[0, 0]);
        assert_eq!(rows.steps[0].int("id"), 1575);
        assert_eq!(rows.steps[1].int("id"), 1576);
        assert_eq!(rows.speeds[1].int("id"), 1576);
        assert_eq!(rows.steps[1].int("flag"), 7);
        assert_eq!(rows.speeds[0].int("flag"), 7);
    }

    fn step_row(begin: i64, end: i64, flag: i64, id: i32, steps_num: i32) -> StepsRow {
        StepsRow { begin_time: begin, end_time: end, flag, id, queue_num: 0, steps_num }
    }

    fn speed_row(begin: i64, end: i64, flag: i64, id: i32, distance: f64) -> SpeedRow {
        SpeedRow { begin_time: begin, distance, end_time: end, flag, id, queue_num: 0 }
    }

    /// The stored column pairs merge into the same windows the Kotlin projection produced, and a
    /// never-numbered row (`id = 0`, the stored constant) falls back to the row number.
    #[test]
    fn the_two_stored_columns_merge_into_windows() {
        let steps = vec![
            step_row(0, 10_000, 7, 0, 18),
            step_row(10_000, 20_000, 7, 1576, 19),
        ];
        let speeds = vec![
            speed_row(0, 10_000, 7, 0, 30.0),
            speed_row(10_000, 20_000, 7, 1576, 31.0),
        ];
        let windows = windows_of_pairs(&steps, &speeds).expect("the columns agree");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].distance, 30.0);
        assert_eq!(windows[0].steps_num, 18);
        assert_eq!(windows[0].id, None, "the stored 0 falls back to the row number");
        assert_eq!(windows[0].flag, Some(7));
        assert_eq!(windows[1].id, Some(1576));
    }

    /// The two hard conditions: unequal lengths and per-window column disagreement both refuse
    /// the whole projection — the packet is never built from an "almost" table.
    #[test]
    fn a_self_contradicting_column_pair_is_refused() {
        let steps = vec![step_row(0, 10_000, 7, 0, 18)];
        assert!(windows_of_pairs(&steps, &[]).is_err());
        let speeds = vec![speed_row(0, 10_000, 7, 0, 30.0)];
        assert!(windows_of_pairs(&steps, &speeds).is_ok());
        let disagreeing = vec![speed_row(1_000, 10_000, 7, 0, 30.0)];
        assert!(windows_of_pairs(&steps, &disagreeing).is_err());
        let wrong_flag = vec![speed_row(0, 10_000, 8, 0, 30.0)];
        assert!(windows_of_pairs(&steps, &wrong_flag).is_err());
        let wrong_id = vec![speed_row(0, 10_000, 7, 5, 30.0)];
        assert!(windows_of_pairs(&steps, &wrong_id).is_err());
    }
}
