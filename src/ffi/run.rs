//! The run door: the eight exports under `NativeCore.collector*`.
//!
//! The judging engine itself is `collect/` — a `Collector` value plus a boxed request/answer type
//! for each verb. This file is the parking spot for the one live run and the JSON in / JSON out
//! framing around it: parse the document, hand the run to the engine, serialize the answer back.
//! Nothing here judges anything.
//!
//! Eight exports rather than one `op`-dispatched function (the shape `session::checkpoints_json`
//! uses): the run verbs are the client's own names for distinct moments in a run — a fix arrives,
//! a tick fires, a screen goes off — and each answers a different document. A dispatch member
//! would add a string to get wrong without saving a function.

use serde::Serialize;

use crate::collect::{
    live_run, BeginRequest, Collector, FixRequest, NowRequest, RestoreRequest, ScreenStateRequest,
    TickRequest,
};

/// One answer out, or the sentence explaining why there is none.
fn answer<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|cause| error(format!("collector: {cause}")))
}

fn error(message: impl AsRef<str>) -> String {
    serde_json::json!({ "error": message.as_ref() }).to_string()
}

fn refused(what: &str, cause: serde_json::Error) -> String {
    error(format!("collector {what}: {cause}"))
}

/// Start a run: `{"nowElapsedMillis","nowWallMillis","timeIntervalSeconds"?,"fence"?}` in, a
/// [`crate::collect::Snapshot`] out.
pub fn begin_json(input: &str) -> String {
    let request: BeginRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("begin", cause),
    };
    let mut guard = live_run();
    let mut collector = Collector::new();
    collector.begin(&request);
    let snapshot = collector.snapshot();
    *guard = Some(collector);
    answer(&snapshot)
}

/// Rebuild the live run after a process death; the persisted session in, a [`crate::collect::Snapshot`] out.
pub fn restore_json(input: &str) -> String {
    let request: RestoreRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("restore", cause),
    };
    let mut guard = live_run();
    let mut collector = Collector::new();
    collector.restore(&request);
    let snapshot = collector.snapshot();
    *guard = Some(collector);
    answer(&snapshot)
}

/// Judge one fix; a [`crate::collect::FixAnswer`] out.
pub fn fix_json(input: &str) -> String {
    let request: FixRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("fix", cause),
    };
    let mut guard = live_run();
    match guard.as_mut() {
        Some(collector) => answer(&collector.fix(&request)),
        None => error("collector fix: no run"),
    }
}

/// One tick of the run clock; a [`crate::collect::TickAnswer`] out.
pub fn tick_json(input: &str) -> String {
    let request: TickRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("tick", cause),
    };
    let mut guard = live_run();
    match guard.as_mut() {
        Some(collector) => answer(&collector.tick(&request)),
        None => error("collector tick: no run"),
    }
}

/// A screen on/off broadcast; a [`crate::collect::Snapshot`] out.
pub fn screen_state_json(input: &str) -> String {
    let request: ScreenStateRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("screenState", cause),
    };
    let mut guard = live_run();
    match guard.as_mut() {
        Some(collector) => {
            collector.screen_state(&request);
            answer(&collector.snapshot())
        }
        None => error("collector screenState: no run"),
    }
}

fn clock_command(input: &str, what: &str, mut apply: impl FnMut(&mut Collector, i64)) -> String {
    let request: NowRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused(what, cause),
    };
    let mut guard = live_run();
    match guard.as_mut() {
        Some(collector) => {
            apply(collector, request.now_elapsed_millis);
            answer(&collector.snapshot())
        }
        None => error(format!("collector {what}: no run")),
    }
}

/// Freeze the run clock.
pub fn pause_json(input: &str) -> String {
    clock_command(input, "pause", |collector, now| collector.pause(now))
}

/// Continue a paused run; the paused span is not counted.
pub fn resume_json(input: &str) -> String {
    clock_command(input, "resume", |collector, now| collector.resume(now))
}

/// End the run and hand back its final [`crate::collect::Snapshot`].
pub fn finish_json(input: &str) -> String {
    clock_command(input, "finish", |collector, now| collector.finish(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The framing, end to end: a broken document is refused with a sentence, a real run walks
    /// begin → fix → finish and each answer is the engine's own document.
    #[test]
    fn the_json_surface_refuses_a_broken_document_and_answers_a_real_one() {
        assert!(begin_json("{").contains("error"));
        let started = begin_json(
            r#"{"nowElapsedMillis":1000,"nowWallMillis":1700000000000,"timeIntervalSeconds":0}"#,
        );
        assert!(started.contains(r#""status":"RUNNING""#), "{started}");
        let row = fix_json(
            r#"{"nowElapsedMillis":6000,"lat":30.5,"lng":114.4,"timestampMillis":1700000000000,
                "accuracyMeters":5.0,"satellites":9,"provider":"gps",
                "speedMetersPerSecond":3.0}"#,
        );
        assert!(row.contains(r#""rowType":0"#), "{row}");
        let finished = finish_json(r#"{"nowElapsedMillis":60000}"#);
        assert!(finished.contains(r#""status":"FINISHED""#), "{finished}");
    }
}
