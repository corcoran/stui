use anyhow::Result;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;
use tokio::time::{Duration, interval};

use crate::api::{
    BrowseItem, ConnectionStats, Device, FileDetails, FileVersion, FolderStatus, LocalChangedFile,
    LogLine, NeedResponse, RestoreError, SyncthingClient, SystemStatus, VersionsError,
};
use crate::logic::versions::{
    UndeleteOutcome, UndeleteResult, has_version_at, newest_first, newest_time, paths_below,
};
use crate::utils;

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

/// Page size of the need fetch behind the syncing set and the need index. Pagination spans
/// progress, queued and rest in that order; a folder needing more items gets an incomplete index.
pub const NEED_INDEX_PER_PAGE: u32 = 1000;

/// Index to insert a request of `priority` so the queue stays highest-priority first
/// (`High < Medium < Low` in `Ord`) and FIFO within a priority.
fn queue_insert_position(queued: impl Iterator<Item = Priority>, priority: Priority) -> usize {
    let mut len = 0;
    for (idx, p) in queued.enumerate() {
        if p > priority {
            return idx;
        }
        len = idx + 1;
    }
    len
}

/// Priority level for API requests
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    High,   // User-initiated actions (navigation, toggle ignore)
    Medium, // Visible items (current directory contents)
    Low,    // Prefetching, background updates
}

/// Unique identifier for deduplicating requests
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum RequestKey {
    Browse {
        folder_id: String,
        prefix: Option<String>,
    },
    FileInfo {
        folder_id: String,
        file_path: String,
    },
    FolderStatus {
        folder_id: String,
    },
    SystemStatus,
    Version,
    ConnectionStats,
    Devices,
    NeededFiles {
        folder_id: String,
        generation: u64,
        page: u32,
    },
    LocalChanged {
        folder_id: String,
    },
    FolderNeed {
        folder_id: String,
        requested_at: std::time::Instant,
    },
    LocalChangedIndex {
        folder_id: String,
        sequence: u64,
    },
    SystemLog {
        generation: u64,
    },
    FolderVersions {
        folder_id: String,
        generation: u64,
    },
}

/// API request types
#[derive(Debug, Clone)]
pub enum ApiRequest {
    /// Browse folder contents
    BrowseFolder {
        folder_id: String,
        prefix: Option<String>,
        priority: Priority,
        requested_at: std::time::Instant,
    },

    /// Get detailed file information
    GetFileInfo {
        folder_id: String,
        file_path: String,
        priority: Priority,
        requested_at: std::time::Instant,
    },

    /// Get folder sync status
    GetFolderStatus {
        folder_id: String,
        requested_at: std::time::Instant,
    },

    /// Trigger folder rescan (always high priority). Empty `paths` scans the whole folder,
    /// otherwise only those folder-relative paths.
    RescanFolder {
        folder_id: String,
        paths: Vec<String>,
    },

    /// Get system status (device info, uptime)
    GetSystemStatus,

    /// Get the Syncthing version string
    GetVersion,

    /// Get global connection/transfer statistics
    GetConnectionStats,

    /// Get list of all devices
    GetDevices,

    /// One page of /rest/db/need for the out-of-sync filter. `generation` and
    /// `sequence` come from the folder's `NeedPaging` and identify the fetch the page belongs to.
    /// Pages after the first are low priority.
    GetNeededFiles {
        folder_id: String,
        page: u32,
        perpage: u32,
        generation: u64,
        sequence: u64,
    },

    /// Get local changed files (receive-only folders)
    GetLocalChanged { folder_id: String },

    /// First page of /rest/db/need plus the expanded ignore patterns, feeding the syncing set
    /// and the need index. `requested_at` identifies the request (see `accept_need_response`).
    GetFolderNeed {
        folder_id: String,
        sequence: u64,
        requested_at: std::time::Instant,
    },

    /// /rest/db/localchanged for the need index (receive-only folders)
    GetLocalChangedIndex {
        folder_id: String,
        sequence: u64,
        requested_at: std::time::Instant,
    },

    /// Log lines since a time, for the log viewer opening `generation`
    GetSystemLog {
        generation: u64,
        since: Option<String>,
    },

    /// /rest/folder/versions for a folder, tagged with the generation that asked
    GetFolderVersions { folder_id: String, generation: u64 },

    /// Restores a saved version after checking, in the same request, that it is still listed.
    /// Syncthing archives the current file and then fails for a version time that matches
    /// nothing, so the check must come right before the POST.
    RestoreVersion {
        folder_id: String,
        path: String,
        version_time: String,
    },
    /// Restores a deleted file, or every deleted file below a folder, from its newest saved
    /// version: lists versions, skips what Syncthing already has, posts the rest in one batch,
    /// rescans and reports which restored paths are back.
    UndeleteFromVersions {
        folder_id: String,
        path: String,
        is_dir: bool,
        /// A folder's non-deleted local changes count as present too
        receive_only: bool,
    },
}

impl ApiRequest {
    /// Extract priority from request
    pub(crate) fn priority(&self) -> Priority {
        match self {
            ApiRequest::BrowseFolder { priority, .. } => *priority,
            ApiRequest::GetFileInfo { priority, .. } => *priority,
            // Folder status polling is medium priority (background refresh)
            ApiRequest::GetFolderStatus { .. } => Priority::Medium,
            ApiRequest::GetFolderVersions { .. } => Priority::Medium,
            ApiRequest::GetNeededFiles { page, .. } if *page > 1 => Priority::Low,
            // All other operations (SystemStatus, Devices, Rescan, etc) are high priority
            _ => Priority::High,
        }
    }

    /// Generate a unique key for deduplication
    fn key(&self) -> RequestKey {
        match self {
            ApiRequest::BrowseFolder {
                folder_id, prefix, ..
            } => RequestKey::Browse {
                folder_id: folder_id.clone(),
                prefix: prefix.clone(),
            },
            ApiRequest::GetFileInfo {
                folder_id,
                file_path,
                ..
            } => RequestKey::FileInfo {
                folder_id: folder_id.clone(),
                file_path: file_path.clone(),
            },
            ApiRequest::GetFolderStatus { folder_id, .. } => RequestKey::FolderStatus {
                folder_id: folder_id.clone(),
            },
            // Write operations don't deduplicate
            ApiRequest::RescanFolder { .. }
            | ApiRequest::RestoreVersion { .. }
            | ApiRequest::UndeleteFromVersions { .. } => RequestKey::Browse {
                folder_id: format!("write-{:?}", std::time::Instant::now()),
                prefix: None,
            },
            ApiRequest::GetSystemStatus => RequestKey::SystemStatus,
            ApiRequest::GetVersion => RequestKey::Version,
            ApiRequest::GetConnectionStats => RequestKey::ConnectionStats,
            ApiRequest::GetDevices => RequestKey::Devices,
            ApiRequest::GetNeededFiles {
                folder_id,
                generation,
                page,
                ..
            } => RequestKey::NeededFiles {
                folder_id: folder_id.clone(),
                generation: *generation,
                page: *page,
            },
            ApiRequest::GetLocalChanged { folder_id } => RequestKey::LocalChanged {
                folder_id: folder_id.clone(),
            },
            ApiRequest::GetFolderNeed {
                folder_id,
                requested_at,
                ..
            } => RequestKey::FolderNeed {
                folder_id: folder_id.clone(),
                requested_at: *requested_at,
            },
            ApiRequest::GetLocalChangedIndex {
                folder_id,
                sequence,
                ..
            } => RequestKey::LocalChangedIndex {
                folder_id: folder_id.clone(),
                sequence: *sequence,
            },
            ApiRequest::GetSystemLog { generation, .. } => RequestKey::SystemLog {
                generation: *generation,
            },
            ApiRequest::GetFolderVersions {
                folder_id,
                generation,
            } => RequestKey::FolderVersions {
                folder_id: folder_id.clone(),
                generation: *generation,
            },
        }
    }
}

/// API response types
#[derive(Debug)]
pub enum ApiResponse {
    BrowseResult {
        folder_id: String,
        prefix: Option<String>,
        items: Result<Vec<BrowseItem>, anyhow::Error>,
        requested_at: std::time::Instant,
    },

    FileInfoResult {
        folder_id: String,
        file_path: String,
        details: Box<Result<FileDetails, anyhow::Error>>,
        requested_at: std::time::Instant,
    },

    FolderStatusResult {
        folder_id: String,
        status: Result<FolderStatus, anyhow::Error>,
        requested_at: std::time::Instant,
    },

    RescanResult {
        folder_id: String,
        success: bool,
        error: Option<anyhow::Error>,
    },

    SystemStatusResult {
        status: Result<SystemStatus, anyhow::Error>,
    },

    VersionResult {
        version: Result<String, anyhow::Error>,
    },

    ConnectionStatsResult {
        stats: Result<ConnectionStats, anyhow::Error>,
    },

    DevicesResult {
        devices: Result<Vec<Device>, anyhow::Error>,
    },

    NeededFiles {
        folder_id: String,
        generation: u64,
        sequence: u64,
        page: u32,
        perpage: u32,
        response: Result<NeedResponse, anyhow::Error>,
    },

    LocalChanged {
        folder_id: String,
        file_paths: Vec<String>,
    },

    FolderNeed {
        folder_id: String,
        sequence: u64,
        requested_at: std::time::Instant,
        need: Result<NeedResponse, anyhow::Error>,
        ignore_patterns: Result<Vec<String>, anyhow::Error>,
    },

    LocalChangedIndex {
        folder_id: String,
        sequence: u64,
        requested_at: std::time::Instant,
        files: Result<Vec<LocalChangedFile>, anyhow::Error>,
    },

    SystemLogResult {
        generation: u64,
        lines: Result<Vec<LogLine>, anyhow::Error>,
    },

    FolderVersions {
        folder_id: String,
        generation: u64,
        result: Result<HashMap<String, Vec<FileVersion>>, VersionsError>,
    },

    VersionRestored {
        folder_id: String,
        path: String,
        outcome: RestoreOutcome,
    },

    Undeleted {
        folder_id: String,
        path: String,
        is_dir: bool,
        outcome: UndeleteOutcome,
    },
}

/// How a restore request ended
#[derive(Debug, Clone, PartialEq)]
pub enum RestoreOutcome {
    Restored,
    /// The version was no longer listed, so nothing was sent
    Gone,
    Failed(String),
}

/// Internal message for tracking completed requests
#[allow(dead_code)]
pub(crate) enum InternalMessage {
    Completed(RequestKey),
}

/// API service worker that processes requests in the background
pub struct ApiService {
    client: SyncthingClient,
    request_queue: VecDeque<(ApiRequest, Priority)>,
    in_flight: HashSet<RequestKey>,
    response_tx: mpsc::UnboundedSender<ApiResponse>,
    completion_tx: mpsc::UnboundedSender<InternalMessage>,
    max_concurrent: usize,
}

impl ApiService {
    pub(crate) fn new(
        client: SyncthingClient,
        response_tx: mpsc::UnboundedSender<ApiResponse>,
        completion_tx: mpsc::UnboundedSender<InternalMessage>,
    ) -> Self {
        Self {
            client,
            request_queue: VecDeque::new(),
            in_flight: HashSet::new(),
            response_tx,
            completion_tx,
            max_concurrent: 10, // Limit concurrent API calls
        }
    }

    /// Add a request to the queue
    fn enqueue(&mut self, request: ApiRequest) {
        // NOTE: We removed in_flight deduplication because it was never being cleared
        // when responses completed. Deduplication is now handled by loading_sync_states
        // in main.rs before requests are even sent.

        let priority = request.priority();

        // Insert based on priority (high priority at front)
        let insert_pos =
            queue_insert_position(self.request_queue.iter().map(|(_, p)| *p), priority);

        self.request_queue.insert(insert_pos, (request, priority));
    }

    /// Process the next request from the queue
    async fn process_next(&mut self) {
        if self.in_flight.len() >= self.max_concurrent {
            return; // At capacity, wait for some to complete
        }

        let Some((request, _)) = self.request_queue.pop_front() else {
            return; // Queue is empty
        };

        // Track in-flight for concurrency limiting
        let key = request.key();
        self.in_flight.insert(key.clone());

        // Clone what we need for the async task
        let client = self.client.clone();
        let response_tx = self.response_tx.clone();
        let completion_tx = self.completion_tx.clone();
        let completion_key = key.clone();

        // Spawn task to handle this request
        // Note: No per-request retries - background reconnection handles that
        tokio::spawn(async move {
            let response = Self::execute_request(&client, request).await;

            // Log before sending response
            if let ApiResponse::FileInfoResult {
                folder_id,
                file_path,
                ..
            } = &response
            {
                log_debug(&format!(
                    "DEBUG [API Service]: Sending FileInfoResult for folder={} path={}",
                    folder_id, file_path
                ));
            }

            let _ = response_tx.send(response);

            // Notify service that this request is complete
            let _ = completion_tx.send(InternalMessage::Completed(completion_key));
        });
    }

    /// Helper to get local changed file paths
    async fn get_local_changed_files(
        client: &SyncthingClient,
        folder_id: &str,
    ) -> Result<Vec<String>> {
        // Use get_local_changed_files() which includes deleted files
        // NOT get_local_changed_items() which filters them out for browse UI
        client.get_local_changed_files(folder_id).await
    }

    /// Execute an API request and return the response
    async fn execute_request(client: &SyncthingClient, request: ApiRequest) -> ApiResponse {
        match request {
            ApiRequest::BrowseFolder {
                folder_id,
                prefix,
                requested_at,
                ..
            } => {
                let items = client.browse_folder(&folder_id, prefix.as_deref()).await;

                ApiResponse::BrowseResult {
                    folder_id,
                    prefix,
                    items,
                    requested_at,
                }
            }

            ApiRequest::GetFileInfo {
                folder_id,
                file_path,
                requested_at,
                ..
            } => {
                log_debug(&format!(
                    "DEBUG [API Service GetFileInfo]: START folder={} path={}",
                    folder_id, file_path
                ));
                let details = client
                    .get_file_info(&folder_id, &file_path)
                    .await
                    .map_err(|e| {
                        log_debug(&format!(
                            "DEBUG [API Service GetFileInfo]: ERROR folder={} path={} error={}",
                            folder_id, file_path, e
                        ));
                        e
                    });

                log_debug(&format!(
                    "DEBUG [API Service GetFileInfo]: END folder={} path={} success={}",
                    folder_id,
                    file_path,
                    details.is_ok()
                ));

                ApiResponse::FileInfoResult {
                    folder_id,
                    file_path,
                    details: Box::new(details),
                    requested_at,
                }
            }

            ApiRequest::GetFolderStatus {
                folder_id,
                requested_at,
            } => {
                let status = client.get_folder_status(&folder_id).await;

                ApiResponse::FolderStatusResult {
                    folder_id,
                    status,
                    requested_at,
                }
            }

            ApiRequest::RescanFolder { folder_id, paths } => {
                match client.rescan_paths(&folder_id, &paths).await {
                    Ok(()) => ApiResponse::RescanResult {
                        folder_id,
                        success: true,
                        error: None,
                    },
                    Err(e) => ApiResponse::RescanResult {
                        folder_id,
                        success: false,
                        error: Some(e),
                    },
                }
            }

            ApiRequest::GetSystemStatus => {
                let status = client.get_system_status().await;

                ApiResponse::SystemStatusResult { status }
            }

            ApiRequest::GetVersion => ApiResponse::VersionResult {
                version: client.get_version().await,
            },

            ApiRequest::GetConnectionStats => {
                let stats = client.get_connection_stats().await;

                ApiResponse::ConnectionStatsResult { stats }
            }

            ApiRequest::GetDevices => {
                let devices = client.get_devices().await;

                ApiResponse::DevicesResult { devices }
            }

            ApiRequest::GetNeededFiles {
                folder_id,
                page,
                perpage,
                generation,
                sequence,
            } => {
                let response = client
                    .get_needed_files(&folder_id, Some(page), Some(perpage))
                    .await;
                if let Err(e) = &response {
                    log_debug(&format!(
                        "Failed to get needed files for {} page {}: {}",
                        folder_id, page, e
                    ));
                }
                ApiResponse::NeededFiles {
                    folder_id,
                    generation,
                    sequence,
                    page,
                    perpage,
                    response,
                }
            }

            ApiRequest::GetLocalChanged { folder_id } => {
                match Self::get_local_changed_files(client, &folder_id).await {
                    Ok(file_paths) => ApiResponse::LocalChanged {
                        folder_id: folder_id.clone(),
                        file_paths,
                    },
                    Err(e) => {
                        log_debug(&format!(
                            "Failed to get local changed files for {}: {}",
                            folder_id, e
                        ));
                        // Return empty response on error
                        ApiResponse::LocalChanged {
                            folder_id,
                            file_paths: vec![],
                        }
                    }
                }
            }

            ApiRequest::GetFolderNeed {
                folder_id,
                sequence,
                requested_at,
            } => {
                let (need, ignore_patterns) = tokio::join!(
                    client.get_needed_files(&folder_id, Some(1), Some(NEED_INDEX_PER_PAGE)),
                    client.get_ignores(&folder_id),
                );
                let ignore_patterns = ignore_patterns.map(crate::api::Ignores::effective);
                if let Err(e) = &need {
                    log_debug(&format!("Failed to get need for {}: {}", folder_id, e));
                }
                if let Err(e) = &ignore_patterns {
                    log_debug(&format!("Failed to get ignores for {}: {}", folder_id, e));
                }
                ApiResponse::FolderNeed {
                    folder_id,
                    sequence,
                    requested_at,
                    need,
                    ignore_patterns,
                }
            }

            ApiRequest::GetLocalChangedIndex {
                folder_id,
                sequence,
                requested_at,
            } => {
                let files = client.get_local_changed_entries(&folder_id).await;
                if let Err(e) = &files {
                    log_debug(&format!(
                        "Failed to get local changes for {}: {}",
                        folder_id, e
                    ));
                }
                ApiResponse::LocalChangedIndex {
                    folder_id,
                    sequence,
                    requested_at,
                    files,
                }
            }

            ApiRequest::GetSystemLog { generation, since } => {
                let lines = client.get_system_log(since.as_deref()).await;
                if let Err(e) = &lines {
                    log_debug(&format!("Failed to get the system log: {:#}", e));
                }
                ApiResponse::SystemLogResult { generation, lines }
            }

            ApiRequest::GetFolderVersions {
                folder_id,
                generation,
            } => {
                let result = client.get_folder_versions(&folder_id).await;
                if let Err(e) = &result {
                    log_debug(&format!(
                        "Failed to get versions for {}: {:?}",
                        folder_id, e
                    ));
                }
                ApiResponse::FolderVersions {
                    folder_id,
                    generation,
                    result,
                }
            }

            ApiRequest::RestoreVersion {
                folder_id,
                path,
                version_time,
            } => {
                let outcome = match client.get_folder_versions(&folder_id).await {
                    Err(VersionsError::NoVersioner) => {
                        RestoreOutcome::Failed("folder has no versioner".to_string())
                    }
                    Err(VersionsError::Paused) => {
                        RestoreOutcome::Failed("folder is paused".to_string())
                    }
                    Err(VersionsError::Failed(reason)) => RestoreOutcome::Failed(reason),
                    Ok(versions) => {
                        let listed = versions
                            .get(&path)
                            .is_some_and(|entries| has_version_at(entries, &version_time));
                        if !listed {
                            RestoreOutcome::Gone
                        } else {
                            match client
                                .restore_folder_version(&folder_id, &path, &version_time)
                                .await
                            {
                                Ok(()) => RestoreOutcome::Restored,
                                Err(reason) => RestoreOutcome::Failed(reason),
                            }
                        }
                    }
                };
                log_debug(&format!(
                    "Restore of {} in {} at {}: {:?}",
                    path, folder_id, version_time, outcome
                ));
                ApiResponse::VersionRestored {
                    folder_id,
                    path,
                    outcome,
                }
            }

            ApiRequest::UndeleteFromVersions {
                folder_id,
                path,
                is_dir,
                receive_only,
            } => {
                let outcome =
                    undelete_from_versions(client, &folder_id, &path, is_dir, receive_only).await;
                log_debug(&format!(
                    "Undelete of {} in {}: {:?}",
                    path, folder_id, outcome
                ));
                ApiResponse::Undeleted {
                    folder_id,
                    path,
                    is_dir,
                    outcome,
                }
            }
        }
    }
}

/// Files among `candidates` that Syncthing has. A folder is read with one recursive browse of
/// the global state, plus the local changes of a Receive Only folder, whose local additions
/// are invalid globally; a file with its FileInfo.
async fn present_among(
    client: &SyncthingClient,
    folder_id: &str,
    path: &str,
    is_dir: bool,
    receive_only: bool,
    candidates: &[String],
) -> Result<HashSet<String>> {
    if is_dir {
        let mut listed: HashSet<String> = client
            .browse_tree_paths(folder_id, path)
            .await?
            .into_iter()
            .collect();
        if receive_only {
            let below = format!("{path}/");
            listed.extend(
                client
                    .get_local_changed_entries(folder_id)
                    .await?
                    .into_iter()
                    .filter(|change| !change.deleted && change.name.starts_with(&below))
                    .map(|change| change.name),
            );
        }
        Ok(candidates
            .iter()
            .filter(|c| listed.contains(*c))
            .cloned()
            .collect())
    } else if client.file_present(folder_id, path).await? {
        Ok(candidates.iter().cloned().collect())
    } else {
        Ok(HashSet::new())
    }
}

async fn undelete_from_versions(
    client: &SyncthingClient,
    folder_id: &str,
    path: &str,
    is_dir: bool,
    receive_only: bool,
) -> UndeleteOutcome {
    let versions = match client.get_folder_versions(folder_id).await {
        Ok(map) => newest_first(map),
        Err(VersionsError::NoVersioner) => {
            return UndeleteOutcome::Failed("folder has no versioner".to_string());
        }
        Err(VersionsError::Paused) => {
            return UndeleteOutcome::Failed("folder is paused".to_string());
        }
        Err(VersionsError::Failed(reason)) => return UndeleteOutcome::Failed(reason),
    };
    let candidates = if is_dir {
        paths_below(&versions, path)
    } else {
        vec![path.to_string()]
    };
    let present =
        match present_among(client, folder_id, path, is_dir, receive_only, &candidates).await {
            Ok(present) => present,
            Err(e) => return UndeleteOutcome::Failed(format!("{e:#}")),
        };

    let mut result = UndeleteResult::default();
    let mut to_post = std::collections::BTreeMap::new();
    for candidate in candidates {
        match newest_time(&versions, &candidate) {
            Some(time) if !present.contains(&candidate) => {
                to_post.insert(candidate, time.to_string());
            }
            _ => result.skipped.push(candidate),
        }
    }
    if to_post.is_empty() {
        return UndeleteOutcome::Done(result);
    }

    let bytes: u64 = to_post
        .keys()
        .filter_map(|p| versions.get(p)?.first())
        .map(|v| v.size)
        .sum();
    let timeout = crate::api::batch_restore_timeout(to_post.len(), bytes);
    let reply = client
        .restore_folder_versions(folder_id, &to_post, timeout)
        .await;
    if let Err(e) = client.rescan_paths(folder_id, &[path.to_string()]).await {
        log_debug(&format!(
            "Rescan of {} in {} failed: {}",
            path, folder_id, e
        ));
    }
    let failures = match reply {
        Ok(failures) => failures,
        Err(RestoreError::Rejected(reason)) => return UndeleteOutcome::Failed(reason),
        Err(RestoreError::NoAnswer(reason)) => return UndeleteOutcome::NoAnswer(reason),
    };

    for posted in to_post.keys() {
        match failures.get(posted) {
            Some(reason) => result.failed.push((posted.clone(), reason.clone())),
            None => result.restored.push(posted.clone()),
        }
    }
    if !result.restored.is_empty()
        && let Ok(back) = present_among(
            client,
            folder_id,
            path,
            is_dir,
            receive_only,
            &result.restored,
        )
        .await
    {
        result.present = result
            .restored
            .iter()
            .filter(|p| back.contains(*p))
            .cloned()
            .collect();
    }
    UndeleteOutcome::Done(result)
}

/// Spawn the API service worker
pub fn spawn_api_service(
    client: SyncthingClient,
) -> (
    mpsc::UnboundedSender<ApiRequest>,
    mpsc::UnboundedReceiver<ApiResponse>,
) {
    let (request_tx, mut request_rx) = mpsc::unbounded_channel::<ApiRequest>();
    let (response_tx, response_rx) = mpsc::unbounded_channel::<ApiResponse>();
    let (completion_tx, mut completion_rx) = mpsc::unbounded_channel::<InternalMessage>();

    tokio::spawn(async move {
        let mut service = ApiService::new(client, response_tx, completion_tx);

        // Ticker for processing queue
        let mut tick = interval(Duration::from_millis(10));

        loop {
            tokio::select! {
                // Receive new requests
                Some(request) = request_rx.recv() => {
                    service.enqueue(request);
                }

                // Handle completion notifications
                Some(InternalMessage::Completed(key)) = completion_rx.recv() => {
                    service.in_flight.remove(&key);
                    // Only log when there are still requests in flight (to reduce log spam)
                    if !service.in_flight.is_empty() {
                        log_debug(&format!("DEBUG [API Service]: Removed from in_flight, now {} in flight", service.in_flight.len()));
                    }
                }

                // Process queue at regular intervals
                _ = tick.tick() => {
                    // Process multiple requests per tick if queue has items
                    for _ in 0..5 {
                        if service.request_queue.is_empty() {
                            break;
                        }
                        service.process_next().await;
                    }
                }
            }
        }
    });

    (request_tx, response_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================
    // QUEUE ORDERING
    // ========================================

    fn insert(queue: &mut Vec<Priority>, p: Priority) {
        let pos = queue_insert_position(queue.iter().copied(), p);
        queue.insert(pos, p);
    }

    #[test]
    fn test_high_goes_ahead_of_lower_priorities() {
        let mut q = vec![Priority::Medium, Priority::Low];
        insert(&mut q, Priority::High);
        assert_eq!(q, vec![Priority::High, Priority::Medium, Priority::Low]);
    }

    #[test]
    fn test_low_goes_behind_higher_priorities() {
        let mut q = vec![Priority::High, Priority::Medium];
        insert(&mut q, Priority::Low);
        assert_eq!(q, vec![Priority::High, Priority::Medium, Priority::Low]);
    }

    #[test]
    fn test_same_priority_is_fifo() {
        let mut q = vec![Priority::High, Priority::Medium, Priority::Low];
        let pos = queue_insert_position(q.iter().copied(), Priority::Medium);
        assert_eq!(pos, 2, "new Medium goes after existing Medium, before Low");
        q.insert(pos, Priority::Medium);
        assert_eq!(
            q,
            vec![
                Priority::High,
                Priority::Medium,
                Priority::Medium,
                Priority::Low
            ]
        );
    }

    #[test]
    fn test_empty_queue_inserts_at_front() {
        assert_eq!(queue_insert_position(std::iter::empty(), Priority::Low), 0);
    }

    // ========================================
    // SYSTEM LOG
    // ========================================

    #[test]
    fn test_system_log_key_differs_by_generation() {
        let key = |generation, since: Option<&str>| {
            ApiRequest::GetSystemLog {
                generation,
                since: since.map(str::to_string),
            }
            .key()
        };
        assert_ne!(key(1, None), key(2, None));
        assert_eq!(key(1, None), key(1, Some("2026-01-01T10:00:00Z")));
    }

    // ========================================
    // RESTORE VERSION
    // ========================================

    const LIST_WITH_T: &str = r#"{"docs/a.md":[{"versionTime":"2026-11-27T14:30:05+01:00","modTime":"2026-11-27T13:00:00+01:00","size":3}]}"#;

    async fn run_restore(
        responses: Vec<(&'static str, &'static str)>,
        version_time: &str,
    ) -> (
        ApiResponse,
        tokio::sync::mpsc::UnboundedReceiver<crate::test_http::RecordedRequest>,
    ) {
        let (url, requests) = crate::test_http::spawn_recording_stub(responses).await;
        let client = SyncthingClient::new(url, "key".to_string());
        let response = ApiService::execute_request(
            &client,
            ApiRequest::RestoreVersion {
                folder_id: "notes".to_string(),
                path: "docs/a.md".to_string(),
                version_time: version_time.to_string(),
            },
        )
        .await;
        (response, requests)
    }

    fn outcome(response: ApiResponse) -> RestoreOutcome {
        match response {
            ApiResponse::VersionRestored {
                folder_id,
                path,
                outcome,
            } => {
                assert_eq!(folder_id, "notes");
                assert_eq!(path, "docs/a.md");
                outcome
            }
            other => panic!("unexpected response {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_restore_request_checks_then_posts() {
        let (response, mut requests) = run_restore(
            vec![("200 OK", LIST_WITH_T), ("200 OK", "{}")],
            "2026-11-27T14:30:05+01:00",
        )
        .await;
        assert_eq!(outcome(response), RestoreOutcome::Restored);
        assert!(
            requests
                .try_recv()
                .unwrap()
                .line
                .starts_with("GET /rest/folder/versions?folder=notes")
        );
        assert!(
            requests
                .try_recv()
                .unwrap()
                .line
                .starts_with("POST /rest/folder/versions?folder=notes")
        );
    }

    #[tokio::test]
    async fn test_restore_request_gone_sends_no_post() {
        let (response, mut requests) =
            run_restore(vec![("200 OK", LIST_WITH_T)], "2026-11-27T14:30:06+01:00").await;
        assert_eq!(outcome(response), RestoreOutcome::Gone);
        assert!(requests.try_recv().unwrap().line.starts_with("GET "));
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_restore_request_matches_other_offset() {
        let (response, mut requests) = run_restore(
            vec![("200 OK", LIST_WITH_T), ("200 OK", "{}")],
            "2026-11-27T13:30:05Z",
        )
        .await;
        assert_eq!(outcome(response), RestoreOutcome::Restored);
        requests.try_recv().unwrap();
        assert!(requests.try_recv().unwrap().line.starts_with("POST "));
    }

    #[tokio::test]
    async fn test_restore_request_paused() {
        let (response, mut requests) = run_restore(
            vec![("500 Internal Server Error", "folder is paused")],
            "2026-11-27T14:30:05+01:00",
        )
        .await;
        assert_eq!(
            outcome(response),
            RestoreOutcome::Failed("folder is paused".to_string())
        );
        requests.try_recv().unwrap();
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_restore_request_no_versioner() {
        let (response, _requests) = run_restore(
            vec![("500 Internal Server Error", "folder has no versioner")],
            "2026-11-27T14:30:05+01:00",
        )
        .await;
        assert_eq!(
            outcome(response),
            RestoreOutcome::Failed("folder has no versioner".to_string())
        );
    }

    #[test]
    fn test_restore_request_is_high_priority_and_never_deduplicated() {
        let req = || ApiRequest::RestoreVersion {
            folder_id: "notes".to_string(),
            path: "a".to_string(),
            version_time: "t".to_string(),
        };
        assert_eq!(req().priority(), Priority::High);
        let first = req().key();
        std::thread::sleep(Duration::from_millis(2));
        assert_ne!(first, req().key());
    }

    // ========================================
    // UNDELETE
    // ========================================

    const OLD_VERSIONS: &str = r#"{"old/a.md":[{"versionTime":"2026-11-27T10:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1},{"versionTime":"2026-11-27T12:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1}],"old/b.md":[{"versionTime":"2026-11-27T11:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1}]}"#;
    const BROWSE_BOTH: &str = r#"[{"name":"a.md","type":"FILE_INFO_TYPE_FILE"},{"name":"b.md","type":"FILE_INFO_TYPE_FILE"}]"#;
    const BROWSE_A: &str = r#"[{"name":"a.md","type":"FILE_INFO_TYPE_FILE"}]"#;

    async fn run_undelete(
        responses: Vec<(&'static str, &'static str)>,
        path: &str,
        is_dir: bool,
    ) -> (
        UndeleteOutcome,
        tokio::sync::mpsc::UnboundedReceiver<crate::test_http::RecordedRequest>,
    ) {
        run_undelete_in(responses, path, is_dir, false).await
    }

    async fn run_undelete_in(
        responses: Vec<(&'static str, &'static str)>,
        path: &str,
        is_dir: bool,
        receive_only: bool,
    ) -> (
        UndeleteOutcome,
        tokio::sync::mpsc::UnboundedReceiver<crate::test_http::RecordedRequest>,
    ) {
        let (url, requests) = crate::test_http::spawn_recording_stub(responses).await;
        let client = SyncthingClient::new(url, "key".to_string());
        let response = ApiService::execute_request(
            &client,
            ApiRequest::UndeleteFromVersions {
                folder_id: "notes".to_string(),
                path: path.to_string(),
                is_dir,
                receive_only,
            },
        )
        .await;
        match response {
            ApiResponse::Undeleted {
                folder_id,
                path: reply_path,
                is_dir: reply_is_dir,
                outcome,
            } => {
                assert_eq!(folder_id, "notes");
                assert_eq!(reply_path, path);
                assert_eq!(reply_is_dir, is_dir);
                (outcome, requests)
            }
            other => panic!("unexpected response {other:?}"),
        }
    }

    fn drain(
        requests: &mut tokio::sync::mpsc::UnboundedReceiver<crate::test_http::RecordedRequest>,
    ) -> Vec<crate::test_http::RecordedRequest> {
        let mut all = Vec::new();
        while let Ok(r) = requests.try_recv() {
            all.push(r);
        }
        all
    }

    #[tokio::test]
    async fn test_undelete_folder_posts_newest_after_checks() {
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("200 OK", "[]"),
                ("200 OK", "{}"),
                ("200 OK", ""),
                ("200 OK", BROWSE_BOTH),
            ],
            "old",
            true,
        )
        .await;
        let paths = vec!["old/a.md".to_string(), "old/b.md".to_string()];
        assert_eq!(
            outcome,
            UndeleteOutcome::Done(UndeleteResult {
                restored: paths.clone(),
                present: paths,
                ..Default::default()
            })
        );
        let sent = drain(&mut requests);
        let lines: Vec<&str> = sent.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert!(lines[0].starts_with("GET /rest/folder/versions?folder=notes"));
        assert!(lines[1].starts_with("GET /rest/db/browse?folder=notes&prefix=old%2F"));
        assert!(lines[2].starts_with("POST /rest/folder/versions?folder=notes"));
        assert!(lines[3].starts_with("POST /rest/db/scan?folder=notes&sub=old "));
        assert!(lines[4].starts_with("GET /rest/db/browse?folder=notes&prefix=old%2F"));
        let body: serde_json::Value = serde_json::from_str(&sent[2].body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "old/a.md": "2026-11-27T12:00:00Z",
                "old/b.md": "2026-11-27T11:00:00Z"
            })
        );
    }

    #[tokio::test]
    async fn test_undelete_skips_present_and_versionless() {
        let versions = r#"{"old/a.md":[{"versionTime":"2026-11-27T10:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1}],"old/b.md":[{"versionTime":"2026-11-27T11:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1}],"old/c.md":[]}"#;
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", versions),
                ("200 OK", BROWSE_A),
                ("200 OK", "{}"),
                ("200 OK", ""),
                ("200 OK", BROWSE_BOTH),
            ],
            "old",
            true,
        )
        .await;
        let UndeleteOutcome::Done(result) = outcome else {
            panic!("expected Done");
        };
        assert_eq!(
            result.skipped,
            vec!["old/a.md".to_string(), "old/c.md".to_string()]
        );
        assert_eq!(result.restored, vec!["old/b.md".to_string()]);
        let sent = drain(&mut requests);
        let body: serde_json::Value = serde_json::from_str(&sent[2].body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"old/b.md": "2026-11-27T11:00:00Z"})
        );
    }

    #[tokio::test]
    async fn test_undelete_nothing_left_posts_nothing() {
        let (outcome, mut requests) = run_undelete(
            vec![("200 OK", OLD_VERSIONS), ("200 OK", BROWSE_BOTH)],
            "old",
            true,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Done(UndeleteResult {
                skipped: vec!["old/a.md".to_string(), "old/b.md".to_string()],
                ..Default::default()
            })
        );
        let sent = drain(&mut requests);
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|r| r.line.starts_with("GET ")));
    }

    #[tokio::test]
    async fn test_undelete_file_uses_file_info() {
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", IDEAS_VERSIONS),
                ("404 Not Found", "no such object in the index\n"),
                ("200 OK", r#"{"notes/ideas.md":"denied"}"#),
                ("200 OK", ""),
            ],
            "notes/ideas.md",
            false,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Done(UndeleteResult {
                failed: vec![("notes/ideas.md".to_string(), "denied".to_string())],
                ..Default::default()
            })
        );
        let sent = drain(&mut requests);
        let lines: Vec<&str> = sent.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[1].starts_with("GET /rest/db/file?folder=notes&file=notes%2Fideas.md"));
        assert!(lines[2].starts_with("POST /rest/folder/versions"));
        assert!(lines[3].starts_with("POST /rest/db/scan?folder=notes"));
    }

    const IDEAS_VERSIONS: &str = r#"{"notes/ideas.md":[{"versionTime":"2026-11-27T12:00:00Z","modTime":"2026-11-27T09:00:00Z","size":1}]}"#;

    #[tokio::test]
    async fn test_undelete_presence_error_posts_nothing() {
        for (path, is_dir, versions) in [
            ("old", true, OLD_VERSIONS),
            ("notes/ideas.md", false, IDEAS_VERSIONS),
        ] {
            let (outcome, mut requests) = run_undelete(
                vec![
                    ("200 OK", versions),
                    ("500 Internal Server Error", "database is closed\n"),
                ],
                path,
                is_dir,
            )
            .await;
            assert!(
                matches!(&outcome, UndeleteOutcome::Failed(reason)
                    if reason.contains("database is closed")),
                "{path}: {outcome:?}"
            );
            let sent = drain(&mut requests);
            assert_eq!(sent.len(), 2, "{path}: {sent:?}");
            assert!(sent.iter().all(|r| r.line.starts_with("GET ")), "{sent:?}");
        }
    }

    #[tokio::test]
    async fn test_undelete_receive_only_counts_local_additions() {
        let before = r#"{"files":[{"name":"old/a.md","deleted":false},{"name":"old/b.md","deleted":true},{"name":"old2/x.md","deleted":false}]}"#;
        let after = r#"{"files":[{"name":"old/a.md","deleted":false},{"name":"old/b.md","deleted":false}]}"#;
        let (outcome, mut requests) = run_undelete_in(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("200 OK", "[]"),
                ("200 OK", before),
                ("200 OK", "{}"),
                ("200 OK", ""),
                ("200 OK", "[]"),
                ("200 OK", after),
            ],
            "old",
            true,
            true,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Done(UndeleteResult {
                restored: vec!["old/b.md".to_string()],
                skipped: vec!["old/a.md".to_string()],
                present: vec!["old/b.md".to_string()],
                ..Default::default()
            })
        );
        let sent = drain(&mut requests);
        let lines: Vec<&str> = sent.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines.len(), 7, "{lines:?}");
        assert!(lines[2].starts_with("GET /rest/db/localchanged?folder=notes"));
        assert!(lines[3].starts_with("POST /rest/folder/versions?folder=notes"));
        assert!(lines[6].starts_with("GET /rest/db/localchanged?folder=notes"));
        let body: serde_json::Value = serde_json::from_str(&sent[3].body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"old/b.md": "2026-11-27T11:00:00Z"})
        );
    }

    #[tokio::test]
    async fn test_undelete_receive_only_local_changes_error_posts_nothing() {
        let (outcome, mut requests) = run_undelete_in(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("200 OK", "[]"),
                ("500 Internal Server Error", "database is closed\n"),
            ],
            "old",
            true,
            true,
        )
        .await;
        assert!(matches!(outcome, UndeleteOutcome::Failed(_)), "{outcome:?}");
        let sent = drain(&mut requests);
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert!(sent.iter().all(|r| r.line.starts_with("GET ")), "{sent:?}");
    }

    #[tokio::test]
    async fn test_undelete_post_rejected_still_rescans() {
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("200 OK", "[]"),
                ("500 Internal Server Error", "folder is paused\n"),
                ("200 OK", ""),
            ],
            "old",
            true,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Failed("folder is paused".to_string())
        );
        let sent = drain(&mut requests);
        let lines: Vec<&str> = sent.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[2].starts_with("POST /rest/folder/versions?folder=notes"));
        assert!(lines[3].starts_with("POST /rest/db/scan?folder=notes&sub=old "));
    }

    #[tokio::test]
    async fn test_undelete_file_missing_from_fresh_list() {
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("404 Not Found", "no such object in the index\n"),
            ],
            "notes/ideas.md",
            false,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Done(UndeleteResult {
                skipped: vec!["notes/ideas.md".to_string()],
                ..Default::default()
            })
        );
        assert!(
            drain(&mut requests)
                .iter()
                .all(|r| !r.line.starts_with("POST ")),
        );
        assert_eq!(
            crate::logic::versions::undelete_outcome_toast(
                "ideas.md",
                "notes/ideas.md",
                false,
                &outcome
            ),
            crate::logic::versions::Toast::Warning("Nothing to restore for ideas.md".to_string())
        );
    }

    #[tokio::test]
    async fn test_undelete_post_without_answer_still_rescans() {
        let (outcome, mut requests) = run_undelete(
            vec![
                ("200 OK", OLD_VERSIONS),
                ("200 OK", "[]"),
                (crate::test_http::DROP_CONNECTION, ""),
                ("200 OK", ""),
            ],
            "old",
            true,
        )
        .await;
        assert!(
            matches!(&outcome, UndeleteOutcome::NoAnswer(reason) if !reason.is_empty()),
            "{outcome:?}"
        );
        let sent = drain(&mut requests);
        let lines: Vec<&str> = sent.iter().map(|r| r.line.as_str()).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[2].starts_with("POST /rest/folder/versions?folder=notes"));
        assert!(lines[3].starts_with("POST /rest/db/scan?folder=notes"));
    }

    #[tokio::test]
    async fn test_undelete_versions_error_fails() {
        let (outcome, mut requests) = run_undelete(
            vec![("500 Internal Server Error", "folder is paused")],
            "old",
            true,
        )
        .await;
        assert_eq!(
            outcome,
            UndeleteOutcome::Failed("folder is paused".to_string())
        );
        assert_eq!(drain(&mut requests).len(), 1);
    }

    #[test]
    fn test_undelete_request_is_high_priority_and_never_deduplicated() {
        let req = || ApiRequest::UndeleteFromVersions {
            folder_id: "notes".to_string(),
            path: "old".to_string(),
            is_dir: true,
            receive_only: false,
        };
        assert_eq!(req().priority(), Priority::High);
        let first = req().key();
        std::thread::sleep(Duration::from_millis(2));
        assert_ne!(first, req().key());
    }
}
