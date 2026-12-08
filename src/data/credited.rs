//! The server's credited-mileage semantics, ported from the client's
//! `data/run/CreditedMileage.kt` plus the record-validity window read it sat on
//! (`SchoolModState`'s `coversStart` / `isInvalidRun`).
//!
//! The rule the server applies, as the client established it: a single run first passes the
//! floor (`minDistance` — below it scores nothing), and the valid runs of one calendar day
//! **share** the daily cap (`dayGoal`): the day's runs in start order each take what is left of
//! one budget, so the second run of a day is measured against the remainder, never against the
//! cap again. An invalid record scores 0 and does not spend the day's budget. "Invalid" is the
//! server's own `complete == false`, or a run whose **start** sits outside every `validTime`
//! window the mod carries (only the start is judged — the same reading the submission chain
//! applies; a mod without windows imposes none).
//!
//! Porting notes, where the Kotlin original left a seam:
//!
//! - **Timezone.** Kotlin grouped days in `ZoneId.systemDefault()`. Core has no timezone
//!   database, so the caller passes `zoneOffsetSeconds` (the device's current UTC offset) and
//!   the day split is plain fixed-offset arithmetic. China has no DST, so one offset for every
//!   row is exact there; a DST zone would misplace the runs inside its shift hours.
//! - **A missing mod is tolerated, not an error.** The history page re-derives its numbers as
//!   soon as the mod arrives, and before that it must still render: blank or unparsable text
//!   reads as "no bounds, no windows" (no truncation, only `complete` can invalidate), the
//!   reading `CreditedMileage.boundsOf` and `isInvalidRun` gave it. This is deliberately
//!   softer than [`crate::session::school::parse_mod`], which fast-fails on a partial mod.

/// The rule's two truncation levels; `0` means the level is absent — nothing to truncate on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bounds {
    pub min_meters: i64,
    pub cap_meters: i64,
}

/// One record's credited input; an invalid record scores 0 and spends no day budget.
#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub start_millis: i64,
    pub distance_meters: i64,
    pub invalid: bool,
}

/// The credited rule as the history and today paths read it out of the mod text: the two
/// truncation levels, the `validTime` windows and the `validDate` season, all optional.
#[derive(Debug, Clone, Default)]
pub struct CreditedRule {
    pub bounds: Bounds,
    /// Windows as seconds-of-day, both edges inclusive (`"06:00:00"` → 21600).
    pub valid_time: Vec<(i64, i64)>,
    /// The scored-run season (`validDate`), both calendar days inclusive. Absent when the rule
    /// predates the field.
    pub season: Option<Season>,
}

/// The scored-run season (`validDate`) as epoch days, both edges inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Season {
    pub start_day: i64,
    pub end_day: i64,
}

/// Days from 1970-01-01 to a civil date (Howard Hinnant's `days_from_civil`). Module level so
/// the season parser and the calendar-pinning tests share one formula.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Strict `YYYY-MM-DD` → epoch day, with the real-calendar check. Kotlin's `LocalDate.parse`
/// (ISO_LOCAL_DATE) demands exactly this shape and throws on anything else — `2026-9-15`,
/// a wrong separator, `2026-02-30` all refuse — so the ported read refuses too instead of
/// guessing a boundary. The same shape rule the simulator's preview already applies.
pub fn date_string_to_day(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: i64 = text.get(5..7)?.parse().ok()?;
    let day: i64 = text.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || day < 1 {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if day > month_days[(month - 1) as usize] {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// The rule out of the mod text, leniently: blank or unparsable text, a missing `policy` object or
/// missing fields all read as "absent" (`0` bounds, no windows) — never an error. The client the
/// semantics are ported from read a blank text the same way (`boundsOf` early-returned an empty
/// `Bounds`, and its caller's `runCatching` reduced an unparsable text to the same), while a
/// window with a malformed clock string is refused: the Kotlin original had no reading for one
/// at all. `sex` indexes `distanceBandBySex` the way the server does (0 female, 1 male).
///
/// The mod's `policy` is the folded consumer-shaped object the mods repository publishes; the
/// windows come off `timeWindows` and the season off `semesterWindows[0]` (newest first) —
/// campus-level config, one read serves every sex.
pub fn rule_from_mod_text(text: &str, sex: usize) -> Result<CreditedRule, String> {
    let mut rule = CreditedRule::default();
    let text = text.trim();
    if text.is_empty() {
        return Ok(rule);
    }
    let root: serde_json::Value = match serde_json::from_str(text) {
        Ok(root) => root,
        Err(_) => return Ok(rule), // an unparsable text truncates nothing, the client's reading
    };
    let policy = root.get("policy").filter(|policy| policy.is_object());
    if let Some(policy) = policy {
        let distances = policy
            .get("distanceBandBySex")
            .and_then(serde_json::Value::as_array)
            .and_then(|bands| bands.get(sex));
        // Gson's `asInt` / `asDouble.toInt()` truncate; so does the cast, for the positives
        // a distance or a goal is.
        rule.bounds.min_meters = distances
            .and_then(|band| band.get(0))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0) as i64;
        rule.bounds.cap_meters = distances
            .and_then(|band| band.get(1))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0) as i64;
    }
    let windows = policy
        .and_then(|policy| policy.get("timeWindows"))
        .and_then(serde_json::Value::as_array);
    if let Some(windows) = windows {
        for (index, span) in windows.iter().enumerate() {
            let pair = span.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
                format!("timeWindows[{index}] is not [\"HH:mm:ss\",\"HH:mm:ss\"]")
            })?;
            match clock_pair(pair) {
                Some(pair) => rule.valid_time.push(pair),
                None => return Err("timeWindows span is not [\"HH:mm:ss\",\"HH:mm:ss\"]".to_string()),
            }
        }
    }
    // The season off the head of `semesterWindows` (newest first), strict: a malformed date
    // string is refused, the way the client's `LocalDate.parse` would have thrown on it.
    if let Some(span) = policy
        .and_then(|policy| policy.get("semesterWindows"))
        .and_then(serde_json::Value::as_array)
        .and_then(|windows| windows.first())
    {
        let pair = span.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
            "semesterWindows[0] is not [\"YYYY-MM-DD\",\"YYYY-MM-DD\"]".to_string()
        })?;
        let start = pair.first().and_then(serde_json::Value::as_str).unwrap_or("");
        let end = pair.get(1).and_then(serde_json::Value::as_str).unwrap_or("");
        let (start_day, end_day) = match (date_string_to_day(start), date_string_to_day(end)) {
            (Some(s), Some(e)) => (s, e),
            _ => return Err("semesterWindows[0] is not [\"YYYY-MM-DD\",\"YYYY-MM-DD\"]".to_string()),
        };
        rule.season = Some(Season { start_day, end_day });
    }
    Ok(rule)
}

/// One `timeWindows` span, positional `["HH:mm:ss","HH:mm:ss"]`, as seconds-of-day; both edges
/// kept.
fn clock_pair(pair: &[serde_json::Value]) -> Option<(i64, i64)> {
    let seconds = |value: &serde_json::Value| -> Option<i64> {
        let text = value.as_str()?;
        let mut parts = text.splitn(3, ':');
        let hour: i64 = parts.next()?.parse().ok()?;
        let minute: i64 = parts.next()?.parse().ok()?;
        let second: i64 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || hour < 0 || hour > 23 || minute < 0 || minute > 59 || second < 0 || second > 59 {
            return None;
        }
        Some(hour * 3600 + minute * 60 + second)
    };
    Some((seconds(pair.first()?)?, seconds(pair.get(1)?)?))
}

/// Does the run's start fall inside one `validTime` window? `None` when the rule carries no
/// window (no threshold to fail on), `Some(false)` when the start misses every window — the
/// exact `coversStart` tri-state. `zone_offset_seconds` is the device's UTC offset.
pub fn covers_start(rule: &CreditedRule, start_millis: i64, zone_offset_seconds: i64) -> Option<bool> {
    if rule.valid_time.is_empty() {
        return None;
    }
    let time_of_day = time_of_day_seconds(start_millis, zone_offset_seconds);
    Some(rule.valid_time.iter().any(|(start, end)| time_of_day >= *start && time_of_day <= *end))
}

/// Does the run's start fall inside the scored-run season (`validDate`)? Both calendar days
/// inclusive. `None` when the rule carries no season — the same reading [`covers_start`] gives
/// a missing window. The day is taken in the caller's fixed offset.
pub fn covers_season(rule: &CreditedRule, start_millis: i64, zone_offset_seconds: i64) -> Option<bool> {
    let season = rule.season?;
    let day = local_epoch_day(start_millis, zone_offset_seconds);
    Some(day >= season.start_day && day <= season.end_day)
}

/// A record the server keeps out of the mileage: not `complete`, or starting outside every
/// window. A rule without windows only reads `complete` — the `isInvalidRun` reading.
pub fn invalid_run(complete: bool, rule: &CreditedRule, start_millis: i64, zone_offset_seconds: i64) -> bool {
    if !complete {
        return true;
    }
    covers_start(rule, start_millis, zone_offset_seconds) == Some(false)
}

/// Local time-of-day as seconds, through the caller's fixed offset. Matches
/// `Instant.atZone(zone).toLocalTime()` for any fixed-offset zone.
fn time_of_day_seconds(start_millis: i64, zone_offset_seconds: i64) -> i64 {
    let local_millis = start_millis + zone_offset_seconds * 1000;
    local_millis.rem_euclid(86_400_000) / 1000
}

/// The local calendar day a start falls on, as a day count — the day group the cap is spent in.
fn local_epoch_day(start_millis: i64, zone_offset_seconds: i64) -> i64 {
    (start_millis + zone_offset_seconds * 1000).div_euclid(86_400_000)
}

/// Single-record level: an invalid record or a run below the floor scores 0; otherwise the run
/// scores its full distance — the day cap is applied by [`of_days`] against the day's remainder.
pub fn single(distance_meters: i64, invalid: bool, bounds: &Bounds) -> i64 {
    if invalid {
        return 0;
    }
    if bounds.min_meters > 0 && distance_meters < bounds.min_meters {
        return 0;
    }
    distance_meters
}

/// The credited mileage of every row, keyed the way the caller sent the rows in. Each calendar
/// day (in the caller's offset) spends its own budget, its valid runs in start order: the
/// applied value is the single-record level clipped to what is left of the cap. When two runs
/// of a day both overrun the cap the order changes who shows the remainder, never the sum.
pub fn of_days<'a>(rows: &'a [Row], bounds: &Bounds, zone_offset_seconds: i64) -> Vec<(&'a str, i64)> {
    let mut credited = Vec::with_capacity(rows.len());
    let mut by_day: Vec<(i64, usize)> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| (local_epoch_day(row.start_millis, zone_offset_seconds), index))
        .collect();
    // Stable sort so a day's rows keep the caller's order at equal start times, the way
    // Kotlin's `sortedBy` did before the group step.
    by_day.sort_by_key(|(day, _)| *day);
    let mut day_groups: Vec<(i64, Vec<usize>)> = Vec::new();
    for (day, index) in by_day {
        match day_groups.last_mut() {
            Some((last_day, indexes)) if *last_day == day => indexes.push(index),
            _ => day_groups.push((day, vec![index])),
        }
    }
    for (_, indexes) in day_groups {
        let mut indexes = indexes;
        indexes.sort_by_key(|&index| rows[index].start_millis);
        let mut remaining = if bounds.cap_meters > 0 { bounds.cap_meters } else { i64::MAX };
        for index in indexes {
            let row = &rows[index];
            let applied = single(row.distance_meters, row.invalid, bounds).min(remaining);
            credited.push((row.id.as_str(), applied));
            remaining -= applied;
        }
    }
    credited
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFSET_SECONDS: i64 = 8 * 3600; // UTC+8, the device zone the client runs in

    /// `2026-12-06T<time>` in UTC+8, as epoch millis — the JVM fixture's `at()` with the zone
    /// pinned instead of taken from `systemDefault()`.
    fn at(time: &str) -> i64 {
        let mut parts = time.split(':');
        let hour: i64 = parts.next().unwrap().parse().unwrap();
        let minute: i64 = parts.next().unwrap().parse().unwrap();
        let second: i64 = parts.next().unwrap_or("0").parse().unwrap();
        let day_start = days_from_civil(2026, 12, 6) * 86_400_000;
        day_start - OFFSET_SECONDS * 1000 + (hour * 3600 + minute * 60 + second) * 1000
    }

    fn mod_text() -> String {
        r#"{"policy":{
            "paceBand":[2.17,10.0],"cadenceBand":[60,300],
            "distanceBandBySex":[[1000,5000.0],[1500,8000.0]]
        }}"#
        .to_string()
    }

    fn rule(text: &str, sex: usize) -> CreditedRule {
        rule_from_mod_text(text, sex).expect("the fixture mod parses")
    }

    #[test]
    fn bounds_come_from_the_requested_sex_side() {
        assert_eq!(rule(&mod_text(), 0).bounds, Bounds { min_meters: 1000, cap_meters: 5000 });
        assert_eq!(rule(&mod_text(), 1).bounds, Bounds { min_meters: 1500, cap_meters: 8000 });
        assert_eq!(rule("", 1).bounds, Bounds::default());
    }

    #[test]
    fn a_single_run_below_the_floor_or_invalid_scores_nothing() {
        let bounds = Bounds { min_meters: 1500, cap_meters: 8000 };
        assert_eq!(single(1499, false, &bounds), 0);
        assert_eq!(single(9000, true, &bounds), 0);
        assert_eq!(single(9000, false, &bounds), 9000);
    }

    /// 真机上 12.06 的两条：6.76 + 5.10，服务端当天只给 8.00。
    #[test]
    fn two_runs_on_one_day_share_the_cap_in_start_order() {
        let rows = vec![
            Row { id: "afternoon".into(), start_millis: at("15:55:00"), distance_meters: 5100, invalid: false },
            Row { id: "morning".into(), start_millis: at("13:36:00"), distance_meters: 6760, invalid: false },
        ];
        let credited = of_days(&rows, &Bounds { min_meters: 1500, cap_meters: 8000 }, OFFSET_SECONDS);
        assert_eq!(credited, vec![("morning", 6760), ("afternoon", 1240)]);
        assert_eq!(credited.iter().map(|(_, v)| v).sum::<i64>(), 8000);
    }

    #[test]
    fn an_invalid_run_does_not_spend_the_days_budget() {
        let rows = vec![
            Row { id: "void".into(), start_millis: at("03:28:00"), distance_meters: 8720, invalid: true },
            Row { id: "good".into(), start_millis: at("13:36:00"), distance_meters: 5100, invalid: false },
        ];
        let credited = of_days(&rows, &Bounds { min_meters: 1500, cap_meters: 8000 }, OFFSET_SECONDS);
        assert_eq!(credited, vec![("void", 0), ("good", 5100)]);
    }

    #[test]
    fn another_day_gets_its_own_budget() {
        let rows = vec![
            Row { id: "d1".into(), start_millis: at("13:36:00"), distance_meters: 9000, invalid: false },
            Row { id: "d2".into(), start_millis: at("13:36:00") + 86_400_000, distance_meters: 9000, invalid: false },
        ];
        let credited = of_days(&rows, &Bounds { min_meters: 1500, cap_meters: 8000 }, OFFSET_SECONDS);
        assert_eq!(credited, vec![("d1", 8000), ("d2", 8000)]);
    }

    #[test]
    fn the_window_read_mirrors_covers_start() {
        let text = r#"{"policy":{
            "paceBand":[2.17,10.0],"cadenceBand":[60,300],
            "distanceBandBySex":[[1000,5000.0],[1500,8000.0]],
            "timeWindows":[["06:00:00","21:00:00"]]
        }}"#;
        let band = rule(text, 1);
        assert_eq!(band.valid_time, vec![(21600, 75600)]);
        assert_eq!(covers_start(&band, at("05:59:59"), OFFSET_SECONDS), Some(false));
        assert_eq!(covers_start(&band, at("06:00:00"), OFFSET_SECONDS), Some(true));
        assert_eq!(covers_start(&band, at("21:00:00"), OFFSET_SECONDS), Some(true));
        assert_eq!(covers_start(&band, at("21:00:01"), OFFSET_SECONDS), Some(false));
        // No windows → no threshold to fail on.
        assert_eq!(covers_start(&rule("", 1), at("03:00:00"), OFFSET_SECONDS), None);
        // …and only `complete` is left to invalidate on.
        assert!(invalid_run(false, &rule("", 1), at("03:00:00"), OFFSET_SECONDS));
        assert!(!invalid_run(true, &rule("", 1), at("03:00:00"), OFFSET_SECONDS));
        assert!(invalid_run(true, &band, at("05:59:59"), OFFSET_SECONDS));
        assert!(!invalid_run(true, &band, at("07:00:00"), OFFSET_SECONDS));
    }

    #[test]
    fn a_malformed_window_is_refused_not_swallowed() {
        let text = r#"{"policy":{"timeWindows":[["6am","21:00:00"]]}}"#;
        assert!(rule_from_mod_text(text, 1).is_err());
    }

    /// The season the 我的页's semester card measures against: `2026-09-15` through
    /// `2026-12-27`, both edges inclusive.
    #[test]
    fn the_season_read_mirrors_covers_season() {
        let text = r#"{"policy":{
            "paceBand":[2.17,10.0],"cadenceBand":[60,300],
            "distanceBandBySex":[[1000,5000.0],[1500,8000.0]],
            "semesterWindows":[["2026-09-15","2026-12-27"]]
        }}"#;
        let band = rule(text, 1);
        let season = band.season.expect("the fixture carries a season");
        assert_eq!(season, Season { start_day: days_from_civil(2026, 9, 15), end_day: days_from_civil(2026, 12, 27) });
        assert_eq!(covers_season(&band, at("12:00:00"), OFFSET_SECONDS), Some(true)); // 2026-12-06 is inside the season
        // …so pin the edges on the season's own days instead of guessing a fixture date.
        let start_millis = season.start_day * 86_400_000 - OFFSET_SECONDS * 1000;
        let end_millis = season.end_day * 86_400_000 - OFFSET_SECONDS * 1000;
        assert_eq!(covers_season(&band, start_millis, OFFSET_SECONDS), Some(true));
        assert_eq!(covers_season(&band, end_millis, OFFSET_SECONDS), Some(true));
        assert_eq!(covers_season(&band, end_millis + 86_400_000, OFFSET_SECONDS), Some(false));
        assert_eq!(covers_season(&rule("", 1), at("12:00:00"), OFFSET_SECONDS), None);
    }

    /// `LocalDate.parse` refuses every non-`YYYY-MM-DD` shape and every non-calendar date; the
    /// ported read refuses them the same way instead of moving a season boundary silently.
    #[test]
    fn a_malformed_season_is_refused_not_swallowed() {
        for bad in [
            "2026-9-15", "2026-09-1x", "20260915", "2026/09/15", "2026-02-30", "2026-13-01", "2026-00-10",
        ] {
            let text = format!(r#"{{"policy":{{"semesterWindows":[["{bad}","2026-12-27"]]}}}}"#);
            assert!(rule_from_mod_text(&text, 1).is_err(), "{bad} should be refused");
        }
        // A non-string edge is refused the same way — the season stays an error, not a
        // silent skip, because the head span is the only one the mod carries.
        let text = r#"{"policy":{"semesterWindows":[["2026-09-15",3]]}}"#;
        assert!(rule_from_mod_text(text, 1).is_err());
    }
}
