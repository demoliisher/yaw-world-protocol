//! The 10-second step/speed series: one row pair per 10 **running** seconds.
//!
//! Ported from the client's `TenSecondSampler` (`TenSecondRow.kt`), which read it out of
//! `oo00oO/OooOO0O.java:228-272`. The official client writes a pair every 10 run-clock seconds —
//! the clock the pause does not advance — with the step count as the **difference between two
//! sample snapshots**, not a running total, and the distance as a window delta in metres.
//!
//! The three interval columns (`avgDiff` / `maxDiff` / `minDiff`) are constants: every one of the
//! 616 rows in the three recorded official runs carries `0 / 0 / 1000`, the "no sample" sentinel.
//! `state` is 0 for both columns at creation; the packet's segment settlement rewrites the pace
//! column's state later and never touches this one.
//!
//! The sampler is deliberately **not pause-aware**. `begin` is the only reset, so the leftover of
//! the window that was open when the run was paused folds into the first row after the resume, and
//! the wall-clock gap between those two rows contains the whole pause. The official client behaves
//! the same way — its `this.OooO0oO` only advances when a row is written — so this is not a gap to
//! fix.

use serde::{Deserialize, Serialize};

use super::analysis_queue_num;

pub const TEN_SECOND_INTERVAL_MILLIS: i64 = 10_000;

/// The "no interval sample" values the official client writes into every steps row.
pub const STEP_DIFF_AVG: f32 = 0.0;
pub const STEP_DIFF_MAX: f32 = 0.0;
pub const STEP_DIFF_MIN: f32 = 1000.0;

/// One row of `step_freq_json` (`entity/database/StepsPerTenSec`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRow {
    #[serde(default = "step_diff_avg")]
    pub avg_diff: f32,
    #[serde(default)]
    pub begin_time: i64,
    #[serde(default)]
    pub end_time: i64,
    #[serde(default)]
    pub flag: i64,
    #[serde(default)]
    pub id: i32,
    #[serde(default = "step_diff_max")]
    pub max_diff: f32,
    #[serde(default = "step_diff_min")]
    pub min_diff: f32,
    #[serde(default)]
    pub queue_num: i32,
    #[serde(default)]
    pub state: i32,
    #[serde(default)]
    pub steps_num: i32,
}

/// One row of `speed_json` (`entity/database/SpeedPerTenSec`), the same window as its [StepRow].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedRow {
    #[serde(default)]
    pub begin_time: i64,
    #[serde(default)]
    pub distance: f64,
    #[serde(default)]
    pub end_time: i64,
    #[serde(default)]
    pub flag: i64,
    #[serde(default)]
    pub id: i32,
    #[serde(default)]
    pub queue_num: i32,
    #[serde(default)]
    pub state: i32,
}

fn step_diff_avg() -> f32 {
    STEP_DIFF_AVG
}

fn step_diff_max() -> f32 {
    STEP_DIFF_MAX
}

fn step_diff_min() -> f32 {
    STEP_DIFF_MIN
}

pub struct Sampler {
    interval_millis: i64,
    step_rows: Vec<StepRow>,
    speed_rows: Vec<SpeedRow>,
    time_interval_seconds: i32,
    /// Running millisecond at which the next window closes; the first 10-second point at start.
    next_boundary_millis: i64,
    /// Running millisecond and cumulative snapshots taken when the current window opened.
    window_begin_millis: i64,
    window_steps: i64,
    window_distance: f64,
    /// Wall clock of the next row's `beginTime`: the start instant, or the last row's `endTime`.
    window_begin_wall_millis: i64,
    /// `flag`: the run's calibrated start stamp, constant for the whole run.
    flag: i64,
    active: bool,
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        Sampler {
            interval_millis: TEN_SECOND_INTERVAL_MILLIS,
            step_rows: Vec::new(),
            speed_rows: Vec::new(),
            time_interval_seconds: 0,
            next_boundary_millis: TEN_SECOND_INTERVAL_MILLIS,
            window_begin_millis: 0,
            window_steps: 0,
            window_distance: 0.0,
            window_begin_wall_millis: 0,
            flag: 0,
            active: false,
        }
    }

    /// Open the first window. At start: run clock 0, no steps, no distance, the start wall clock.
    /// After a process death: the restored run clock and distance, the current step count and the
    /// instant the process came back, with the rows already on disk spliced in front so the new
    /// window starts at the restore second.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        running_elapsed_millis: i64,
        wall_millis: i64,
        steps_so_far: i64,
        distance_meters: f64,
        flag: i64,
        step_rows: Vec<StepRow>,
        speed_rows: Vec<SpeedRow>,
        time_interval_seconds: i32,
    ) {
        self.step_rows = step_rows;
        self.speed_rows = speed_rows;
        self.time_interval_seconds = time_interval_seconds;
        self.flag = flag;
        self.window_begin_millis = running_elapsed_millis;
        self.window_begin_wall_millis = wall_millis;
        self.window_steps = steps_so_far;
        self.window_distance = distance_meters;
        self.next_boundary_millis =
            next_boundary_after(running_elapsed_millis, self.interval_millis);
        self.active = true;
    }

    /// Close the window if the run clock has passed its boundary; returns the row pair it wrote.
    ///
    /// A single call that jumps over several boundaries settles **one** window, because the
    /// sensors had no readings during the frozen span and inventing rows for it would invent
    /// increments. The boundary then moves to the next 10-second point after `running_elapsed`.
    pub fn on_elapsed(
        &mut self,
        running_elapsed_millis: i64,
        steps_so_far: i64,
        distance_meters: f64,
        now_wall_millis: i64,
        time_interval_seconds: i32,
    ) -> Option<(StepRow, SpeedRow)> {
        if !self.active || running_elapsed_millis < self.next_boundary_millis {
            return None;
        }
        let steps_delta = (steps_so_far - self.window_steps).max(0);
        let steps_num = steps_delta.min(i32::MAX as i64) as i32;
        let distance_delta = (distance_meters - self.window_distance).max(0.0);
        let start_wall = self.window_begin_wall_millis;
        let end_wall = now_wall_millis.max(start_wall);
        let row_id = self.step_rows.len() as i32 + 1;
        let queue_num = analysis_queue_num(running_elapsed_millis / 1_000, time_interval_seconds);

        let steps = StepRow {
            avg_diff: STEP_DIFF_AVG,
            begin_time: start_wall,
            end_time: end_wall,
            flag: self.flag,
            id: row_id,
            max_diff: STEP_DIFF_MAX,
            min_diff: STEP_DIFF_MIN,
            queue_num,
            state: 0,
            steps_num,
        };
        let speed = SpeedRow {
            begin_time: start_wall,
            distance: distance_delta,
            end_time: end_wall,
            flag: self.flag,
            id: row_id,
            queue_num,
            state: 0,
        };
        self.step_rows.push(steps.clone());
        self.speed_rows.push(speed.clone());

        self.time_interval_seconds = time_interval_seconds;
        self.window_begin_millis = running_elapsed_millis;
        self.window_begin_wall_millis = end_wall;
        self.window_steps = steps_so_far;
        self.window_distance = distance_meters;
        self.next_boundary_millis =
            next_boundary_after(running_elapsed_millis, self.interval_millis);
        Some((steps, speed))
    }

    pub fn step_rows(&self) -> &[StepRow] {
        &self.step_rows
    }

    pub fn speed_rows(&self) -> &[SpeedRow] {
        &self.speed_rows
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

/// `TenSecondSampler.nextBoundaryAfter`: the first interval boundary strictly after `running`.
fn next_boundary_after(running_elapsed_millis: i64, interval_millis: i64) -> i64 {
    (running_elapsed_millis / interval_millis + 1) * interval_millis
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sampler() -> Sampler {
        let mut sampler = Sampler::new();
        sampler.begin(0, 1_000, 0, 0.0, 1_000, Vec::new(), Vec::new(), 0);
        sampler
    }

    #[test]
    fn nothing_is_written_before_the_first_boundary() {
        let mut sampler = sampler();
        assert!(sampler.on_elapsed(9_999, 12, 30.0, 10_999, 0).is_none());
        assert!(sampler.step_rows().is_empty());
    }

    #[test]
    fn the_first_row_closes_at_ten_running_seconds() {
        let mut sampler = sampler();
        let (steps, speed) = sampler.on_elapsed(10_000, 12, 30.0, 11_000, 0).unwrap();
        assert_eq!(steps.steps_num, 12);
        assert_eq!(steps.id, 1);
        assert_eq!(steps.begin_time, 1_000);
        assert_eq!(steps.end_time, 11_000);
        assert_eq!(speed.distance, 30.0);
        assert_eq!(speed.id, 1);
        assert_eq!(
            (steps.avg_diff, steps.max_diff, steps.min_diff),
            (0.0, 0.0, 1000.0)
        );
    }

    #[test]
    fn the_window_delta_is_a_difference_not_a_total() {
        let mut sampler = sampler();
        sampler.on_elapsed(10_000, 40, 100.0, 11_000, 0).unwrap();
        let (steps, speed) = sampler.on_elapsed(20_000, 55, 130.0, 21_000, 0).unwrap();
        assert_eq!(steps.steps_num, 15);
        assert_eq!(speed.distance, 30.0);
        assert_eq!(steps.begin_time, 11_000);
    }

    #[test]
    fn a_counter_that_went_backwards_writes_zero_rather_than_a_negative_delta() {
        let mut sampler = sampler();
        sampler.on_elapsed(10_000, 40, 100.0, 11_000, 0).unwrap();
        let (steps, speed) = sampler.on_elapsed(20_000, 3, 10.0, 21_000, 0).unwrap();
        assert_eq!(steps.steps_num, 0);
        assert_eq!(speed.distance, 0.0);
    }

    /// A frozen process jumps over three boundaries; the official client's timer would have fired
    /// three times, but there were no readings, so exactly one row is written and the boundary
    /// moves past the jump.
    #[test]
    fn one_jump_over_several_boundaries_settles_exactly_one_window() {
        let mut sampler = sampler();
        sampler.on_elapsed(35_000, 42, 90.0, 36_000, 0).unwrap();
        assert_eq!(sampler.step_rows().len(), 1);
        assert!(sampler.on_elapsed(35_500, 45, 95.0, 36_500, 0).is_none());
        assert!(sampler.on_elapsed(40_000, 50, 100.0, 41_000, 0).is_some());
    }

    #[test]
    fn queue_num_follows_the_rule_interval_from_the_row_end() {
        let mut sampler = Sampler::new();
        sampler.begin(0, 0, 0, 0.0, 0, Vec::new(), Vec::new(), 30);
        let mut numbers = Vec::new();
        for step in 1..=9 {
            let elapsed = step * 10_000;
            let (row, _) = sampler.on_elapsed(elapsed, 0, 0.0, elapsed, 30).unwrap();
            numbers.push(row.queue_num);
        }
        // 10 s, 20 s stay in segment 0; 30 s..50 s are segment 1; 60 s..80 s segment 2; 90 s back
        // to 3. The row that lands exactly on a boundary already belongs to the next segment.
        assert_eq!(numbers, vec![0, 0, 1, 1, 1, 2, 2, 2, 3]);
    }

    #[test]
    fn a_rule_without_a_usable_interval_keeps_every_row_in_segment_zero() {
        let mut sampler = Sampler::new();
        sampler.begin(0, 0, 0, 0.0, 0, Vec::new(), Vec::new(), 5);
        let (row, _) = sampler.on_elapsed(90_000, 0, 0.0, 90_000, 5).unwrap();
        assert_eq!(row.queue_num, 0);
    }

    /// The restored rows keep their own ids and the next row continues the sequence.
    #[test]
    fn restored_rows_keep_their_numbering() {
        let mut sampler = Sampler::new();
        let restored_steps = vec![StepRow {
            avg_diff: 0.0,
            begin_time: 0,
            end_time: 10_000,
            flag: 7,
            id: 1,
            max_diff: 0.0,
            min_diff: 1000.0,
            queue_num: 0,
            state: 0,
            steps_num: 9,
        }];
        let restored_speeds = vec![SpeedRow {
            begin_time: 0,
            distance: 12.0,
            end_time: 10_000,
            flag: 7,
            id: 1,
            queue_num: 0,
            state: 0,
        }];
        sampler.begin(
            12_000,
            5_000,
            0,
            12.0,
            7,
            restored_steps,
            restored_speeds,
            0,
        );
        let (row, _) = sampler.on_elapsed(20_000, 5, 18.0, 6_000, 0).unwrap();
        assert_eq!(row.id, 2);
        assert_eq!(row.begin_time, 5_000);
    }
}
