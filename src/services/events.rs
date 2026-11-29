use crate::utils;
use anyhow::Result;
use chrono::DateTime;
use reqwest::Client;
use serde::Deserialize;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;

fn log_debug(msg: &str) {
    // Only log if debug mode is enabled
    if !crate::DEBUG_MODE.load(Ordering::Relaxed) {
        return;
    }

    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(utils::get_debug_log_path())
    {
        let _ = writeln!(file, "{}", msg);
    }
}

/// Parse RFC3339 timestamp from Syncthing event into SystemTime
/// Falls back to current time if parsing fails
fn parse_event_time(time_str: &str) -> SystemTime {
    parse_event_time_public(time_str)
}

/// RFC3339 timestamp from Syncthing, or `None` if it doesn't parse
pub fn try_parse_event_time(time_str: &str) -> Option<SystemTime> {
    DateTime::parse_from_rfc3339(time_str)
        .ok()
        .map(SystemTime::from)
}

/// Public version of parse_event_time for use in other modules
pub fn parse_event_time_public(time_str: &str) -> SystemTime {
    try_parse_event_time(time_str).unwrap_or_else(|| {
        log_debug(&format!(
            "DEBUG [EVENT]: Failed to parse timestamp '{}', using current time",
            time_str
        ));
        SystemTime::now()
    })
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct SyncthingEvent {
    pub id: u64,
    #[serde(rename = "globalID")]
    pub global_id: u64,
    pub time: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: serde_json::Value,
}

/// Whether an ItemFinished event's data reports a failure. A missing, null or empty
/// `error` means the item was synced.
pub(crate) fn item_finished_failed(data: &serde_json::Value) -> bool {
    data.get("error")
        .and_then(|e| {
            if e.is_string() {
                e.as_str().map(|m| !m.is_empty())
            } else {
                Some(!e.is_null())
            }
        })
        .unwrap_or(false)
}

/// The invalidation a config event sends, if any. The event's payload is never used: one
/// replayed after a restart carries an old config, so the app refetches the config instead.
pub(crate) fn config_invalidation(event_type: &str) -> Option<CacheInvalidation> {
    (event_type == "ConfigSaved").then_some(CacheInvalidation::FolderConfigChanged)
}

/// What the app is told about one event, in the order it is told. A directory item has
/// `"type": "dir"`; a trailing `/` also counts.
pub(crate) fn invalidations_for(event: &SyncthingEvent) -> Vec<CacheInvalidation> {
    if let Some(invalidation) = config_invalidation(&event.event_type) {
        return vec![invalidation];
    }
    let data = &event.data;
    let Some(folder_id) = data.get("folder").and_then(|v| v.as_str()) else {
        return Vec::new();
    };
    let folder_id = folder_id.to_string();
    let item = data.get("item").and_then(|v| v.as_str());
    let timestamp = parse_event_time(&event.time);
    match (event.event_type.as_str(), item) {
        ("LocalIndexUpdated", _) => data
            .get("filenames")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str())
            .map(|file_path| CacheInvalidation::File {
                folder_id: folder_id.clone(),
                file_path: file_path.to_string(),
                timestamp,
            })
            .collect(),
        ("ItemStarted", Some(item)) => vec![CacheInvalidation::ItemStarted {
            folder_id,
            file_path: item.to_string(),
            timestamp,
        }],
        ("ItemFinished", Some(item)) => {
            let action = data.get("action").and_then(|v| v.as_str());
            let is_dir =
                data.get("type").and_then(|v| v.as_str()) == Some("dir") || item.ends_with('/');
            let display_name = item
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(item);
            let event_message = format!(
                "{} {} '{}'",
                action.unwrap_or("synced").to_uppercase(),
                if is_dir { "folder" } else { "file" },
                display_name
            );
            let invalidation = if is_dir {
                CacheInvalidation::Directory {
                    folder_id: folder_id.clone(),
                    dir_path: item.to_string(),
                    timestamp,
                }
            } else {
                CacheInvalidation::File {
                    folder_id: folder_id.clone(),
                    file_path: item.to_string(),
                    timestamp,
                }
            };
            vec![
                CacheInvalidation::ItemFinished {
                    folder_id: folder_id.clone(),
                    file_path: item.to_string(),
                    failed: item_finished_failed(data),
                    deleted: action == Some("delete"),
                    timestamp,
                },
                CacheInvalidation::Activity {
                    folder_id,
                    event_message,
                    timestamp,
                },
                invalidation,
            ]
        }
        // Empty path: the whole folder; the sequence check decides what to re-browse
        ("RemoteIndexUpdated", _) => vec![CacheInvalidation::Directory {
            folder_id,
            dir_path: String::new(),
            timestamp,
        }],
        ("StateChanged", _) => vec![CacheInvalidation::FolderStateChanged { folder_id }],
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CacheInvalidation {
    /// Invalidate a single file
    File {
        folder_id: String,
        file_path: String,
        timestamp: std::time::SystemTime,
    },
    /// Invalidate an entire directory
    Directory {
        folder_id: String,
        dir_path: String,
        #[allow(dead_code)]
        timestamp: std::time::SystemTime,
    },
    /// Item started syncing
    ItemStarted {
        folder_id: String,
        file_path: String,
        #[allow(dead_code)]
        timestamp: std::time::SystemTime,
    },
    /// Item finished syncing
    ItemFinished {
        folder_id: String,
        file_path: String,
        /// The event carried an error: the item is still needed
        failed: bool,
        /// The finished action removed the item locally
        deleted: bool,
        #[allow(dead_code)]
        timestamp: std::time::SystemTime,
    },
    /// Syncthing saved its config (folders may be paused, resumed, added or edited)
    FolderConfigChanged,
    /// The folder's state changed (idle, scanning, syncing, error, ...)
    FolderStateChanged { folder_id: String },
    /// Activity event for status bar display
    Activity {
        folder_id: String,
        event_message: String,
        timestamp: std::time::SystemTime,
    },
}

/// Spawn the event listener task
pub fn spawn_event_listener(
    base_url: String,
    api_key: String,
    last_event_id: u64,
    invalidation_tx: mpsc::UnboundedSender<CacheInvalidation>,
    event_id_tx: mpsc::UnboundedSender<u64>,
) {
    tokio::spawn(async move {
        if let Err(e) = event_listener_loop(
            base_url,
            api_key,
            last_event_id,
            invalidation_tx,
            event_id_tx,
        )
        .await
        {
            eprintln!("Event listener fatal error: {}", e);
        }
    });
}

/// Where to resume once the latest event ID is known: 0 when it is below the last one seen
/// (Syncthing restarted, and since=0 returns only the new run's events), else where it was
fn resume_id(last_seen: u64, latest: Option<u64>) -> u64 {
    match latest {
        Some(latest) if latest < last_seen => 0,
        _ => last_seen,
    }
}

/// Long-polls `/rest/events`. Syncthing numbers events from 1 again after a restart, and
/// a poll `since` an ID from before it returns nothing until the new run passes that ID.
/// So whenever a restart may have gone unseen (at startup, after an error, after an empty
/// poll), the next poll first asks for the latest ID and resumes from 0 if it is lower.
struct EventPoller {
    client: Client,
    base_url: String,
    api_key: String,
    last_event_id: u64,
    check_restart: bool,
}

impl EventPoller {
    fn new(base_url: String, api_key: String, last_event_id: u64) -> Self {
        Self {
            client: Client::new(),
            base_url,
            api_key,
            last_event_id,
            check_restart: true,
        }
    }

    /// One long poll: the events after the last one seen
    async fn poll(&mut self) -> Result<Vec<SyncthingEvent>> {
        if self.check_restart {
            let latest = self
                .get_events("since=0&limit=1&timeout=1")
                .await?
                .last()
                .map(|event| event.id);
            let resume = resume_id(self.last_event_id, latest);
            if resume != self.last_event_id {
                log_debug(&format!(
                    "DEBUG [EVENT LISTENER]: Syncthing restarted (latest event {:?}, last seen {}), resuming from 0",
                    latest, self.last_event_id
                ));
            }
            self.last_event_id = resume;
            self.check_restart = false;
        }

        let query = format!("since={}&timeout=60", self.last_event_id);
        let events = match self.get_events(&query).await {
            Ok(events) => events,
            Err(e) => {
                self.check_restart = true;
                return Err(e);
            }
        };
        log_debug(&format!(
            "DEBUG [EVENT LISTENER]: Received {} events",
            events.len()
        ));
        if events.is_empty() {
            self.check_restart = true;
        }
        for event in &events {
            if event.id != self.last_event_id + 1 && self.last_event_id > 0 {
                log_debug(&format!(
                    "DEBUG [EVENT]: WARNING - Missed events! Last ID: {}, Current ID: {}",
                    self.last_event_id, event.id
                ));
            }
            self.last_event_id = event.id;
        }
        Ok(events)
    }

    async fn get_events(&self, query: &str) -> Result<Vec<SyncthingEvent>> {
        let url = format!("{}/rest/events?{}", self.base_url, query);
        log_debug(&format!("DEBUG [EVENT LISTENER]: Polling {}", url));
        let events = self
            .client
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<SyncthingEvent>>()
            .await?;
        Ok(events)
    }
}

async fn event_listener_loop(
    base_url: String,
    api_key: String,
    last_event_id: u64,
    invalidation_tx: mpsc::UnboundedSender<CacheInvalidation>,
    event_id_tx: mpsc::UnboundedSender<u64>,
) -> Result<()> {
    log_debug(&format!(
        "DEBUG [EVENT LISTENER]: Starting event listener, base_url={} last_event_id={}",
        base_url, last_event_id
    ));
    let mut poller = EventPoller::new(base_url, api_key, last_event_id);

    loop {
        let events = match poller.poll().await {
            Ok(events) => events,
            Err(e) => {
                log_debug(&format!("DEBUG [EVENT LISTENER]: Connection error: {}", e));
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        for event in &events {
            log_debug(&format!(
                "DEBUG [EVENT]: id={} type={} data={}",
                event.id, event.event_type, event.data
            ));
            let invalidations = invalidations_for(event);
            if invalidations.is_empty() {
                log_debug(&format!(
                    "DEBUG [EVENT]: Ignoring event type: {}",
                    event.event_type
                ));
            }
            for invalidation in invalidations {
                log_debug(&format!("DEBUG [EVENT]: Sending {:?}", invalidation));
                let _ = invalidation_tx.send(invalidation);
            }
        }
        // Once per batch, not per event
        if !events.is_empty() {
            log_debug(&format!(
                "DEBUG [EVENT LISTENER]: Persisting last_event_id={}",
                poller.last_event_id
            ));
            let _ = event_id_tx.send(poller.last_event_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_event_time_valid_rfc3339() {
        // Test parsing a valid RFC3339 timestamp from Syncthing
        // Use a dynamically generated timestamp that's always 1 hour in the past
        use chrono::Utc;
        let one_hour_ago = Utc::now() - chrono::Duration::hours(1);
        let timestamp_str = one_hour_ago.to_rfc3339();

        let parsed = parse_event_time(&timestamp_str);

        // Verify it's not the fallback (current time) by checking it's in the past
        let now = SystemTime::now();
        assert!(
            parsed < now,
            "Parsed timestamp should be in the past, not current time"
        );

        // Verify the time is reasonable (should be about 1 hour ago, within 2 hours tolerance)
        let duration_since = now.duration_since(parsed).unwrap();
        assert!(
            duration_since.as_secs() > 3000, // At least 50 minutes
            "Timestamp should be at least 50 minutes old"
        );
        assert!(
            duration_since.as_secs() < 7200, // Less than 2 hours
            "Timestamp should be less than 2 hours old"
        );
    }

    #[test]
    fn test_parse_event_time_invalid_falls_back() {
        // Test that invalid timestamps fall back to current time
        let invalid_str = "not-a-timestamp";
        let parsed = parse_event_time(invalid_str);

        // Should be very close to now (within 1 second)
        let now = SystemTime::now();
        let diff = now.duration_since(parsed).unwrap_or(Duration::from_secs(0));
        assert!(
            diff.as_secs() < 1,
            "Invalid timestamp should fall back to current time"
        );
    }

    #[test]
    fn test_try_parse_event_time_valid() {
        let parsed = try_parse_event_time("2025-11-09T23:24:15Z").expect("valid RFC3339");
        assert_eq!(
            parsed
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            1762730655
        );
    }

    #[test]
    fn test_try_parse_event_time_invalid_is_none() {
        assert_eq!(try_parse_event_time("not-a-timestamp"), None);
        assert_eq!(try_parse_event_time(""), None);
    }

    #[test]
    fn test_parse_event_time_preserves_timestamp_accuracy() {
        // Test that we preserve the exact timestamp from the event
        // Use a specific timestamp from 2025-01-01
        let timestamp_str = "2025-01-01T12:00:00.123456789Z";
        let parsed = parse_event_time(timestamp_str);

        // Convert back to check it matches
        use chrono::DateTime;
        let dt: chrono::DateTime<chrono::FixedOffset> =
            DateTime::parse_from_rfc3339(timestamp_str).unwrap();
        let expected = SystemTime::from(dt);

        // Should be identical (within nanosecond precision)
        let diff = parsed
            .duration_since(expected)
            .unwrap_or_else(|e| e.duration());
        assert!(
            diff.as_nanos() == 0,
            "Timestamp should be parsed with full precision"
        );
    }

    // ========================================
    // ITEM FINISHED ERRORS
    // ========================================

    #[test]
    fn test_item_finished_without_error_succeeded() {
        assert!(!item_finished_failed(&serde_json::json!({"item": "a"})));
    }

    #[test]
    fn test_item_finished_null_error_succeeded() {
        assert!(!item_finished_failed(
            &serde_json::json!({"item": "a", "error": null})
        ));
    }

    #[test]
    fn test_item_finished_empty_error_succeeded() {
        assert!(!item_finished_failed(
            &serde_json::json!({"item": "a", "error": ""})
        ));
    }

    #[test]
    fn test_item_finished_error_message_failed() {
        assert!(item_finished_failed(
            &serde_json::json!({"item": "a", "error": "permission denied"})
        ));
    }

    // ========================================
    // CONFIG CHANGES
    // ========================================

    #[test]
    fn test_config_saved_event_reports_folder_config_change() {
        assert!(matches!(
            config_invalidation("ConfigSaved"),
            Some(CacheInvalidation::FolderConfigChanged)
        ));
    }

    #[test]
    fn test_other_events_report_no_config_change() {
        assert!(config_invalidation("FolderSummary").is_none());
        assert!(config_invalidation("ItemFinished").is_none());
    }

    // ========================================
    // EVENTS TO INVALIDATIONS
    // ========================================

    /// 2026-11-28T10:00:00Z
    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_860_000)
    }

    fn event(event_type: &str, data: serde_json::Value) -> SyncthingEvent {
        SyncthingEvent {
            id: 7,
            global_id: 7,
            time: "2026-11-28T10:00:00Z".to_string(),
            event_type: event_type.to_string(),
            data,
        }
    }

    fn file(path: &str) -> CacheInvalidation {
        CacheInvalidation::File {
            folder_id: "media".to_string(),
            file_path: path.to_string(),
            timestamp: at(),
        }
    }

    fn dir(path: &str) -> CacheInvalidation {
        CacheInvalidation::Directory {
            folder_id: "media".to_string(),
            dir_path: path.to_string(),
            timestamp: at(),
        }
    }

    fn finished(path: &str, failed: bool, deleted: bool) -> CacheInvalidation {
        CacheInvalidation::ItemFinished {
            folder_id: "media".to_string(),
            file_path: path.to_string(),
            failed,
            deleted,
            timestamp: at(),
        }
    }

    fn activity(message: &str) -> CacheInvalidation {
        CacheInvalidation::Activity {
            folder_id: "media".to_string(),
            event_message: message.to_string(),
            timestamp: at(),
        }
    }

    #[test]
    fn test_local_index_updated_invalidates_each_file() {
        let event = event(
            "LocalIndexUpdated",
            serde_json::json!({
                "folder": "media", "items": 2, "filenames": ["a.mkv", "dir/b.txt"],
                "sequence": 12, "version": 12
            }),
        );

        assert_eq!(
            invalidations_for(&event),
            vec![file("a.mkv"), file("dir/b.txt")]
        );
    }

    #[test]
    fn test_item_started_reports_the_item() {
        let event = event(
            "ItemStarted",
            serde_json::json!({"folder": "media", "item": "a.mkv", "type": "file", "action": "update"}),
        );

        assert_eq!(
            invalidations_for(&event),
            vec![CacheInvalidation::ItemStarted {
                folder_id: "media".to_string(),
                file_path: "a.mkv".to_string(),
                timestamp: at(),
            }]
        );
    }

    #[test]
    fn test_item_finished_file_reports_finish_activity_and_file() {
        let event = event(
            "ItemFinished",
            serde_json::json!({
                "folder": "media", "item": "dir/a.mkv", "error": null, "type": "file",
                "action": "update"
            }),
        );

        assert_eq!(
            invalidations_for(&event),
            vec![
                finished("dir/a.mkv", false, false),
                activity("UPDATE file 'a.mkv'"),
                file("dir/a.mkv"),
            ]
        );
    }

    #[test]
    fn test_item_finished_deleted_directory_invalidates_the_directory() {
        let event = event(
            "ItemFinished",
            serde_json::json!({
                "folder": "media", "item": "photos/2024", "error": null, "type": "dir",
                "action": "delete"
            }),
        );

        assert_eq!(
            invalidations_for(&event),
            vec![
                finished("photos/2024", false, true),
                activity("DELETE folder '2024'"),
                dir("photos/2024"),
            ]
        );
    }

    #[test]
    fn test_item_finished_with_error_reports_failure() {
        let event = event(
            "ItemFinished",
            serde_json::json!({
                "folder": "media", "item": "a.mkv", "error": "permission denied",
                "type": "file", "action": "update"
            }),
        );

        assert_eq!(invalidations_for(&event)[0], finished("a.mkv", true, false));
    }

    #[test]
    fn test_item_finished_without_action_or_type_reads_as_synced_file() {
        let event = event(
            "ItemFinished",
            serde_json::json!({"folder": "media", "item": "a.mkv"}),
        );

        assert_eq!(
            invalidations_for(&event)[1..],
            [activity("SYNCED file 'a.mkv'"), file("a.mkv")]
        );
    }

    #[test]
    fn test_item_finished_trailing_slash_is_a_directory() {
        let event = event(
            "ItemFinished",
            serde_json::json!({"folder": "media", "item": "photos/", "action": "update"}),
        );

        assert_eq!(
            invalidations_for(&event)[1..],
            [activity("UPDATE folder 'photos'"), dir("photos/")]
        );
    }

    #[test]
    fn test_remote_index_updated_invalidates_the_whole_folder() {
        let event = event(
            "RemoteIndexUpdated",
            serde_json::json!({
                "device": "MLCMR7B", "folder": "media", "items": 3, "sequence": 40,
                "version": 40
            }),
        );

        assert_eq!(invalidations_for(&event), vec![dir("")]);
    }

    #[test]
    fn test_state_changed_reports_the_folder() {
        let event = event(
            "StateChanged",
            serde_json::json!({"folder": "media", "from": "error", "to": "syncing", "duration": 1.5}),
        );

        assert_eq!(
            invalidations_for(&event),
            vec![CacheInvalidation::FolderStateChanged {
                folder_id: "media".to_string()
            }]
        );
    }

    #[test]
    fn test_config_saved_reports_a_config_change() {
        let event = event("ConfigSaved", serde_json::json!({"version": 51}));

        assert_eq!(
            invalidations_for(&event),
            vec![CacheInvalidation::FolderConfigChanged]
        );
    }

    #[test]
    fn test_other_events_report_nothing() {
        let event = event(
            "FolderSummary",
            serde_json::json!({"folder": "media", "summary": {}}),
        );

        assert!(invalidations_for(&event).is_empty());
    }

    #[test]
    fn test_item_event_without_folder_reports_nothing() {
        let event = event("ItemStarted", serde_json::json!({"item": "a.mkv"}));

        assert!(invalidations_for(&event).is_empty());
    }

    // ========================================
    // RESUMING AFTER A SYNCTHING RESTART
    // ========================================

    #[test]
    fn test_resume_id() {
        for (last_seen, latest, want) in [
            (475, Some(32), 0), // restarted: the new run is behind
            (30, Some(92), 30), // events since: carry on
            (30, Some(30), 30), // nothing new
            (30, None, 30),     // no events at all: nothing to compare
            (0, Some(5), 0),    // first run of stui
        ] {
            assert_eq!(
                resume_id(last_seen, latest),
                want,
                "last seen {last_seen}, latest {latest:?}"
            );
        }
    }

    use crate::test_http::{DROP_CONNECTION, RecordedRequest, spawn_recording_stub};
    use tokio::sync::mpsc::UnboundedReceiver;

    const LATEST_QUERY: &str = "since=0&limit=1&timeout=1";

    /// `/rest/events` reply holding events with these IDs
    fn events_json(ids: &[u64]) -> &'static str {
        let events: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id, "globalID": id, "time": "2026-11-28T10:00:00Z",
                    "type": "ItemFinished",
                    "data": {"folder": "projects", "item": "website/deploy.md", "type": "file",
                             "action": "update", "error": null}
                })
            })
            .collect();
        Box::leak(serde_json::Value::from(events).to_string().into_boxed_str())
    }

    fn ok(body: &'static str) -> (&'static str, &'static str) {
        ("200 OK", body)
    }

    /// The query of each `/rest/events` request, e.g. `since=30&timeout=60`
    fn queries(requests: &mut UnboundedReceiver<RecordedRequest>) -> Vec<String> {
        std::iter::from_fn(|| requests.try_recv().ok())
            .map(|r| {
                let path = r.line.split(' ').nth(1).unwrap_or("").to_string();
                path.trim_start_matches("/rest/events?").to_string()
            })
            .collect()
    }

    fn ids(events: &[SyncthingEvent]) -> Vec<u64> {
        events.iter().map(|e| e.id).collect()
    }

    #[tokio::test]
    async fn test_restart_before_startup_resumes_from_zero() {
        let (url, mut requests) =
            spawn_recording_stub(vec![ok(events_json(&[32])), ok(events_json(&[1, 2]))]).await;
        let mut poller = EventPoller::new(url, "k".to_string(), 475);

        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![1, 2]);
        assert_eq!(poller.last_event_id, 2);
        assert_eq!(
            queries(&mut requests),
            vec![LATEST_QUERY, "since=0&timeout=60"]
        );
    }

    #[tokio::test]
    async fn test_startup_without_restart_resumes_from_saved_id() {
        let (url, mut requests) =
            spawn_recording_stub(vec![ok(events_json(&[92])), ok(events_json(&[31, 32]))]).await;
        let mut poller = EventPoller::new(url, "k".to_string(), 30);

        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![31, 32]);
        assert_eq!(
            queries(&mut requests),
            vec![LATEST_QUERY, "since=30&timeout=60"]
        );
    }

    #[tokio::test]
    async fn test_poll_after_events_asks_for_nothing_else() {
        let (url, mut requests) = spawn_recording_stub(vec![
            ok(events_json(&[92])),
            ok(events_json(&[31, 32])),
            ok(events_json(&[33])),
        ])
        .await;
        let mut poller = EventPoller::new(url, "k".to_string(), 30);

        poller.poll().await.unwrap();
        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![33]);
        assert_eq!(
            queries(&mut requests),
            vec![LATEST_QUERY, "since=30&timeout=60", "since=32&timeout=60"]
        );
    }

    #[tokio::test]
    async fn test_restart_during_a_poll_resumes_from_zero() {
        let (url, mut requests) = spawn_recording_stub(vec![
            ok(events_json(&[40])),
            (DROP_CONNECTION, ""),
            ok(events_json(&[5])),
            ok(events_json(&[1, 2])),
        ])
        .await;
        let mut poller = EventPoller::new(url, "k".to_string(), 40);

        assert!(poller.poll().await.is_err());
        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![1, 2]);
        assert_eq!(
            queries(&mut requests),
            vec![
                LATEST_QUERY,
                "since=40&timeout=60",
                LATEST_QUERY,
                "since=0&timeout=60"
            ]
        );
    }

    #[tokio::test]
    async fn test_restart_after_an_empty_poll_resumes_from_zero() {
        let (url, mut requests) = spawn_recording_stub(vec![
            ok(events_json(&[40])),
            ok("[]"),
            ok(events_json(&[5])),
            ok(events_json(&[1, 2])),
        ])
        .await;
        let mut poller = EventPoller::new(url, "k".to_string(), 40);

        assert!(poller.poll().await.unwrap().is_empty());
        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![1, 2]);
        assert_eq!(
            queries(&mut requests),
            vec![
                LATEST_QUERY,
                "since=40&timeout=60",
                LATEST_QUERY,
                "since=0&timeout=60"
            ]
        );
    }

    #[tokio::test]
    async fn test_quiet_polls_without_restart_keep_the_id() {
        let (url, mut requests) = spawn_recording_stub(vec![
            ok(events_json(&[5000])),
            ok("[]"),
            ok(events_json(&[5000])),
            ok("[]"),
        ])
        .await;
        let mut poller = EventPoller::new(url, "k".to_string(), 5000);

        poller.poll().await.unwrap();
        poller.poll().await.unwrap();

        assert_eq!(
            queries(&mut requests),
            vec![
                LATEST_QUERY,
                "since=5000&timeout=60",
                LATEST_QUERY,
                "since=5000&timeout=60"
            ]
        );
    }

    #[tokio::test]
    async fn test_failed_restart_check_is_retried() {
        let (url, mut requests) = spawn_recording_stub(vec![
            (DROP_CONNECTION, ""),
            ok(events_json(&[5])),
            ok(events_json(&[1, 2])),
        ])
        .await;
        let mut poller = EventPoller::new(url, "k".to_string(), 30);

        assert!(poller.poll().await.is_err());
        let events = poller.poll().await.unwrap();

        assert_eq!(ids(&events), vec![1, 2]);
        assert_eq!(
            queries(&mut requests),
            vec![LATEST_QUERY, LATEST_QUERY, "since=0&timeout=60"]
        );
    }
}
