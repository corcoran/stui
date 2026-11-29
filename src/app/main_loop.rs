//! Work `run_app` does each frame besides drawing and reading keys
//!
//! - Probe the connection with backoff while Syncthing is unreachable
//! - Fetch the folders once a reconnect finds none (the SystemStatus handler asks for it)
//! - Poll the status of folders in a transient state, which send no event when it ends
//! - Poll system status and connection stats
//! - Handle a frame's share of queued events
//! - Background work once the user is idle

use crate::logic::reconnect;
use crate::model::syncthing::ConnectionState;
use crate::{App, log_debug};
use std::time::{Duration, Instant};

/// How often busy folders' statuses are polled and need-list walks are checked
pub(crate) const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How often system status and the connected device count are refreshed
pub(crate) const SYSTEM_STATUS_INTERVAL: Duration = Duration::from_secs(30);
/// How often transfer rates are refreshed
pub(crate) const CONNECTION_STATS_INTERVAL: Duration = Duration::from_secs(5);
/// Queued events handled per frame, so a burst of events doesn't hold up drawing and keys
pub(crate) const MAX_EVENTS_PER_FRAME: usize = 50;
/// Time since the last key press before background work runs
pub(crate) const IDLE_AFTER: Duration = Duration::from_millis(300);
/// How often an active search is re-applied while idle, to pick up prefetched listings
pub(crate) const SEARCH_REAPPLY_INTERVAL: Duration = Duration::from_millis(300);

impl App {
    /// Every `SYSTEM_STATUS_INTERVAL`: request system status and count connected devices
    pub(crate) async fn tick_system_status(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_system_status_update) < SYSTEM_STATUS_INTERVAL {
            return;
        }
        let _ = self
            .api_tx
            .send(crate::services::api::ApiRequest::GetSystemStatus);
        self.refresh_device_count().await;
        self.last_system_status_update = now;
    }

    /// Every `CONNECTION_STATS_INTERVAL`: request connection stats
    pub(crate) fn tick_connection_stats(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_connection_stats_fetch)
            < CONNECTION_STATS_INTERVAL
        {
            return;
        }
        let _ = self
            .api_tx
            .send(crate::services::api::ApiRequest::GetConnectionStats);
        self.last_connection_stats_fetch = now;
    }

    /// Handle up to `MAX_EVENTS_PER_FRAME` queued events; the rest wait for the next frame
    pub(crate) fn process_invalidations(&mut self) {
        for _ in 0..MAX_EVENTS_PER_FRAME {
            let Ok(invalidation) = self.invalidation_rx.try_recv() else {
                return;
            };
            self.handle_cache_invalidation(invalidation);
        }
    }

    /// Once the user has been idle for `IDLE_AFTER`: expire pending changes, prefetch and fetch
    /// sync states, and re-apply an active search at most every `SEARCH_REAPPLY_INTERVAL`
    pub(crate) fn tick_idle(&mut self, now: Instant) {
        if now.saturating_duration_since(self.model.performance.last_user_action) < IDLE_AFTER {
            return;
        }
        self.expire_pending(now);
        self.flush_pending_db_writes();
        // Most urgent first: the hovered directory's subtree, then the level's directories,
        // the selected item, and the other visible files
        self.prefetch_hovered_subdirectories(10, 15);
        self.fetch_directory_states(10);
        self.fetch_selected_item_sync_state();
        self.batch_fetch_visible_sync_states(5);
        // Prefetched listings can add matches after the query was typed
        if self.model.ui.search_query.chars().count() >= crate::logic::search::MIN_QUERY_CHARS
            && now.saturating_duration_since(self.model.performance.last_search_filter_update)
                >= SEARCH_REAPPLY_INTERVAL
        {
            self.model.performance.last_search_filter_update = now;
            self.apply_search_filter();
        }
        self.ensure_preview_need_index_if_idle();
        self.tick_directory_states();
    }

    /// Every `STATUS_POLL_INTERVAL`: request the status of each folder in a transient state
    /// (scanning, syncing, cleaning, ...) and restart need-list walks whose folder changed
    pub(crate) fn tick_status_poll(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_status_update) < STATUS_POLL_INTERVAL {
            return;
        }
        for (folder_id, status) in &self.model.syncthing.folder_statuses {
            if crate::logic::folder::is_transient_state(&status.state) {
                log_debug(&format!(
                    "DEBUG [Transient State Poll]: Polling folder '{}' in state '{}'",
                    folder_id, status.state
                ));
                let _ = self
                    .api_tx
                    .send(crate::services::api::ApiRequest::GetFolderStatus {
                        folder_id: folder_id.clone(),
                        requested_at: now,
                    });
            }
        }
        self.tick_need_walks();
        self.last_status_update = now;
    }

    /// While disconnected, probe the connection once `reconnect_delay` has passed since the
    /// last attempt, then wait twice as long. Connected resets the wait.
    pub(crate) fn tick_reconnect(&mut self, now: Instant) {
        if self.model.syncthing.connection_state == ConnectionState::Connected {
            self.reconnect_delay = reconnect::FIRST_RETRY_DELAY;
            return;
        }
        if now.saturating_duration_since(self.last_reconnect_attempt) < self.reconnect_delay {
            return;
        }
        let Some((state, next_delay)) =
            reconnect::next_attempt(&self.model.syncthing.connection_state, self.reconnect_delay)
        else {
            return;
        };
        log_debug(&format!(
            "DEBUG [Background Reconnection]: Attempting to reconnect (delay: {:?})...",
            self.reconnect_delay
        ));
        self.model.syncthing.connection_state = state;
        self.refresh_folder_statuses_nonblocking();
        self.last_reconnect_attempt = now;
        self.reconnect_delay = next_delay;
    }

    /// When `needs_folder_refresh` is set, fetch the version and folders, then select and
    /// preview the first folder and close the setup help
    pub(crate) async fn refetch_folders_after_reconnect(&mut self) {
        if !self.model.ui.needs_folder_refresh {
            return;
        }
        self.model.ui.needs_folder_refresh = false;
        if let Ok(version) = self.client.get_version().await {
            self.model.syncthing.version = Some(version);
        }
        let folders = match self.client.get_folders().await {
            Ok(folders) => folders,
            Err(e) => {
                log_debug(&format!(
                    "Failed to fetch folders after reconnection: {}",
                    e
                ));
                return;
            }
        };
        let _ = self.cache.save_folders(&folders);
        self.model.set_folders(folders);
        if self.model.syncthing.folders.is_empty() {
            log_debug("WARNING: Fetched 0 folders after reconnection");
            return;
        }
        self.model.navigation.folders_state_selection = Some(0);
        self.load_folder_statuses().await;
        let _ = self.load_root_level(true).await;
        self.model.ui.show_setup_help = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{IDLE_AFTER, SEARCH_REAPPLY_INTERVAL};
    use crate::App;
    use crate::logic::errors::ErrorType;
    use crate::model::syncthing::ConnectionState;
    use crate::services::api::ApiRequest;
    use crate::test_http::{RecordedRequest, spawn_routed_stub};
    use crate::test_support::{
        create_test_app_at, create_test_app_with_api_rx, folder_status, folder_status_json,
        system_status_ok,
    };
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc::UnboundedReceiver;

    fn folder(id: &str) -> crate::api::Folder {
        serde_json::from_value(folder_json(id)).unwrap()
    }

    fn folder_json(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "label": id, "path": format!("/data/{}", id), "paused": false,
            "type": "sendreceive"
        })
    }

    fn disconnected() -> ConnectionState {
        ConnectionState::Disconnected {
            error_type: ErrorType::NetworkError,
            message: "Connection refused".to_string(),
        }
    }

    fn connecting(attempt: u32, next_retry_secs: u64) -> ConnectionState {
        ConnectionState::Connecting {
            attempt,
            last_error: Some("Connection refused".to_string()),
            next_retry_secs,
        }
    }

    fn drain(rx: &mut UnboundedReceiver<ApiRequest>) -> Vec<ApiRequest> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    // ========================================
    // RECONNECT BACKOFF
    // ========================================

    #[tokio::test]
    async fn test_no_attempt_before_the_delay_has_passed() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = disconnected();
        let start = Instant::now();
        app.last_reconnect_attempt = start;
        app.reconnect_delay = Duration::from_secs(5);

        app.tick_reconnect(start + Duration::from_secs(4));

        assert_eq!(app.model.syncthing.connection_state, disconnected());
        assert_eq!(app.reconnect_delay, Duration::from_secs(5));
        assert!(drain(&mut rx).is_empty());
    }

    #[tokio::test]
    async fn test_attempt_without_folders_probes_system_status_and_backs_off() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = disconnected();
        let start = Instant::now();
        app.last_reconnect_attempt = start;
        app.reconnect_delay = Duration::from_secs(5);

        app.tick_reconnect(start + Duration::from_secs(5));

        assert_eq!(app.model.syncthing.connection_state, connecting(1, 10));
        assert_eq!(app.reconnect_delay, Duration::from_secs(10));
        let sent = drain(&mut rx);
        assert_eq!(sent.len(), 1, "{:?}", sent);
        assert!(matches!(sent[0], ApiRequest::GetSystemStatus));
    }

    #[tokio::test]
    async fn test_attempt_with_folders_probes_their_status() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model.set_folders(vec![folder("media")]);
        app.model.syncthing.connection_state = disconnected();
        let start = Instant::now();
        app.last_reconnect_attempt = start;
        app.reconnect_delay = Duration::from_secs(5);

        app.tick_reconnect(start + Duration::from_secs(5));

        let sent = drain(&mut rx);
        assert_eq!(sent.len(), 1, "{:?}", sent);
        assert!(
            matches!(&sent[0], ApiRequest::GetFolderStatus { folder_id, .. } if folder_id == "media")
        );
    }

    #[tokio::test]
    async fn test_next_attempt_waits_for_the_doubled_delay() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = disconnected();
        let start = Instant::now();
        app.last_reconnect_attempt = start;
        app.reconnect_delay = Duration::from_secs(5);
        app.tick_reconnect(start + Duration::from_secs(5));
        drain(&mut rx);

        app.tick_reconnect(start + Duration::from_secs(14));
        assert_eq!(app.model.syncthing.connection_state, connecting(1, 10));
        assert!(drain(&mut rx).is_empty());

        app.tick_reconnect(start + Duration::from_secs(15));
        assert_eq!(app.model.syncthing.connection_state, connecting(2, 20));
        assert_eq!(drain(&mut rx).len(), 1);
    }

    #[tokio::test]
    async fn test_connected_resets_the_delay_and_probes_nothing() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = ConnectionState::Connected;
        app.reconnect_delay = Duration::from_secs(40);
        let long_ago = Instant::now();
        app.last_reconnect_attempt = long_ago;

        app.tick_reconnect(long_ago + Duration::from_secs(600));

        assert_eq!(app.reconnect_delay, Duration::from_secs(5));
        assert_eq!(
            app.model.syncthing.connection_state,
            ConnectionState::Connected
        );
        assert!(drain(&mut rx).is_empty());
    }

    // ========================================
    // SYSTEM STATUS AND CONNECTION STATS
    // ========================================

    fn count(rx: &mut UnboundedReceiver<ApiRequest>, wanted: fn(&ApiRequest) -> bool) -> usize {
        drain(rx).iter().filter(|req| wanted(req)).count()
    }

    fn is_system_status(req: &ApiRequest) -> bool {
        matches!(req, ApiRequest::GetSystemStatus)
    }

    fn is_connection_stats(req: &ApiRequest) -> bool {
        matches!(req, ApiRequest::GetConnectionStats)
    }

    /// `/rest/system/connections` with this device (MLCMR7B), one connected peer and one not
    fn connections_json() -> String {
        let device = |connected: bool| {
            serde_json::json!({
                "connected": connected, "address": "", "inBytesTotal": 0, "outBytesTotal": 0,
                "paused": false
            })
        };
        serde_json::json!({"connections": {
            "MLCMR7B": device(true), "PEERONE": device(true), "PEERTWO": device(false)
        }})
        .to_string()
    }

    #[tokio::test]
    async fn test_system_status_is_refreshed_every_30_seconds() {
        let (url, _requests) =
            spawn_routed_stub(vec![("/rest/system/connections", connections_json())]).await;
        let (mut app, mut rx) = create_test_app_at(&url);
        let start = Instant::now();
        app.last_system_status_update = start;

        app.tick_system_status(start + Duration::from_secs(29))
            .await;
        assert_eq!(count(&mut rx, is_system_status), 0, "too soon");

        app.tick_system_status(start + Duration::from_secs(30))
            .await;
        assert_eq!(count(&mut rx, is_system_status), 1);

        app.tick_system_status(start + Duration::from_secs(59))
            .await;
        assert_eq!(
            count(&mut rx, is_system_status),
            0,
            "too soon after the last one"
        );
        app.tick_system_status(start + Duration::from_secs(60))
            .await;
        assert_eq!(count(&mut rx, is_system_status), 1);
    }

    #[tokio::test]
    async fn test_system_status_refresh_counts_connected_peers() {
        let (url, _requests) =
            spawn_routed_stub(vec![("/rest/system/connections", connections_json())]).await;
        let (mut app, _rx) = create_test_app_at(&url);
        crate::handlers::api::handle_api_response(&mut app, system_status_ok());
        let start = Instant::now();
        app.last_system_status_update = start;

        app.tick_system_status(start + Duration::from_secs(30))
            .await;

        assert_eq!(app.model.syncthing.connected_device_count, Some(1));
    }

    #[tokio::test]
    async fn test_connection_stats_are_refreshed_every_5_seconds() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        let start = Instant::now();
        app.last_connection_stats_fetch = start;

        app.tick_connection_stats(start + Duration::from_millis(4999));
        assert_eq!(count(&mut rx, is_connection_stats), 0, "too soon");
        app.tick_connection_stats(start + Duration::from_secs(5));
        assert_eq!(count(&mut rx, is_connection_stats), 1);
        app.tick_connection_stats(start + Duration::from_millis(9999));
        assert_eq!(
            count(&mut rx, is_connection_stats),
            0,
            "too soon after the last one"
        );
        app.tick_connection_stats(start + Duration::from_secs(10));
        assert_eq!(count(&mut rx, is_connection_stats), 1);
    }

    // ========================================
    // QUEUED EVENTS
    // ========================================

    #[tokio::test]
    async fn test_a_burst_of_events_is_spread_over_frames() {
        let (mut app, _rx) = create_test_app_with_api_rx();
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        app.invalidation_rx = events;
        for n in 0..60 {
            tx.send(crate::test_support::item_started("media", &format!("f{n}")))
                .unwrap();
        }
        let syncing = |app: &App| {
            app.model
                .syncthing
                .syncing_files
                .get("media")
                .map_or(0, |s| s.len())
        };

        app.process_invalidations();
        assert_eq!(syncing(&app), 50);

        app.process_invalidations();
        assert_eq!(syncing(&app), 60);
    }

    // ========================================
    // IDLE WORK
    // ========================================

    /// App with a pending ignore of `media/a.mkv` whose deadline has passed at `now`
    fn app_with_expired_change(now: Instant) -> App {
        let (mut app, _rx) = create_test_app_with_api_rx();
        app.record_pending(
            "media",
            "a.mkv",
            crate::model::pending::PendingKind::Ignored {
                exists: true,
                deleting: false,
            },
        );
        app.model
            .pending
            .set_deadline("media", "a.mkv", now - Duration::from_secs(1));
        app
    }

    #[tokio::test]
    async fn test_idle_work_waits_until_the_user_has_been_idle() {
        let now = Instant::now() + Duration::from_secs(60);
        let mut app = app_with_expired_change(now);

        app.model.performance.last_user_action = now - Duration::from_millis(299);
        app.tick_idle(now);
        assert!(
            app.model.pending.get("media", "a.mkv").is_some(),
            "nothing runs while the user is active"
        );

        app.model.performance.last_user_action = now - Duration::from_millis(300);
        app.tick_idle(now);
        assert!(app.model.pending.get("media", "a.mkv").is_none());
    }

    /// Browsing the root of `media` (movies/, notes.txt) with a search for "jeff" applied
    /// before movies/ was listed, so it shows nothing
    fn searching_before_movies_listed() -> App {
        use crate::test_support::{dir_item, file_item, view_folder_root};
        let (mut app, _rx) = create_test_app_with_api_rx();
        let root = vec![dir_item("movies"), file_item("notes.txt")];
        app.cache
            .save_browse_items("media", None, &root, 0)
            .unwrap();
        view_folder_root(&mut app, "media", root);
        app.model.ui.search_query = "jeff".to_string();
        app.apply_search_filter();
        assert_eq!(
            app.model.navigation.breadcrumb_trail[0]
                .display_items()
                .len(),
            0
        );
        app.cache
            .save_browse_items("media", Some("movies/"), &[file_item("jeff-cut.mkv")], 0)
            .unwrap();
        app
    }

    fn shown(app: &App) -> Vec<String> {
        app.model.navigation.breadcrumb_trail[0]
            .display_items()
            .iter()
            .map(|item| item.name.clone())
            .collect()
    }

    #[tokio::test]
    async fn test_idle_work_reapplies_the_search_for_new_listings() {
        let now = Instant::now() + Duration::from_secs(60);
        let mut app = searching_before_movies_listed();
        app.model.performance.last_user_action = now - IDLE_AFTER;
        app.model.performance.last_search_filter_update = now - SEARCH_REAPPLY_INTERVAL;

        app.tick_idle(now);

        assert_eq!(shown(&app), vec!["movies"]);
    }

    #[tokio::test]
    async fn test_idle_search_reapply_waits_300ms_after_the_last() {
        let now = Instant::now() + Duration::from_secs(60);
        let mut app = searching_before_movies_listed();
        app.model.performance.last_user_action = now - IDLE_AFTER;
        app.model.performance.last_search_filter_update = now - Duration::from_millis(299);

        app.tick_idle(now);

        assert!(shown(&app).is_empty(), "re-applied too soon");
    }

    // ========================================
    // STATUS POLL OF BUSY FOLDERS
    // ========================================

    fn polled_folders(rx: &mut UnboundedReceiver<ApiRequest>) -> Vec<String> {
        let mut folders: Vec<String> = drain(rx)
            .into_iter()
            .filter_map(|req| match req {
                ApiRequest::GetFolderStatus { folder_id, .. } => Some(folder_id),
                _ => None,
            })
            .collect();
        folders.sort();
        folders
    }

    #[tokio::test]
    async fn test_status_poll_requests_only_busy_folders() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        for (id, state) in [
            ("media", "scanning"),
            ("music", "sync-waiting"),
            ("vault", "idle"),
        ] {
            app.model
                .syncthing
                .folder_statuses
                .insert(id.to_string(), folder_status(state));
        }
        let start = Instant::now();
        app.last_status_update = start;

        app.tick_status_poll(start + Duration::from_secs(2));

        assert_eq!(polled_folders(&mut rx), vec!["media", "music"]);
    }

    #[tokio::test]
    async fn test_status_poll_runs_every_two_seconds() {
        let (mut app, mut rx) = create_test_app_with_api_rx();
        app.model
            .syncthing
            .folder_statuses
            .insert("media".to_string(), folder_status("scanning"));
        let start = Instant::now();
        app.last_status_update = start;

        app.tick_status_poll(start + Duration::from_millis(1999));
        assert!(polled_folders(&mut rx).is_empty(), "too soon");

        app.tick_status_poll(start + Duration::from_secs(2));
        assert_eq!(polled_folders(&mut rx), vec!["media"]);

        app.tick_status_poll(start + Duration::from_millis(3999));
        assert!(
            polled_folders(&mut rx).is_empty(),
            "too soon after the last poll"
        );

        app.tick_status_poll(start + Duration::from_secs(4));
        assert_eq!(polled_folders(&mut rx), vec!["media"]);
    }

    // ========================================
    // FOLDER REFETCH AFTER RECONNECT
    // ========================================

    /// Routes for a Syncthing with `folders`, each idle and holding `a.mkv`; `skip` leaves
    /// out routes so those requests fail
    fn syncthing_routes(folders: &[&str], skip: &[&str]) -> Vec<(&'static str, String)> {
        let folders: Vec<serde_json::Value> = folders.iter().map(|id| folder_json(id)).collect();
        vec![
            (
                "/rest/system/version",
                r#"{"version":"v2.1.7"}"#.to_string(),
            ),
            (
                "/rest/system/config",
                serde_json::json!({"folders": folders, "devices": []}).to_string(),
            ),
            ("/rest/db/status", folder_status_json("idle").to_string()),
            (
                "/rest/db/browse",
                r#"[{"name":"a.mkv","type":"FILE_INFO_TYPE_FILE"}]"#.to_string(),
            ),
        ]
        .into_iter()
        .filter(|(route, _)| !skip.contains(route))
        .collect()
    }

    async fn app_needing_folders(
        routes: Vec<(&'static str, String)>,
    ) -> (App, UnboundedReceiver<RecordedRequest>) {
        let (url, requests) = spawn_routed_stub(routes).await;
        let (mut app, _rx) = create_test_app_at(&url);
        app.model.syncthing.connection_state = ConnectionState::Connected;
        app.model.ui.show_setup_help = true;
        app.model.ui.needs_folder_refresh = true;
        (app, requests)
    }

    fn folder_ids(app: &App) -> Vec<String> {
        app.model
            .syncthing
            .folders
            .iter()
            .map(|f| f.id.clone())
            .collect()
    }

    #[tokio::test]
    async fn test_refetch_selects_and_previews_first_folder_and_closes_setup_help() {
        let (mut app, _requests) =
            app_needing_folders(syncthing_routes(&["media", "vault"], &[])).await;

        app.refetch_folders_after_reconnect().await;

        assert!(!app.model.ui.needs_folder_refresh);
        assert!(!app.model.ui.show_setup_help);
        assert_eq!(folder_ids(&app), vec!["media", "vault"]);
        assert_eq!(app.model.navigation.folders_state_selection, Some(0));
        let trail = &app.model.navigation.breadcrumb_trail;
        assert_eq!(trail.len(), 1);
        assert_eq!(trail[0].folder_id, "media");
        assert_eq!(trail[0].items[0].name, "a.mkv");
        assert_eq!(
            app.model.navigation.focus_level, 0,
            "the first folder is previewed, not entered"
        );
    }

    #[tokio::test]
    async fn test_refetch_stores_version_statuses_and_cached_folders() {
        let (mut app, _requests) =
            app_needing_folders(syncthing_routes(&["media", "vault"], &[])).await;

        app.refetch_folders_after_reconnect().await;

        assert_eq!(app.model.syncthing.version.as_deref(), Some("v2.1.7"));
        let statuses = &app.model.syncthing.folder_statuses;
        assert_eq!(
            statuses.get("media").map(|s| s.state.as_str()),
            Some("idle")
        );
        assert_eq!(
            statuses.get("vault").map(|s| s.state.as_str()),
            Some("idle")
        );
        let cached: Vec<String> = app
            .cache
            .get_all_folders()
            .unwrap()
            .into_iter()
            .map(|f| f.id)
            .collect();
        assert_eq!(cached, vec!["media", "vault"]);
    }

    #[tokio::test]
    async fn test_refetch_with_no_folders_keeps_setup_help() {
        let (mut app, _requests) = app_needing_folders(syncthing_routes(&[], &[])).await;

        app.refetch_folders_after_reconnect().await;

        assert!(!app.model.ui.needs_folder_refresh);
        assert!(app.model.ui.show_setup_help);
        assert_eq!(app.model.navigation.folders_state_selection, None);
        assert!(app.model.navigation.breadcrumb_trail.is_empty());
    }

    #[tokio::test]
    async fn test_refetch_still_loads_folders_when_version_fetch_fails() {
        let (mut app, _requests) =
            app_needing_folders(syncthing_routes(&["media"], &["/rest/system/version"])).await;

        app.refetch_folders_after_reconnect().await;

        assert_eq!(app.model.syncthing.version, None);
        assert_eq!(folder_ids(&app), vec!["media"]);
        assert!(!app.model.ui.show_setup_help);
    }

    #[tokio::test]
    async fn test_refetch_without_flag_sends_nothing() {
        let (mut app, mut requests) = app_needing_folders(syncthing_routes(&["media"], &[])).await;
        app.model.ui.needs_folder_refresh = false;

        app.refetch_folders_after_reconnect().await;

        assert!(requests.try_recv().is_err(), "no request without the flag");
        assert!(app.model.syncthing.folders.is_empty());
    }

    #[tokio::test]
    async fn test_failed_refetch_is_retried_after_next_system_status() {
        let (mut app, _requests) =
            app_needing_folders(syncthing_routes(&["media"], &["/rest/system/config"])).await;

        app.refetch_folders_after_reconnect().await;
        assert!(app.model.syncthing.folders.is_empty());
        assert!(app.model.ui.show_setup_help);
        assert!(!app.model.ui.needs_folder_refresh);

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());
        assert!(
            app.model.ui.needs_folder_refresh,
            "the next SystemStatus asks for the folders again"
        );
    }

    // ========================================
    // SYSTEM STATUS ASKS FOR THE FOLDERS
    // ========================================

    #[tokio::test]
    async fn test_system_status_without_folders_after_disconnect_asks_for_folders() {
        let (mut app, _rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = disconnected();

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());

        assert!(app.model.ui.needs_folder_refresh);
        assert_eq!(
            app.model.syncthing.connection_state,
            ConnectionState::Connected
        );
    }

    /// A folder status reply can mark the app connected before SystemStatus arrives
    #[tokio::test]
    async fn test_system_status_without_folders_while_connected_asks_for_folders() {
        let (mut app, _rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = ConnectionState::Connected;

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());

        assert!(app.model.ui.needs_folder_refresh);
    }

    #[tokio::test]
    async fn test_system_status_without_folders_after_setup_help_closed_asks_for_folders() {
        let (mut app, _rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = disconnected();
        app.model.ui.show_setup_help = false;

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());

        assert!(app.model.ui.needs_folder_refresh);
    }

    #[tokio::test]
    async fn test_system_status_with_folders_asks_for_nothing() {
        let (mut app, _rx) = create_test_app_with_api_rx();
        app.model.set_folders(vec![folder("media")]);
        app.model.syncthing.connection_state = disconnected();

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());

        assert!(!app.model.ui.needs_folder_refresh);
    }

    #[tokio::test]
    async fn test_reconnect_without_folders_shows_them_after_system_status() {
        let (url, _requests) = spawn_routed_stub(syncthing_routes(&["media"], &[])).await;
        let (mut app, _rx) = create_test_app_at(&url);
        app.model.syncthing.connection_state = disconnected();
        app.model.ui.show_setup_help = true;

        crate::handlers::api::handle_api_response(&mut app, system_status_ok());
        app.refetch_folders_after_reconnect().await;

        assert_eq!(folder_ids(&app), vec!["media"]);
        assert_eq!(app.model.navigation.folders_state_selection, Some(0));
        assert!(!app.model.ui.show_setup_help);
    }
}
