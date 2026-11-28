use anyhow::Result;
use clap::Parser;
use crossterm::{
    event::{self, Event, KeyEvent},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// Syncthing TUI Manager
#[derive(Parser, Debug)]
#[command(author, version = VERSION, about, long_about = None)]
struct Args {
    /// Enable debug logging to platform-specific temp directory
    #[arg(short, long)]
    debug: bool,

    /// Enable vim keybindings (hjkl, ^D/U, ^F/B, gg/G)
    #[arg(long)]
    vim: bool,

    /// Path to config file (default: platform-specific, see docs)
    #[arg(short, long)]
    config: Option<String>,
}

// Global flag for debug mode
static DEBUG_MODE: AtomicBool = AtomicBool::new(false);

mod api;
mod app;
mod cache;
mod config;
mod handlers;
mod logic;
mod model;
mod services;
mod terminal_query;
#[cfg(test)]
mod test_http;
#[cfg(test)]
mod test_support;
mod ui;
mod utils;

use api::{BrowseItem, Folder, SyncState, SyncthingClient};
use cache::CacheDb;
use config::Config;
use stui::{DisplayMode, SortMode};
use ui::icons::{IconMode, IconRenderer, IconTheme};

// Build version string with git hash and build date
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("GIT_HASH"),
    ") - ",
    env!("BUILD_DATE")
);

fn log_debug(msg: &str) {
    // Only log if debug mode is enabled
    if !DEBUG_MODE.load(Ordering::Relaxed) {
        return;
    }

    use std::fs::OpenOptions;
    use std::io::Write;
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(utils::get_debug_log_path())
    {
        let _ = writeln!(file, "{}", msg);
    }
}

#[derive(Clone, Debug)]
pub struct ImageMetadata {
    pub dimensions: Option<(u32, u32)>,
    pub format: Option<String>,
    pub file_size: u64,
}

pub enum ImagePreviewState {
    Loading,
    Ready {
        protocol: Box<ratatui_image::protocol::StatefulProtocol>,
        metadata: ImageMetadata,
    },
    Failed {
        metadata: ImageMetadata,
    },
}

impl std::fmt::Debug for ImagePreviewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImagePreviewState::Loading => write!(f, "ImagePreviewState::Loading"),
            ImagePreviewState::Ready { metadata, .. } => f
                .debug_struct("ImagePreviewState::Ready")
                .field("metadata", metadata)
                .field("protocol", &"<StatefulProtocol>")
                .finish(),
            ImagePreviewState::Failed { metadata } => f
                .debug_struct("ImagePreviewState::Failed")
                .field("metadata", metadata)
                .finish(),
        }
    }
}

/// (folder id, directory prefix) -> (read at, child states; None if not all known)
type DirChildStates = HashMap<(String, String), (Instant, Option<Vec<SyncState>>)>;

pub struct App {
    pub model: model::Model,

    client: SyncthingClient,
    cache: CacheDb,
    api_tx: tokio::sync::mpsc::UnboundedSender<services::api::ApiRequest>,
    api_rx: tokio::sync::mpsc::UnboundedReceiver<services::api::ApiResponse>,
    invalidation_rx: tokio::sync::mpsc::UnboundedReceiver<services::events::CacheInvalidation>,
    event_id_rx: tokio::sync::mpsc::UnboundedReceiver<u64>,
    icon_renderer: IconRenderer,
    image_picker: Option<ratatui_image::picker::Picker>,
    image_update_tx: tokio::sync::mpsc::UnboundedSender<(String, ImagePreviewState)>,
    image_update_rx: tokio::sync::mpsc::UnboundedReceiver<(String, ImagePreviewState)>,

    path_map: HashMap<String, String>,
    open_command: Option<String>,
    clipboard_command: Option<String>,
    /// SSH and desktop-session facts read at startup, for where `o` opens files
    open_env: logic::open::OpenEnv,
    /// Text files open in the editor on the desktop too
    open_text_in_editor: bool,
    /// Editor `o` runs inside stui's window, before argument splitting; None when no
    /// `editor`, $VISUAL or $EDITOR is set
    editor_command: Option<String>,
    /// SIGINT/SIGQUIT forwarded by `app::signals::forward_quit_signals`
    signal_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
    base_url: String,

    last_status_update: Instant,
    last_system_status_update: Instant,
    last_connection_stats_fetch: Instant,
    last_directory_update: Instant,
    /// Cached child states per (folder, directory prefix) for `update_directory_states`'s
    /// visited-directory aggregate, with when they were read (None: not all children known)
    dir_child_states: DirChildStates,
    /// Folder whose preview still needs `ensure_need_index`, run once input goes idle
    pending_preview_need: Option<String>,
    /// `terminal_title` from the config
    terminal_title_enabled: bool,
    /// Last title written to the terminal
    last_terminal_title: Option<String>,
    /// Undelete batches per folder
    undelete_jobs: HashMap<String, app::ignore::UndeleteJob>,
    undelete_tx: tokio::sync::mpsc::UnboundedSender<app::ignore::UndeleteDone>,
    undelete_rx: tokio::sync::mpsc::UnboundedReceiver<app::ignore::UndeleteDone>,
    last_db_flush: Instant,
    last_reconnect_attempt: Instant,
    reconnect_delay: Duration,

    pending_sync_state_writes: Vec<(String, String, SyncState, u64)>,

    /// Maps file paths to their image preview states
    image_state_map: std::collections::HashMap<String, ImagePreviewState>,
}

impl App {
    /// Invalidate all folder-related caches when folder content changes
    ///
    /// This is called by both File and Directory cache invalidation events
    /// to ensure consistent cache cleanup for any folder mutation.
    fn invalidate_folder_caches(&mut self, folder_id: &str) {
        self.invalidate_dir_child_states(folder_id, None);

        // Invalidate folder status
        let _ = self.cache.invalidate_folder_status(folder_id);

        self.note_need_list_changed(folder_id);

        // Invalidate local changed cache
        let _ = self.cache.invalidate_local_changed(folder_id);

        // Request fresh folder status
        let _ = self
            .api_tx
            .send(services::api::ApiRequest::GetFolderStatus {
                folder_id: folder_id.to_string(),
                requested_at: std::time::Instant::now(),
            });
    }

    pub fn get_local_state_summary(&self) -> (u64, u64, u64) {
        logic::folder::calculate_local_state_summary(&self.model.syncthing.folder_statuses)
    }

    /// Refresh device count by querying connections API
    async fn refresh_device_count(&mut self) {
        match self.client.get_system_connections().await {
            Ok(connections) => {
                // Count connected devices (exclude self, filter by connected status)
                let my_device_id = self
                    .model
                    .syncthing
                    .system_status
                    .as_ref()
                    .map(|s| s.my_id.as_str());

                let connected_count = connections
                    .connections
                    .iter()
                    .filter(|(device_id, conn)| {
                        conn.connected && Some(device_id.as_str()) != my_device_id
                    })
                    .count();

                self.model.syncthing.connected_device_count = Some(connected_count);

                log_debug(&format!(
                    "Device count refreshed: {} connected",
                    connected_count
                ));
            }
            Err(e) => {
                log_debug(&format!("Failed to refresh device count: {}", e));
            }
        }
    }

    /// Flush pending database writes in a single transaction
    fn flush_pending_db_writes(&mut self) {
        if self.pending_sync_state_writes.is_empty() {
            return;
        }

        let written: Vec<(String, String)> = self
            .pending_sync_state_writes
            .iter()
            .map(|(folder, path, _, _)| (folder.clone(), path.clone()))
            .collect();
        for (folder, path) in &written {
            self.invalidate_dir_child_states(folder, Some(path));
        }

        const ABSOLUTE_MAX_BATCH: usize = 100;

        if self.pending_sync_state_writes.len() > ABSOLUTE_MAX_BATCH {
            log_debug(&format!(
                "Warning: Large batch size {}, flushing in chunks",
                self.pending_sync_state_writes.len()
            ));

            // Flush in chunks if extremely large
            for chunk in self.pending_sync_state_writes.chunks(ABSOLUTE_MAX_BATCH) {
                if let Err(e) = self.cache.save_sync_states_batch(chunk) {
                    log_debug(&format!("Failed to flush sync state chunk: {}", e));
                }
            }
            self.pending_sync_state_writes.clear();
        } else {
            // Normal flush path
            if let Err(e) = self
                .cache
                .save_sync_states_batch(&self.pending_sync_state_writes)
            {
                log_debug(&format!("Failed to flush sync state batch: {}", e));
            }
            self.pending_sync_state_writes.clear();
        }

        self.last_db_flush = Instant::now();
    }

    /// Check if we should flush pending writes based on batch size or time
    fn should_flush_db(&self) -> bool {
        logic::performance::should_flush_batch(
            self.pending_sync_state_writes.len(),
            self.last_db_flush.elapsed(),
        )
    }

    async fn new(config: Config, config_path: String) -> Result<Self> {
        let client = SyncthingClient::new(config.base_url.clone(), config.api_key.clone());
        let cache = CacheDb::new()?;

        // Try to fetch folders from API, fall back to cache on error
        let (folders, initial_connection_state) = match client.get_folders().await {
            Ok(folders) => {
                let _ = cache.save_folders(&folders);
                (folders, model::syncthing::ConnectionState::Connected)
            }
            Err(e) => {
                log_debug(&format!("Failed to fetch folders from API: {}", e));
                let cached_folders = cache.get_all_folders().unwrap_or_else(|cache_err| {
                    log_debug(&format!("Failed to load folders from cache: {}", cache_err));
                    vec![]
                });

                if cached_folders.is_empty() {
                    (
                        vec![],
                        model::syncthing::ConnectionState::Disconnected {
                            error_type: logic::errors::classify_error(&e),
                            message: logic::errors::format_error_message(&e),
                        },
                    )
                } else {
                    log_debug(&format!(
                        "Using {} cached folders, will auto-retry",
                        cached_folders.len()
                    ));
                    (
                        cached_folders,
                        model::syncthing::ConnectionState::Connecting {
                            attempt: 1,
                            last_error: Some(e.to_string()),
                            next_retry_secs: 5,
                        },
                    )
                }
            }
        };

        let devices = client.get_devices().await.unwrap_or_default();

        // Spawn API service worker
        let (api_tx, api_rx) = services::api::spawn_api_service(client.clone());

        // Get last event ID from cache
        let last_event_id = cache.get_last_event_id().unwrap_or(0);

        // Create channels for event listener
        let (invalidation_tx, invalidation_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_id_tx, event_id_rx) = tokio::sync::mpsc::unbounded_channel();

        // Create channel for image updates
        let (image_update_tx, image_update_rx) = tokio::sync::mpsc::unbounded_channel();
        let (undelete_tx, undelete_rx) = tokio::sync::mpsc::unbounded_channel();

        // Spawn event listener
        services::events::spawn_event_listener(
            config.base_url.clone(),
            config.api_key.clone(),
            last_event_id,
            invalidation_tx,
            event_id_tx,
        );

        // Parse icon mode from config
        let icon_mode = match config.icon_mode.to_lowercase().as_str() {
            "emoji" => IconMode::Emoji,
            "nerdfont" | "nerd" | "nf" => IconMode::NerdFont,
            _ => IconMode::NerdFont, // Default to nerd font
        };
        let icon_renderer = IconRenderer::new(icon_mode, IconTheme::default());

        // Initialize image preview protocol picker
        let (image_picker, image_font_size) = if config.image_preview_enabled {
            let setting = config.image_protocol.to_lowercase();
            let env = |name: &str| std::env::var(name).ok();
            let asks = matches!(setting.as_str(), "auto" | "iterm2");
            // Asked before ratatui-image's query: its reader thread restores the terminal mode
            // only after that query returns. The name is asked in-band, so it arrives over SSH.
            let terminal = if asks {
                let reply = terminal_query::ask("\x1b[>q\x1b[c", terminal_query::ANSWER_TIMEOUT);
                let text = logic::platform::xtversion_text(&reply);
                log_debug(&format!("Image preview: terminal says {:?}", text));
                text.as_deref().map(logic::platform::terminal_name)
            } else {
                None
            };
            let iterm2_cell = if asks && logic::platform::is_iterm2(terminal, env) {
                let reply = terminal_query::ask(
                    "\x1b]1337;ReportCellSize\x07\x1b[c",
                    terminal_query::ANSWER_TIMEOUT,
                );
                let cell = logic::platform::iterm2_cell_pixels(&reply);
                log_debug(&format!("Image preview: iTerm2 cell {:?}", cell));
                cell
            } else {
                None
            };

            // Get picker with terminal dimensions
            let mut picker = match ratatui_image::picker::Picker::from_query_stdio() {
                Ok(p) => p,
                Err(e) => {
                    log_debug(&format!("Image preview: Failed to detect terminal: {}", e));
                    ratatui_image::picker::Picker::halfblocks()
                }
            };

            // Apply protocol from config
            match setting.as_str() {
                "auto" => {
                    if let Some(proto) =
                        logic::platform::auto_protocol(picker.protocol_type(), terminal, env)
                    {
                        picker.set_protocol_type(proto);
                        log_debug(&format!(
                            "Image preview: Using {:?} protocol for {:?}",
                            proto, terminal
                        ));
                    } else {
                        log_debug(&format!(
                            "Image preview: Auto-detected {:?}",
                            picker.protocol_type()
                        ));
                    }
                }
                "iterm2" => {
                    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Iterm2);
                    log_debug("Image preview: Using iTerm2 protocol");
                }
                "kitty" => {
                    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
                    log_debug("Image preview: Using Kitty protocol");
                }
                "sixel" => {
                    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Sixel);
                    log_debug("Image preview: Using Sixel protocol");
                }
                "halfblocks" => {
                    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
                    log_debug("Image preview: Using Halfblocks protocol");
                }
                unknown => {
                    // Protocol already auto-detected, just log the warning
                    log_debug(&format!(
                        "Image preview: Unknown protocol '{}', using auto-detect",
                        unknown
                    ));
                }
            }

            if picker.protocol_type() == ratatui_image::picker::ProtocolType::Iterm2
                && let Some((width, height)) = iterm2_cell
            {
                #[allow(deprecated)]
                let mut sized = ratatui_image::picker::Picker::from_fontsize(
                    ratatui_image::FontSize::new(width, height),
                );
                sized.set_protocol_type(ratatui_image::picker::ProtocolType::Iterm2);
                picker = sized;
            }

            // Store font size for centering calculations
            let font_size = picker.font_size();
            let font_size = (font_size.width, font_size.height);
            log_debug(&format!("Image font size: {}x{}", font_size.0, font_size.1));

            (Some(picker), Some(font_size))
        } else {
            log_debug("Image preview disabled in config");
            (None, None)
        };

        // Initialize pure Model with appropriate defaults
        let mut model = model::Model::new(config.vim_mode);
        model.ui.display_mode = DisplayMode::TimestampAndSize; // Start with most info
        model.ui.sort_mode = SortMode::Alphabetical;
        model.set_folders(folders.clone());
        model.syncthing.devices = devices;
        model.syncthing.connection_state = initial_connection_state.clone();
        model.ui.config_path = config_path;
        model.ui.image_font_size = image_font_size;

        // Show setup help if no folders and disconnected
        if folders.is_empty()
            && matches!(
                initial_connection_state,
                model::syncthing::ConnectionState::Disconnected { .. }
            )
        {
            model.ui.show_setup_help = true;
        }

        let open_env = logic::open::open_env(
            |name| std::env::var(name).ok(),
            !cfg!(windows) && !cfg!(target_os = "macos"),
        );
        let editor_command = logic::open::editor_command(
            config.editor.as_deref(),
            std::env::var("VISUAL").ok().as_deref(),
            std::env::var("EDITOR").ok().as_deref(),
        );

        let (signal_tx, signal_rx) = tokio::sync::mpsc::unbounded_channel();
        #[cfg(unix)]
        app::signals::forward_quit_signals(signal_tx);
        #[cfg(not(unix))]
        drop(signal_tx);

        let mut app = App {
            model,
            client,
            cache,
            api_tx,
            api_rx,
            invalidation_rx,
            event_id_rx,
            icon_renderer,
            image_picker,
            image_update_tx,
            image_update_rx,
            path_map: config.path_map,
            open_command: config.open_command,
            clipboard_command: config.clipboard_command,
            open_env,
            open_text_in_editor: config.open_text_in_editor,
            editor_command,
            signal_rx,
            base_url: config.base_url,
            last_status_update: Instant::now(),
            last_system_status_update: Instant::now(),
            last_connection_stats_fetch: Instant::now(),
            last_directory_update: Instant::now(),
            dir_child_states: HashMap::new(),
            pending_preview_need: None,
            terminal_title_enabled: config.terminal_title,
            last_terminal_title: None,
            undelete_jobs: HashMap::new(),
            undelete_tx,
            undelete_rx,
            last_db_flush: Instant::now(),
            last_reconnect_attempt: Instant::now(),
            reconnect_delay: Duration::from_secs(5), // Start with 5s
            pending_sync_state_writes: Vec::new(),
            image_state_map: HashMap::new(),
        };

        // Load folder statuses first (needed for cache validation)
        app.load_folder_statuses().await;

        // Load cached device name (if available) to avoid "Unknown" flash
        if let Ok(Some(cached_name)) = app.cache.get_device_name() {
            app.model.syncthing.device_name = Some(cached_name);
        }

        // Initialize system status and connection stats
        if let Ok(device_name) = app.client.get_device_name().await {
            app.model.syncthing.device_name = Some(device_name.clone());
            // Cache device name for next startup
            let _ = app.cache.save_device_name(&device_name);
        }

        if let Ok(sys_status) = app.client.get_system_status().await {
            app.model.syncthing.system_status = Some(sys_status);
        }

        if let Ok(version) = app.client.get_version().await {
            app.model.syncthing.version = Some(version);
        }

        app.remove_leftover_undelete_patterns().await;

        if let Ok(conn_stats) = app.client.get_connection_stats().await {
            app.model.syncthing.last_connection_stats = Some((conn_stats.clone(), Instant::now()));
            app.model.syncthing.connection_stats = Some(conn_stats);
        }

        // Pre-populate last folder updates from /rest/stats/folder for instant display
        // This matches what Syncthing web GUI shows and is more reliable than event parsing
        match app.client.get_folder_stats().await {
            Ok(folder_updates) => {
                log_debug(&format!(
                    "Pre-populated {} folder updates from stats API",
                    folder_updates.len()
                ));
                for (folder_id, (timestamp, filename)) in &folder_updates {
                    log_debug(&format!(
                        "  Folder {}: {} (timestamp: {:?})",
                        folder_id, filename, timestamp
                    ));
                }
                app.model.syncthing.last_folder_updates = folder_updates;
            }
            Err(e) => {
                log_debug(&format!("Failed to fetch folder stats: {}", e));
            }
        }

        if !app.model.syncthing.folders.is_empty() {
            app.model.navigation.folders_state_selection = Some(0);
            // Try to load root level, but don't fail initialization if it errors (e.g., Syncthing down)
            let _ = app.load_root_level(true).await; // Preview mode - focus stays on folders
        }

        Ok(app)
    }

    async fn load_folder_statuses(&mut self) {
        let mut served_from_cache: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut folders_to_refresh: Vec<String> = Vec::new();
        let mut fresh_statuses: Vec<(String, Option<String>, api::FolderStatus)> = Vec::new();
        for folder in &self.model.syncthing.folders {
            // Try cache first - use it without validation on initial load
            if !self.model.syncthing.statuses_loaded
                && let Ok(Some(cached_status)) = self.cache.get_folder_status(&folder.id)
            {
                self.model
                    .syncthing
                    .folder_statuses
                    .insert(folder.id.clone(), cached_status);
                served_from_cache.insert(folder.id.clone());
                continue;
            }

            // Cache miss or this is a refresh - fetch from API
            if let Ok(status) = self.client.get_folder_status(&folder.id).await {
                let sequence = status.sequence;

                // Check if sequence changed from last known value
                if let Some(&last_seq) = self.model.performance.last_known_sequences.get(&folder.id)
                    && last_seq != sequence
                {
                    // Sequence changed: re-browse open levels, keeping their states until fresh
                    // FileInfo arrives
                    folders_to_refresh.push(folder.id.clone());
                }

                // Update last known sequence
                self.model
                    .performance
                    .last_known_sequences
                    .insert(folder.id.clone(), sequence);

                // Save fresh status and use it
                let _ = self.cache.save_folder_status(&folder.id, &status, sequence);
                let prev_state = self
                    .model
                    .syncthing
                    .folder_statuses
                    .get(&folder.id)
                    .map(|s| s.state.clone());
                fresh_statuses.push((folder.id.clone(), prev_state, status.clone()));
                self.model
                    .syncthing
                    .folder_statuses
                    .insert(folder.id.clone(), status);
            }
        }
        // These bypass FolderStatusResult, so schedule their need index here
        for (folder_id, prev_state, status) in &fresh_statuses {
            self.schedule_need_index(folder_id, prev_state.as_deref(), status);
        }
        for folder_id in &folders_to_refresh {
            self.invalidate_dir_child_states(folder_id, None);
            self.invalidate_and_refresh_folder(folder_id);
        }
        // Cached statuses may be stale (e.g. cached mid-sync), so confirm them without blocking
        for folder_id in logic::folder::folders_needing_refresh_after_cache_load(
            &self.model.syncthing.folders,
            &served_from_cache,
        ) {
            let _ = self
                .api_tx
                .send(services::api::ApiRequest::GetFolderStatus {
                    folder_id,
                    requested_at: std::time::Instant::now(),
                });
        }
        self.model.syncthing.statuses_loaded = true;
        self.last_status_update = Instant::now();
    }

    fn refresh_folder_statuses_nonblocking(&mut self) {
        // Non-blocking version for background polling
        // Sends status requests via API service
        if self.model.syncthing.folders.is_empty() {
            // No folders - send SystemStatus as a connection probe
            let _ = self.api_tx.send(services::api::ApiRequest::GetSystemStatus);
        } else {
            for folder in &self.model.syncthing.folders {
                let _ = self
                    .api_tx
                    .send(services::api::ApiRequest::GetFolderStatus {
                        folder_id: folder.id.clone(),
                        requested_at: std::time::Instant::now(),
                    });
            }
        }
    }

    /// Handle API responses from background worker
    /// Delegated to handlers::api module
    fn handle_api_response(&mut self, response: services::api::ApiResponse) {
        handlers::handle_api_response(self, response);
    }

    /// Handle cache invalidation messages from event listener
    /// Delegated to handlers::events module
    fn handle_cache_invalidation(&mut self, invalidation: services::events::CacheInvalidation) {
        handlers::handle_cache_invalidation(self, invalidation);
    }

    /// Merge local-only files from receive-only folders into browse items
    /// Returns the names of merged local items so we can mark their sync state
    async fn merge_local_only_files(
        &self,
        folder_id: &str,
        items: &mut Vec<BrowseItem>,
        prefix: Option<&str>,
    ) -> Vec<String> {
        let mut local_item_names = Vec::new();

        // Check if folder has local changes
        let has_local_changes =
            logic::folder::has_local_changes(self.model.syncthing.folder_statuses.get(folder_id));

        if !has_local_changes {
            return local_item_names;
        }

        // Fetch local-only items for this directory
        if let Ok(local_items) = self.client.get_local_changed_items(folder_id, prefix).await {
            // Add local-only items that aren't already in the browse results
            for local_item in local_items {
                if !items.iter().any(|i| i.name == local_item.name) {
                    local_item_names.push(local_item.name.clone());
                    items.push(local_item);
                }
            }
        }

        local_item_names
    }

    /// States for a level being opened: cached states plus states derived from the need index,
    /// and the directories' own (cached) states for `BreadcrumbLevel::direct_states`
    fn load_sync_states_from_cache(
        &self,
        folder_id: &str,
        items: &[BrowseItem],
        prefix: Option<&str>,
    ) -> (HashMap<String, SyncState>, HashMap<String, SyncState>) {
        let mut sync_states = self.cached_sync_states(folder_id, items, prefix);
        let direct = logic::sync_states::directory_states(items, &sync_states);
        logic::sync_states::apply_derived_states(
            items,
            prefix,
            &mut sync_states,
            &direct,
            &app::sync_states::derive_context(&self.model.syncthing, folder_id),
        );
        (sync_states, direct)
    }

    fn cached_sync_states(
        &self,
        folder_id: &str,
        items: &[BrowseItem],
        prefix: Option<&str>,
    ) -> HashMap<String, SyncState> {
        let mut sync_states = HashMap::new();

        for item in items {
            let file_path = logic::sync_states::breadcrumb_item_path(prefix, &item.name);

            // A pending change's display outranks whatever the cache last stored
            if self.model.pending.get(folder_id, &file_path).is_some() {
                continue;
            }

            // Load from cache without validation (will be validated on next fetch if needed)
            if let Ok(Some(state)) = self.cache.get_sync_state_unvalidated(folder_id, &file_path) {
                sync_states.insert(item.name.clone(), state);
            }
        }

        sync_states
    }

    /// Refresh current breadcrumb without search filter (restore original items)
    async fn refresh_current_breadcrumb(&mut self) -> Result<()> {
        if self.model.navigation.focus_level == 0 {
            return Ok(());
        }

        let level_idx = self.model.navigation.focus_level - 1;
        if let Some(level) = self.model.navigation.breadcrumb_trail.get(level_idx) {
            let folder_id = level.folder_id.clone();
            let prefix = level.prefix.clone();

            // Re-fetch from API (will go through cache)
            let _ = self.api_tx.send(services::api::ApiRequest::BrowseFolder {
                folder_id,
                prefix,
                priority: services::api::Priority::High,
                requested_at: std::time::Instant::now(),
            });
        }

        Ok(())
    }

    /// Refresh all breadcrumb levels (used when clearing search)
    async fn refresh_all_breadcrumbs(&mut self) -> Result<()> {
        // Refresh each level in the breadcrumb trail
        for level in &self.model.navigation.breadcrumb_trail {
            let folder_id = level.folder_id.clone();
            let prefix = level.prefix.clone();

            // Re-fetch from API (will go through cache)
            let _ = self.api_tx.send(services::api::ApiRequest::BrowseFolder {
                folder_id,
                prefix,
                priority: services::api::Priority::High,
                requested_at: std::time::Instant::now(),
            });
        }

        Ok(())
    }

    /// Handle keyboard input
    /// Delegated to handlers::keyboard module
    async fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        handlers::handle_key(self, key).await
    }
}

/// Determine the config file path with fallback logic
fn get_config_path(cli_path: Option<String>) -> Result<std::path::PathBuf> {
    use std::path::PathBuf;

    // If CLI argument provided, use it
    if let Some(path) = cli_path {
        let p = PathBuf::from(&path);
        if p.exists() {
            return Ok(p);
        } else {
            anyhow::bail!("Config file not found at specified path: {}", path);
        }
    }

    // Try ~/.config/stui/config.yaml
    if let Some(config_dir) = dirs::config_dir() {
        let stui_dir = config_dir.join("stui");
        let config_path = stui_dir.join("config.yaml");

        if config_path.exists() {
            return Ok(config_path);
        }
    }

    // Fallback to ./config.yaml
    let local_config = PathBuf::from("config.yaml");
    if local_config.exists() {
        return Ok(local_config);
    }

    // No config found, provide helpful error
    let expected_path = if let Some(config_dir) = dirs::config_dir() {
        config_dir
            .join("stui")
            .join("config.yaml")
            .display()
            .to_string()
    } else {
        "~/.config/stui/config.yaml".to_string()
    };

    anyhow::bail!(
        "Config file not found. Expected locations:\n\
         1. {} (preferred)\n\
         2. ./config.yaml (fallback)\n\
         \n\
         Use --config <path> to specify a custom location.",
        expected_path
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    // Parse command-line arguments
    let args = Args::parse();

    // Set debug mode
    DEBUG_MODE.store(args.debug, Ordering::Relaxed);

    if args.debug {
        log_debug("Debug mode enabled");
    }

    // Determine config file path
    let config_path = get_config_path(args.config)?;
    let config_path_str = config_path.display().to_string();

    if args.debug {
        log_debug(&format!("Loading config from: {:?}", config_path));
    }

    // Load configuration
    let config_str = fs::read_to_string(&config_path)?;
    let mut config = Config::from_yaml(&config_str)?;

    // Override config with CLI flags
    if args.vim {
        config.vim_mode = true;
    }

    // Initialize app
    let mut app = App::new(config, config_path_str).await?;

    // Load initial device count
    app.refresh_device_count().await;

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let title_enabled = app.terminal_title_enabled;
    if title_enabled {
        // Save the current title on the terminal's title stack; terminals without one ignore it
        write!(stdout, "\x1b[22;0t")?;
        stdout.flush()?;
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Run app with error handler
    let result = run_app(&mut terminal, &mut app).await;

    // Cleanup terminal
    disable_raw_mode()?;
    if title_enabled {
        // Restore the title saved at startup
        write!(terminal.backend_mut(), "\x1b[23;0t")?;
    }
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    // Return result after cleanup
    result
}

/// Carries out the terminal work handlers queued since the last frame
/// Returns whether a program ran in the terminal
fn run_terminal_requests<B: ratatui::backend::Backend + std::io::Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
) -> Result<bool>
where
    B::Error: Send + Sync + 'static,
{
    let mut ran_program = false;
    for request in std::mem::take(&mut app.model.ui.terminal_requests) {
        match request {
            model::TerminalRequest::Copy(text) => {
                let backend = terminal.backend_mut();
                backend.write_all(logic::clipboard::osc52_sequence(&text).as_bytes())?;
                std::io::Write::flush(backend)?;
            }
            model::TerminalRequest::RunInTerminal { program, args } => {
                disable_raw_mode()?;
                execute!(
                    terminal.backend_mut(),
                    LeaveAlternateScreen,
                    crossterm::cursor::Show
                )?;
                let result = tokio::task::block_in_place(|| {
                    std::process::Command::new(&program).args(&args).status()
                });
                // Restored whatever the program did, including failing to start
                execute!(terminal.backend_mut(), EnterAlternateScreen)?;
                enable_raw_mode()?;
                terminal.clear()?;
                log_debug(&format!(
                    "RunInTerminal: {} {:?} -> {:?}",
                    program, args, result
                ));
                app.discard_signals();
                handlers::terminal::handle_run_result(app, &program, result);
                ran_program = true;
            }
        }
    }
    Ok(ran_program)
}

async fn run_app<B: ratatui::backend::Backend + std::io::Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
) -> Result<()>
where
    B::Error: Send + Sync + 'static,
{
    let mut last_stats_update = Instant::now();

    loop {
        if run_terminal_requests(terminal, app)? {
            // The program may have edited the previewed file
            app.reload_preview().await;
        }
        if app.quit_requested_by_signal() {
            app.model.ui.should_quit = true;
        }

        // Clear terminal to remove sixel graphics if needed (brief flash but necessary)
        if app.model.ui.sixel_cleanup_frames > 0 {
            terminal.clear()?;
            app.model.ui.sixel_cleanup_frames = 0;
        }

        // Always render (Elm Architecture approach)
        terminal.draw(|f| {
            ui::render(f, app);
        })?;

        let title = logic::ui::terminal_title(&app.model);
        if let Some(title) = logic::ui::title_to_send(
            app.terminal_title_enabled,
            app.last_terminal_title.as_deref(),
            &title,
        ) {
            let _ = execute!(io::stdout(), crossterm::terminal::SetTitle(&title));
            app.last_terminal_title = Some(title);
        }

        // Auto-dismiss toast after 1.5 seconds
        if app.model.ui.should_dismiss_toast() {
            app.model.ui.dismiss_toast();
        }

        if app.model.ui.should_quit {
            // Flush any pending writes before quitting
            app.flush_pending_db_writes();
            break;
        }

        // Process API responses (non-blocking)
        while let Ok(response) = app.api_rx.try_recv() {
            app.handle_api_response(response);
        }

        // Flush if batch is ready
        if app.should_flush_db() {
            app.flush_pending_db_writes();
        }

        // Process cache invalidation messages from event listener (non-blocking)
        // Throttle to max 50 events per frame to prevent UI freezing during bulk syncs
        let mut events_processed = 0;
        const MAX_EVENTS_PER_FRAME: usize = 50;

        while let Ok(invalidation) = app.invalidation_rx.try_recv() {
            app.handle_cache_invalidation(invalidation);
            events_processed += 1;

            if events_processed >= MAX_EVENTS_PER_FRAME {
                // Stop processing events this frame, continue next frame
                // This keeps UI responsive during event floods (hundreds of ItemStarted/ItemFinished)
                break;
            }
        }

        // Process event ID updates from event listener (non-blocking)
        while let Ok(event_id) = app.event_id_rx.try_recv() {
            // Persist event ID to cache periodically
            let _ = app.cache.save_last_event_id(event_id);
        }

        while let Ok(done) = app.undelete_rx.try_recv() {
            handlers::undelete::handle_undelete_done(app, done);
        }

        // Process image updates from background loading tasks (non-blocking)
        while let Ok((image_key, image_state)) = app.image_update_rx.try_recv() {
            // Store image state in runtime map (ImagePreviewState is not Clone, so kept separate from Model)
            app.image_state_map.insert(image_key.clone(), image_state);

            // Update popup if it's still showing the same file and version
            if let Some(ref mut popup_state) = app.model.ui.file_info_popup
                && popup_state.image_key() == image_key
            {
                log_debug(&format!("Updating image state for {}", image_key));

                // Update file_content based on image state
                if let Some(img_state) = app.image_state_map.get(&image_key) {
                    match img_state {
                        ImagePreviewState::Ready { .. } => {
                            popup_state.file_content =
                                Ok("[Image preview - see right panel]".to_string());
                        }
                        ImagePreviewState::Failed { .. } => {
                            popup_state.file_content = Err("Image preview unavailable".to_string());
                        }
                        _ => {}
                    }
                    popup_state.rendered_rows = None;
                }
            }
        }

        // NOTE: Removed periodic status polling - we now rely on events for cache invalidation
        // Status updates now only happen:
        // 1. On app startup (initial load)
        // 2. After user-initiated rescan (to get updated sequence)

        // Background reconnection: Attempt to reconnect when disconnected or connecting
        // Uses exponential backoff: 5s -> 10s -> 20s -> 40s -> 60s (capped)
        if matches!(
            app.model.syncthing.connection_state,
            model::syncthing::ConnectionState::Disconnected { .. }
                | model::syncthing::ConnectionState::Connecting { .. }
        ) {
            if app.last_reconnect_attempt.elapsed() >= app.reconnect_delay {
                crate::log_debug(&format!(
                    "DEBUG [Background Reconnection]: Attempting to reconnect (delay: {:?})...",
                    app.reconnect_delay
                ));

                // Calculate next delay BEFORE updating state (so UI shows correct next retry time)
                let next_delay = std::cmp::min(app.reconnect_delay * 2, Duration::from_secs(60));

                // Update state to show we're attempting
                if let model::syncthing::ConnectionState::Disconnected { message, .. } =
                    &app.model.syncthing.connection_state
                {
                    app.model.syncthing.connection_state =
                        model::syncthing::ConnectionState::Connecting {
                            attempt: 1,
                            last_error: Some(message.clone()),
                            next_retry_secs: next_delay.as_secs(),
                        };
                } else if let model::syncthing::ConnectionState::Connecting {
                    attempt,
                    last_error,
                    ..
                } = &app.model.syncthing.connection_state
                {
                    let new_attempt = attempt + 1;
                    app.model.syncthing.connection_state =
                        model::syncthing::ConnectionState::Connecting {
                            attempt: new_attempt,
                            last_error: last_error.clone(),
                            next_retry_secs: next_delay.as_secs(),
                        };
                }

                // Try to refresh folder statuses to test connection
                app.refresh_folder_statuses_nonblocking();
                app.last_reconnect_attempt = Instant::now();

                // Update reconnect delay for next attempt
                app.reconnect_delay = next_delay;
            }
        } else {
            // Connected - reset reconnect delay for next disconnection
            app.reconnect_delay = Duration::from_secs(5);
        }

        // Check if we need to fetch folders after reconnection
        if app.model.ui.needs_folder_refresh {
            app.model.ui.needs_folder_refresh = false;
            if let Ok(version) = app.client.get_version().await {
                app.model.syncthing.version = Some(version);
            }
            match app.client.get_folders().await {
                Ok(folders) => {
                    let _ = app.cache.save_folders(&folders);
                    app.model.set_folders(folders);

                    // If we now have folders, load their statuses and select first one
                    if !app.model.syncthing.folders.is_empty() {
                        app.model.navigation.folders_state_selection = Some(0);
                        app.load_folder_statuses().await;
                        let _ = app.load_root_level(true).await;
                        app.model.ui.show_setup_help = false;
                    } else {
                        log_debug("WARNING: Fetched 0 folders after reconnection");
                    }
                }
                Err(e) => {
                    log_debug(&format!(
                        "Failed to fetch folders after reconnection: {}",
                        e
                    ));
                }
            }
        }

        app.refresh_folder_config().await;
        app.poll_system_log();
        app.poll_folder_versions(std::time::Instant::now());
        app.load_pending_preview_entry().await;
        app.load_pending_preview_details().await;

        // Refresh device/system status periodically (less frequently than folder stats)
        // System status every 30 seconds, connection stats every 2-3 seconds
        if app.last_system_status_update.elapsed() >= std::time::Duration::from_secs(30) {
            let _ = app.api_tx.send(services::api::ApiRequest::GetSystemStatus);
            app.refresh_device_count().await;
            app.last_system_status_update = Instant::now();
        }

        if app.last_connection_stats_fetch.elapsed() >= std::time::Duration::from_millis(5000) {
            let _ = app
                .api_tx
                .send(services::api::ApiRequest::GetConnectionStats);
            app.last_connection_stats_fetch = Instant::now();
        }

        // Poll folders in transient states (scanning, syncing, cleaning, ...)
        // These states don't generate file change events, so we need periodic polling
        // Check every 2 seconds to catch state transitions
        if app.last_status_update.elapsed() >= std::time::Duration::from_millis(2000) {
            for (folder_id, status) in &app.model.syncthing.folder_statuses {
                if logic::folder::is_transient_state(&status.state) {
                    crate::log_debug(&format!(
                        "DEBUG [Transient State Poll]: Polling folder '{}' in state '{}'",
                        folder_id, status.state
                    ));
                    let _ = app.api_tx.send(services::api::ApiRequest::GetFolderStatus {
                        folder_id: folder_id.clone(),
                        requested_at: std::time::Instant::now(),
                    });
                }
            }
            app.tick_need_walks();
            app.last_status_update = Instant::now();
        }

        // Update UI periodically for live stats (uptime, transfer rates)
        if last_stats_update.elapsed() >= std::time::Duration::from_secs(1) {
            last_stats_update = Instant::now();
        }

        // Only run prefetch operations when user has been idle for 300ms
        // This prevents blocking keyboard input and reduces CPU usage
        let idle_time = app.model.performance.last_user_action.elapsed();
        if idle_time >= std::time::Duration::from_millis(300) {
            app.expire_pending(Instant::now());

            // Flush pending writes before idle operations
            app.flush_pending_db_writes();

            // HIGHEST PRIORITY: If hovering over a directory, recursively discover all subdirectories
            // and fetch their states (non-blocking, uses cache only)
            app.prefetch_hovered_subdirectories(10, 15);

            // Fetch directory metadata states for visible directories in current level
            app.fetch_directory_states(10);

            // Fetch selected item specifically (high priority for user interaction)
            app.fetch_selected_item_sync_state();

            // LOWEST PRIORITY: Batch fetch file sync states for visible files
            app.batch_fetch_visible_sync_states(5);

            // If search is active and we haven't updated recently, do a final update
            // This ensures results appear after prefetch completes
            if !app.model.ui.search_query.is_empty()
                && app.model.ui.search_query.len() >= 2
                && app
                    .model
                    .performance
                    .last_search_filter_update
                    .elapsed()
                    .as_millis()
                    >= 300
            {
                app.model.performance.last_search_filter_update = std::time::Instant::now();
                app.apply_search_filter();
            }

            app.ensure_preview_need_index_if_idle();
            app.tick_directory_states();
        }

        // Increased poll timeout from 100ms to 250ms to reduce CPU usage when idle
        if event::poll(std::time::Duration::from_millis(250))?
            && let Event::Key(key) = event::read()?
        {
            // Flush before processing user input to ensure consistency
            app.flush_pending_db_writes();
            app.handle_key(key).await?;
        }
    }

    Ok(())
}
