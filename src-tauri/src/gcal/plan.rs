//! The mapping between vault tasks and Google Calendar events, without any network access.
//!
//! Publishing is declarative: every open task with a due date maps to one event whose id is a
//! hash of what the event shows. A task that changes therefore becomes a different event, and
//! the sync only ever creates the missing ids and deletes the ones no task asks for.
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use chrono::{DateTime, Days, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::reminders::{self, Repeat, DATETIME_FORMAT, DATE_FORMAT};
use crate::types::TaskItem;

/// How long a task with a due time occupies in the calendar.
const TIMED_MINUTES: i64 = 30;

static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_][\p{L}\p{N}_/-]*$").unwrap());

/// The filter tag without its `#`. Empty means every task with a due date.
pub fn normalize_tag(value: &str) -> Result<String, String> {
    let tag = value.trim().trim_start_matches('#');
    if tag.is_empty() || TAG_RE.is_match(tag) {
        Ok(tag.to_string())
    } else {
        Err("The tag can only contain letters, digits, _, - and /".into())
    }
}

/// The note path relative to its vault, with forward slashes.
fn relative_path(vault: &str, note_path: &str) -> String {
    note_path
        .strip_prefix(vault)
        .unwrap_or(note_path)
        .trim_start_matches(['/', '\\'])
        .replace('\\', "/")
}

/// Google event ids use base32hex (`0-9a-v`); a lowercase hex digest fits.
fn event_id(parts: &[&str], occurrence: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"helixnotes-task-v1");
    for part in parts {
        hasher.update([0]);
        hasher.update(part.as_bytes());
    }
    hasher.update([0]);
    hasher.update(occurrence.to_string().as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `(start, end)` of the event for a due date and optional time.
fn event_times(due: &str, due_time: Option<&str>) -> Option<(Value, Value)> {
    let date = NaiveDate::parse_from_str(due, DATE_FORMAT).ok()?;
    let Some(time) = due_time else {
        let end = date.checked_add_days(Days::new(1))?;
        return Some((
            json!({ "date": date.format(DATE_FORMAT).to_string() }),
            json!({ "date": end.format(DATE_FORMAT).to_string() }),
        ));
    };
    let start = NaiveDateTime::parse_from_str(&format!("{due}T{time}"), DATETIME_FORMAT).ok()?;
    // Task times are device-local wall-clock times; a time skipped by a clock change falls
    // back to an all-day event rather than a guess.
    let Some(start) = Local.from_local_datetime(&start).earliest() else {
        return event_times(due, None);
    };
    let end = start + Duration::minutes(TIMED_MINUTES);
    Some((
        json!({ "dateTime": start.to_rfc3339() }),
        json!({ "dateTime": end.to_rfc3339() }),
    ))
}

/// The events the calendar should hold: event id to event body. Only open tasks with a due
/// date count, and with a `tag` only the tasks that carry it (in the line or in the note).
pub fn desired_events(vault: &str, tasks: &[TaskItem], tag: &str) -> BTreeMap<String, Value> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut events = BTreeMap::new();
    for task in tasks {
        let Some(due) = task.due.as_deref() else {
            continue;
        };
        if task.completed
            || (!tag.is_empty() && !task.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
        {
            continue;
        }
        let Some((start, end)) = event_times(due, task.due_time.as_deref()) else {
            continue;
        };
        let note = relative_path(vault, &task.note_path);
        let parts = [
            note.as_str(),
            task.text.as_str(),
            due,
            task.due_time.as_deref().unwrap_or(""),
            task.repeat.as_deref().unwrap_or(""),
        ];
        // Identical tasks in one note are told apart by their position among themselves.
        let occurrence = seen.entry(event_id(&parts, 0)).or_default();
        let id = event_id(&parts, *occurrence);
        *occurrence += 1;

        let mut summary = task.text.clone();
        let mut description = format!("HelixNotes · {note}");
        if let Some(repeat) = &task.repeat {
            summary.push_str(" ↻");
            description.push_str(&format!("\nrepeat:{repeat}"));
        }
        events.insert(
            id.clone(),
            json!({
                "id": id,
                "status": "confirmed",
                "summary": summary,
                "description": description,
                "start": start,
                "end": end,
                // A task does not make its owner busy.
                "transparency": "transparent",
            }),
        );
    }
    events
}

/// The `repeat:` rule closest to an event's recurrence, when HelixNotes has one for it.
fn repeat_from_recurrence(recurrence: &Value) -> Option<Repeat> {
    let rule = recurrence
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(|line| line.strip_prefix("RRULE:"))?;
    let fields: HashMap<&str, &str> = rule
        .split(';')
        .filter_map(|field| field.split_once('='))
        .collect();
    let interval: u32 = match fields.get("INTERVAL") {
        Some(value) => value.parse().ok().filter(|n| (1..=999).contains(n))?,
        None => 1,
    };
    let days: Vec<&str> = fields
        .get("BYDAY")
        .map(|days| days.split(',').collect())
        .unwrap_or_default();
    match *fields.get("FREQ")? {
        "DAILY" => Some(Repeat::Days(interval)),
        "WEEKLY" if days.len() <= 1 => Some(Repeat::Weeks(interval)),
        "WEEKLY" if interval == 1 && days.len() == 5 => ["MO", "TU", "WE", "TH", "FR"]
            .iter()
            .all(|day| days.contains(day))
            .then_some(Repeat::Weekdays),
        "MONTHLY" => Some(Repeat::Months(interval)),
        "YEARLY" => Some(Repeat::Years(interval)),
        _ => None,
    }
}

/// An event waiting in the inbox calendar, as the task it becomes in the vault.
#[derive(Debug, PartialEq, Eq)]
pub struct Incoming {
    pub event_id: String,
    pub text: String,
}

/// The task for an event of the inbox calendar. `None` for cancelled events, for single
/// occurrences of a recurring event (its series is imported once) and for events without a
/// start. With a `tag`, the task carries it so it is published back to the calendar.
pub fn task_from_event(event: &Value, tag: &str) -> Option<Incoming> {
    if event["status"] == "cancelled" || event.get("recurringEventId").is_some() {
        return None;
    }
    let event_id = event["id"].as_str()?.to_string();
    let due = match (
        event["start"]["date"].as_str(),
        event["start"]["dateTime"].as_str(),
    ) {
        (Some(date), _) => NaiveDate::parse_from_str(date, DATE_FORMAT)
            .ok()?
            .format(DATE_FORMAT)
            .to_string(),
        (None, Some(at)) => DateTime::parse_from_rfc3339(at)
            .ok()?
            .with_timezone(&Local)
            .format(DATETIME_FORMAT)
            .to_string(),
        (None, None) => return None,
    };
    // Schedule tokens typed into the title would fight the ones derived from the event.
    let title = reminders::strip_schedule(event["summary"].as_str().unwrap_or_default());
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = if title.is_empty() {
        "Event".to_string()
    } else {
        title
    };
    text.push_str(&format!(" due:{due}"));
    if let Some(rule) = repeat_from_recurrence(&event["recurrence"]) {
        text.push_str(&format!(" repeat:{}", rule.canonical()));
    }
    if !tag.is_empty()
        && !reminders::inline_tags(&text)
            .iter()
            .any(|t| t.eq_ignore_ascii_case(tag))
    {
        text.push_str(&format!(" #{tag}"));
    }
    Some(Incoming { event_id, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(note: &str, text: &str, due: Option<&str>, time: Option<&str>) -> TaskItem {
        TaskItem {
            note_path: format!("/vault/{note}"),
            note_title: "Note".into(),
            line: 0,
            raw_line: String::new(),
            text: text.into(),
            completed: false,
            due: due.map(str::to_string),
            due_time: time.map(str::to_string),
            remind: None,
            repeat: None,
            tags: vec!["cal".into()],
            priority: None,
        }
    }

    #[test]
    fn tag_is_normalized_and_validated() {
        assert_eq!(normalize_tag(" #cal ").unwrap(), "cal");
        assert_eq!(normalize_tag("").unwrap(), "");
        assert_eq!(normalize_tag("work/agenda").unwrap(), "work/agenda");
        assert!(normalize_tag("two words").is_err());
    }

    #[test]
    fn only_open_dated_tasks_with_the_tag_are_published() {
        let mut done = task("a.md", "done", Some("2026-12-20"), None);
        done.completed = true;
        let mut untagged = task("a.md", "untagged", Some("2026-12-20"), None);
        untagged.tags.clear();
        let tasks = vec![
            task("a.md", "dated", Some("2026-12-20"), None),
            task("a.md", "undated", None, None),
            done,
            untagged,
        ];
        let events = desired_events("/vault", &tasks, "cal");
        let summaries: Vec<&str> = events
            .values()
            .map(|event| event["summary"].as_str().unwrap())
            .collect();
        assert_eq!(summaries, ["dated"]);
        assert_eq!(desired_events("/vault", &tasks, "").len(), 2);
        assert_eq!(desired_events("/vault", &tasks, "CAL").len(), 1);
    }

    #[test]
    fn all_day_and_timed_events_have_the_right_shape() {
        let tasks = vec![
            task("sub/a.md", "all day", Some("2026-12-31"), None),
            task("sub/a.md", "timed", Some("2026-12-20"), Some("14:30")),
        ];
        let events = desired_events("/vault", &tasks, "");
        let by_summary = |summary: &str| {
            events
                .values()
                .find(|event| event["summary"] == summary)
                .unwrap()
        };
        let all_day = by_summary("all day");
        assert_eq!(all_day["start"]["date"], "2026-12-31");
        assert_eq!(all_day["end"]["date"], "2027-01-01");
        assert_eq!(all_day["description"], "HelixNotes · sub/a.md");
        assert_eq!(all_day["transparency"], "transparent");
        let timed = by_summary("timed");
        let start =
            DateTime::parse_from_rfc3339(timed["start"]["dateTime"].as_str().unwrap()).unwrap();
        let end = DateTime::parse_from_rfc3339(timed["end"]["dateTime"].as_str().unwrap()).unwrap();
        assert_eq!(
            start
                .with_timezone(&Local)
                .format(DATETIME_FORMAT)
                .to_string(),
            "2026-12-20T14:30"
        );
        assert_eq!(end - start, Duration::minutes(30));
    }

    #[test]
    fn ids_are_stable_valid_and_follow_what_the_event_shows() {
        let base = vec![task("a.md", "call", Some("2026-12-20"), None)];
        let first = desired_events("/vault", &base, "");
        let id = first.keys().next().unwrap().clone();
        assert_eq!(first, desired_events("/vault", &base, ""));
        assert_eq!(first[&id]["id"], id.as_str());
        assert!(
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );

        let moved = vec![task("a.md", "call", Some("2026-12-21"), None)];
        assert!(!desired_events("/vault", &moved, "").contains_key(&id));
        let renamed = vec![task("a.md", "call Ana", Some("2026-12-20"), None)];
        assert!(!desired_events("/vault", &renamed, "").contains_key(&id));
        // The same task in a vault that lives elsewhere is the same event.
        let mut other = task("a.md", "call", Some("2026-12-20"), None);
        other.note_path = "/elsewhere/a.md".into();
        assert!(desired_events("/elsewhere", &[other], "").contains_key(&id));
    }

    #[test]
    fn identical_tasks_get_one_event_each() {
        let tasks = vec![
            task("a.md", "same", Some("2026-12-20"), None),
            task("a.md", "same", Some("2026-12-20"), None),
        ];
        assert_eq!(desired_events("/vault", &tasks, "").len(), 2);
    }

    #[test]
    fn recurring_tasks_are_marked_but_published_once() {
        let mut weekly = task("a.md", "review", Some("2026-12-20"), None);
        weekly.repeat = Some("weekly".into());
        let events = desired_events("/vault", &[weekly], "");
        let event = events.values().next().unwrap();
        assert_eq!(event["summary"], "review ↻");
        assert_eq!(event["description"], "HelixNotes · a.md\nrepeat:weekly");
        assert!(event.get("recurrence").is_none());
    }

    #[test]
    fn events_become_inbox_tasks() {
        let all_day = json!({
            "id": "e1", "status": "confirmed", "summary": "  Buy\n milk ",
            "start": { "date": "2026-12-24" }, "end": { "date": "2026-12-25" }
        });
        assert_eq!(
            task_from_event(&all_day, "cal"),
            Some(Incoming {
                event_id: "e1".into(),
                text: "Buy milk due:2026-12-24 #cal".into()
            })
        );
        assert_eq!(
            task_from_event(&all_day, "").unwrap().text,
            "Buy milk due:2026-12-24"
        );

        let local = Local
            .with_ymd_and_hms(2026, 12, 24, 9, 15, 0)
            .earliest()
            .unwrap();
        let timed = json!({
            "id": "e2", "summary": "Dentist #cal due:2020-01-01",
            "start": { "dateTime": local.to_rfc3339() }
        });
        assert_eq!(
            task_from_event(&timed, "cal").unwrap().text,
            "Dentist #cal due:2026-12-24T09:15"
        );

        let untitled = json!({ "id": "e3", "start": { "date": "2026-12-24" } });
        assert_eq!(
            task_from_event(&untitled, "").unwrap().text,
            "Event due:2026-12-24"
        );
    }

    #[test]
    fn cancelled_events_and_single_occurrences_are_not_imported() {
        let cancelled =
            json!({ "id": "e1", "status": "cancelled", "start": { "date": "2026-12-24" } });
        let occurrence =
            json!({ "id": "e2", "recurringEventId": "e0", "start": { "date": "2026-12-24" } });
        let no_start = json!({ "id": "e3", "summary": "x" });
        assert_eq!(task_from_event(&cancelled, ""), None);
        assert_eq!(task_from_event(&occurrence, ""), None);
        assert_eq!(task_from_event(&no_start, ""), None);
    }

    #[test]
    fn recurrence_maps_to_the_nearest_repeat_rule() {
        let rule = |rrule: &str| {
            let event = json!({
                "id": "e", "summary": "x", "start": { "date": "2026-12-24" },
                "recurrence": ["EXDATE:20270101", rrule]
            });
            task_from_event(&event, "").unwrap().text
        };
        assert_eq!(rule("RRULE:FREQ=DAILY"), "x due:2026-12-24 repeat:daily");
        assert_eq!(
            rule("RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=TH"),
            "x due:2026-12-24 repeat:2w"
        );
        assert_eq!(
            rule("RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"),
            "x due:2026-12-24 repeat:weekdays"
        );
        assert_eq!(
            rule("RRULE:FREQ=MONTHLY;COUNT=5"),
            "x due:2026-12-24 repeat:monthly"
        );
        assert_eq!(rule("RRULE:FREQ=YEARLY"), "x due:2026-12-24 repeat:yearly");
        // No HelixNotes rule says "Mondays and Wednesdays": the task is imported once.
        assert_eq!(rule("RRULE:FREQ=WEEKLY;BYDAY=MO,WE"), "x due:2026-12-24");
    }
}
