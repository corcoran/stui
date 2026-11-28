use crate::api::{Folder, FolderStatus, SyncState};
use crate::logic::display::ItemDisplay;
use crate::logic::need_paging::NeedPagingProgress;
use crate::ui::icons::{FolderState, IconRenderer};
use crate::utils;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use std::collections::HashMap;

/// Represents the content for a status bar with left and right sections
struct StatusContent {
    left: String,
    right: String,
}

impl StatusContent {
    /// Format status content into a single line with padding
    fn format(&self, area: Rect) -> String {
        use unicode_width::UnicodeWidthStr;

        let total_width = area.width.saturating_sub(2) as usize; // Subtract borders
        let left_width = self.left.width();
        let right_width = self.right.width();
        let separator = " │ ";
        let separator_width = separator.width();

        let padding = total_width.saturating_sub(left_width + right_width + separator_width);

        format!(
            "{}{}{}{}",
            self.left,
            " ".repeat(padding),
            separator,
            self.right
        )
    }
}

/// Status bar label for a file or directory
fn item_display_label(display: ItemDisplay) -> &'static str {
    match display {
        ItemDisplay::State(state) => map_sync_state_label(state),
        ItemDisplay::Ignored { .. } => map_sync_state_label(SyncState::Ignored),
        ItemDisplay::LocallyDeleted => "Deleted locally",
        ItemDisplay::VersionsOnly => "Deleted (saved versions only)",
    }
}

/// Map SyncState to user-friendly label for file/directory display
fn map_sync_state_label(sync_state: SyncState) -> &'static str {
    match sync_state {
        SyncState::Synced => "Synced",
        SyncState::OutOfSync => "Out of Sync",
        SyncState::LocalOnly => "Local Only",
        SyncState::RemoteOnly => "Remote Only",
        SyncState::Ignored => "Ignored",
        SyncState::Syncing => "Syncing",
        SyncState::Unknown => "Unknown",
    }
}

/// Map Syncthing API state to FolderState enum and user-friendly label
///
/// Special cases:
/// - When receive_only_items > 0, returns "Local Additions" (matches Syncthing web UI)
/// - When need_total_items > 0 and state is "idle", returns "Out of Sync" (matches web UI)
///
/// # Arguments
/// * `api_state` - Raw state string from Syncthing API
/// * `receive_only_items` - Number of local additions in receive-only folder
/// * `need_total_items` - Number of items that need syncing
///
/// # Returns
/// Tuple of (FolderState enum, display label)
pub fn map_folder_state(
    api_state: &str,
    receive_only_items: u64,
    need_total_items: u64,
) -> (FolderState, &'static str) {
    // Special case: Local Additions takes precedence
    if receive_only_items > 0 {
        return (FolderState::LocalOnly, "Local Additions");
    }

    // Special case: Idle but has items to sync = Out of Sync (matches web UI behavior)
    if api_state == "idle" && need_total_items > 0 {
        return (FolderState::OutOfSync, "Out of Sync");
    }

    match api_state {
        "idle" => (FolderState::Synced, "Idle"),
        "scanning" => (FolderState::Scanning, "Scanning"),
        "syncing" => (FolderState::Syncing, "Syncing"),
        "sync-preparing" => (FolderState::Syncing, "Preparing to Sync"),
        "sync-waiting" => (FolderState::Syncing, "Waiting to Sync"),
        "scan-waiting" => (FolderState::Scanning, "Waiting to Scan"),
        "clean-waiting" => (FolderState::Scanning, "Waiting to Clean"),
        "cleaning" => (FolderState::Scanning, "Cleaning Versions"),
        "starting" => (FolderState::Scanning, "Starting"),
        "outofsync" => (FolderState::OutOfSync, "Out of Sync"),
        "error" => (FolderState::Error, "Error"),
        "stopped" => (FolderState::Paused, "Stopped"),
        "paused" => (FolderState::Paused, "Paused"),
        "unshared" => (FolderState::Unknown, "Unshared"),
        _ => (FolderState::Unknown, "Unknown"), // Fallback for unknown states
    }
}

/// Build the status bar paragraph (reusable for both rendering and height calculation)
#[allow(clippy::too_many_arguments)]
pub fn build_status_paragraph(
    area: Rect,
    icon_renderer: &IconRenderer,
    focus_level: usize,
    folders: &[Folder],
    folder_statuses: &HashMap<String, FolderStatus>,
    folders_state_selected: Option<usize>,
    breadcrumb_folder_label: Option<String>,
    breadcrumb_folder_id: Option<String>,
    breadcrumb_item_count: Option<usize>,
    breadcrumb_selected_item: Option<(String, String, Option<ItemDisplay>)>,
    sort_mode: &str,
    sort_reverse: bool,
    last_load_time_ms: Option<u64>,
    cache_hit: Option<bool>,
    pending_operations_count: usize,
    out_of_sync_filter_active: bool,
    out_of_sync_filter_progress: Option<NeedPagingProgress>,
    versions_filter: Option<bool>,
    folder_activity: &HashMap<String, (String, std::time::SystemTime)>,
    last_folder_updates: &HashMap<String, (std::time::SystemTime, String)>,
    connected_device_count: Option<usize>,
) -> Paragraph<'static> {
    // Use activity status for folder view, breadcrumb status otherwise
    let status_line = if focus_level == 0 {
        let content = build_activity_status(
            icon_renderer,
            folders,
            folders_state_selected,
            folder_activity,
            last_folder_updates,
            connected_device_count,
        );
        content.format(area)
    } else {
        build_status_line(
            icon_renderer,
            focus_level,
            folders,
            folder_statuses,
            folders_state_selected,
            breadcrumb_folder_label,
            breadcrumb_folder_id,
            breadcrumb_item_count,
            breadcrumb_selected_item,
            sort_mode,
            sort_reverse,
            last_load_time_ms,
            cache_hit,
            pending_operations_count,
            out_of_sync_filter_active,
            out_of_sync_filter_progress,
            versions_filter,
        )
    };

    let status_spans = status_line_spans(&status_line);

    Paragraph::new(vec![Line::from(status_spans)])
        .block(Block::default().borders(Borders::ALL).title("Status"))
        .style(Style::default().fg(Color::Gray))
        .wrap(Wrap { trim: false })
}

/// Split a status line on " | " and color each label (before the colon); the value of
/// `Filter:` is highlighted
fn status_line_spans(status_line: &str) -> Vec<Span<'static>> {
    if status_line.is_empty() {
        return vec![Span::raw("")];
    }
    let mut spans = vec![];
    for (idx, part) in status_line.split(" | ").enumerate() {
        if idx > 0 {
            spans.push(Span::raw(" | "));
        }

        let part_trimmed = part.trim();
        if part_trimmed == "Ignored" || part_trimmed == "Ignored, not deleted!" {
            spans.push(Span::styled(
                part.to_string(),
                Style::default().fg(Color::Red),
            ));
        } else if let Some(colon_pos) = part.find(':') {
            // Split on first colon to separate label from value
            let label = &part[..=colon_pos];
            let value = &part[colon_pos + 1..];
            spans.push(Span::styled(
                label.to_string(),
                Style::default().fg(Color::Yellow),
            ));
            if label == "Filter:" {
                spans.push(Span::styled(
                    value.to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::raw(value.to_string()));
            }
        } else {
            spans.push(Span::raw(part.to_string()));
        }
    }
    spans
}

/// Build activity status content for folder view (focus_level == 0)
///
/// Shows recent file activity and connected device count
fn build_activity_status(
    icon_renderer: &IconRenderer,
    folders: &[Folder],
    folders_state_selected: Option<usize>,
    folder_activity: &HashMap<String, (String, std::time::SystemTime)>,
    last_folder_updates: &HashMap<String, (std::time::SystemTime, String)>,
    connected_device_count: Option<usize>,
) -> StatusContent {
    use crate::logic::formatting::format_time_since;

    // Use icon renderer for symbols
    let clock_icon = icon_renderer.render_clock();
    let devices_icon = icon_renderer.render_devices();

    // Determine which activity to show based on selection state
    let (event, timestamp) = if let Some(selected_idx) = folders_state_selected {
        // A folder is selected - ONLY show that folder's activity
        if let Some(folder) = folders.get(selected_idx) {
            // Try folder_activity first (from live events), fallback to last_folder_updates (from /rest/stats/folder)
            folder_activity
                .get(&folder.id)
                .map(|(event, timestamp)| (Some(event.as_str()), Some(*timestamp)))
                .or_else(|| {
                    last_folder_updates
                        .get(&folder.id)
                        .map(|(timestamp, filename)| (Some(filename.as_str()), Some(*timestamp)))
                })
                .unwrap_or((None, None))
        } else {
            (None, None)
        }
    } else {
        // No folder selected - show nothing
        (None, None)
    };

    let left = if let (Some(event), Some(timestamp)) = (event, timestamp) {
        format!(
            "{} Activity: {} • {}",
            clock_icon,
            event,
            format_time_since(timestamp)
        )
    } else {
        format!("{} No recent activity", clock_icon)
    };

    // Folder selected: versioning and its device count; otherwise the global count
    let right = if let Some(selected_idx) = folders_state_selected {
        if let Some(folder) = folders.get(selected_idx) {
            let devices = match folder.devices.len() {
                0 => "Not shared".to_string(),
                1 => "1 device".to_string(),
                n => format!("{} devices", n),
            };
            format!(
                "{} {} · {} {}",
                icon_renderer.render_versioning(),
                crate::logic::versioning::summary(&folder.versioning),
                devices_icon,
                devices
            )
        } else {
            format!("{} ...", devices_icon)
        }
    } else if let Some(count) = connected_device_count {
        if count == 0 {
            format!("{} 0 devices", devices_icon)
        } else if count == 1 {
            format!("{} 1 device connected", devices_icon)
        } else {
            format!("{} {} devices connected", devices_icon, count)
        }
    } else {
        format!("{} ...", devices_icon)
    };

    StatusContent { left, right }
}

/// Build the status line string (extracted for reuse)
#[allow(clippy::too_many_arguments)]
fn build_status_line(
    icon_renderer: &IconRenderer,
    focus_level: usize,
    folders: &[Folder],
    folder_statuses: &HashMap<String, FolderStatus>,
    folders_state_selected: Option<usize>,
    breadcrumb_folder_label: Option<String>,
    breadcrumb_folder_id: Option<String>,
    breadcrumb_item_count: Option<usize>,
    breadcrumb_selected_item: Option<(String, String, Option<ItemDisplay>)>,
    sort_mode: &str,
    sort_reverse: bool,
    last_load_time_ms: Option<u64>,
    cache_hit: Option<bool>,
    pending_operations_count: usize,
    out_of_sync_filter_active: bool,
    out_of_sync_filter_progress: Option<NeedPagingProgress>,
    versions_filter: Option<bool>,
) -> String {
    if focus_level == 0 {
        // Show selected folder status
        if let Some(selected) = folders_state_selected {
            if let Some(folder) = folders.get(selected) {
                let folder_name = folder.label.as_ref().unwrap_or(&folder.id);

                // Convert folder type to user-friendly display
                let type_display = match folder.folder_type.as_str() {
                    "sendonly" => "Send Only",
                    "sendreceive" => "Send & Receive",
                    "receiveonly" => "Receive Only",
                    _ => &folder.folder_type,
                };

                if folder.paused {
                    format!("Folder: {} | {} | Paused", folder_name, type_display)
                } else if let Some(status) = folder_statuses.get(&folder.id) {
                    // Get API state (empty means paused)
                    let api_state = if status.state.is_empty() {
                        "paused"
                    } else {
                        &status.state
                    };

                    // Map to FolderState enum and get display label
                    let (folder_state, state_label) = map_folder_state(
                        api_state,
                        status.receive_only_total_items,
                        status.need_total_items,
                    );

                    // Render state icon + label
                    let state_icon = icon_renderer.folder_with_status(folder_state);
                    let state_display = format!(
                        "{}{}",
                        state_icon
                            .iter()
                            .map(|s| s.content.as_ref())
                            .collect::<Vec<_>>()
                            .join(""),
                        state_label
                    );

                    // Calculate sync metrics
                    let in_sync = status
                        .global_total_items
                        .saturating_sub(status.need_total_items);
                    let items_display = format!("{}/{} items", in_sync, status.global_total_items);

                    // Build status message considering both remote needs and local additions
                    let need_display = if status.receive_only_total_items > 0 {
                        // Has local additions
                        if status.need_total_items > 0 {
                            // Both local additions and remote needs
                            format!(
                                "↓{} ↑{} ({})",
                                status.need_total_items,
                                status.receive_only_total_items,
                                utils::format_bytes(
                                    status.need_bytes + status.receive_only_changed_bytes
                                )
                            )
                        } else {
                            // Only local additions
                            format!(
                                "{} items ({})",
                                status.receive_only_total_items,
                                utils::format_bytes(status.receive_only_changed_bytes)
                            )
                        }
                    } else if status.need_total_items > 0 {
                        // Only remote needs
                        format!(
                            "{} items ({})",
                            status.need_total_items,
                            utils::format_bytes(status.need_bytes)
                        )
                    } else {
                        "Up to date".to_string()
                    };

                    // NEW FIELD ORDER: name | state | need_display | type | bytes | items
                    format!(
                        "Folder: {} | {} | {} | {} | {} | {}",
                        folder_name,
                        state_display,
                        need_display,
                        type_display,
                        utils::format_bytes(status.global_bytes),
                        items_display,
                    )
                } else {
                    format!("Folder: {} | {} | Loading...", folder_name, type_display)
                }
            } else {
                "No folder selected".to_string()
            }
        } else {
            "No folder selected".to_string()
        }
    } else {
        // Show current directory performance metrics
        let mut metrics = Vec::new();

        if let Some(folder_label) = breadcrumb_folder_label {
            metrics.push(format!("Folder: {}", folder_label));
        }

        if let Some(item_count) = breadcrumb_item_count {
            metrics.push(format!("{} items", item_count));
        }

        // Show sort mode
        let sort_display = format!(
            "Sort: {}{}",
            sort_mode,
            if sort_reverse { "↓" } else { "↑" }
        );
        metrics.push(sort_display);

        // Show out-of-sync filter indicator with folder-type-specific detail
        if out_of_sync_filter_active {
            // Determine filter type based on folder
            let filter_desc = if let Some(fid) = &breadcrumb_folder_id {
                if let Some(folder) = folders.iter().find(|f| &f.id == fid) {
                    if folder.folder_type == "receiveonly" {
                        "Filter: Remote + Local"
                    } else {
                        "Filter: Remote"
                    }
                } else {
                    "Filter: Active"
                }
            } else {
                "Filter: Active"
            };
            metrics.push(match out_of_sync_filter_progress {
                Some(progress) => format!(
                    "{} ({})",
                    filter_desc,
                    crate::logic::need_paging::format_need_paging_progress(&progress)
                ),
                None => filter_desc.to_string(),
            });
        }
        match versions_filter {
            Some(true) => metrics.push("Filter: Versions (loading)".to_string()),
            Some(false) => metrics.push("Filter: Versions".to_string()),
            None => {}
        }

        // Show pending operations count if any
        if pending_operations_count > 0 {
            metrics.push(format!(
                "⏳ {} deletions processing",
                pending_operations_count
            ));
        }

        if let Some(load_time) = last_load_time_ms {
            metrics.push(format!("Load: {}ms", load_time));
        }

        if let Some(cache_hit) = cache_hit {
            metrics.push(format!("Cache: {}", if cache_hit { "HIT" } else { "MISS" }));
        }

        // Show selected item info if available
        if let Some((item_name, item_type, display)) = breadcrumb_selected_item {
            // Add state display with icon if sync state is available
            if let Some(display) = display {
                let is_dir = item_type.as_str() == "FILE_INFO_TYPE_DIRECTORY";
                let state_icon = icon_renderer.item_icon(is_dir, display);
                let state_label = item_display_label(display);
                let state_display = format!(
                    "{}{}",
                    state_icon
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<Vec<_>>()
                        .join(""),
                    state_label
                );
                metrics.push(state_display);
            }

            // Format name based on type: "dirname/" for directories, "filename" for files
            let formatted_name = match item_type.as_str() {
                "FILE_INFO_TYPE_DIRECTORY" => format!("{}/", item_name),
                _ => item_name.to_string(),
            };
            metrics.push(format!("Selected: {}", formatted_name));

            // Add ignored status if applicable
            if let Some(ItemDisplay::Ignored { exists }) = display {
                let ignored_status = if exists {
                    "Ignored, not deleted!"
                } else {
                    "Ignored"
                };
                metrics.push(ignored_status.to_string());
            }
        }

        metrics.join(" | ")
    }
}

/// Render the bottom status bar
/// - When focus_level == 0: Shows folder status (state, size, sync progress)
/// - When focus_level > 0: Shows directory metrics (items, sort mode, load time, cache hit)
#[allow(clippy::too_many_arguments)]
pub fn render_status_bar(
    f: &mut Frame,
    area: Rect,
    icon_renderer: &IconRenderer,
    focus_level: usize,
    folders: &[Folder],
    folder_statuses: &HashMap<String, FolderStatus>,
    folders_state_selected: Option<usize>,
    breadcrumb_folder_label: Option<String>,
    breadcrumb_folder_id: Option<String>,
    breadcrumb_item_count: Option<usize>,
    breadcrumb_selected_item: Option<(String, String, Option<ItemDisplay>)>,
    sort_mode: &str,
    sort_reverse: bool,
    last_load_time_ms: Option<u64>,
    cache_hit: Option<bool>,
    pending_operations_count: usize,
    out_of_sync_filter_active: bool,
    out_of_sync_filter_progress: Option<NeedPagingProgress>,
    versions_filter: Option<bool>,
    folder_activity: &HashMap<String, (String, std::time::SystemTime)>,
    last_folder_updates: &HashMap<String, (std::time::SystemTime, String)>,
    connected_device_count: Option<usize>,
) {
    let status_bar = build_status_paragraph(
        area,
        icon_renderer,
        focus_level,
        folders,
        folder_statuses,
        folders_state_selected,
        breadcrumb_folder_label,
        breadcrumb_folder_id,
        breadcrumb_item_count,
        breadcrumb_selected_item,
        sort_mode,
        sort_reverse,
        last_load_time_ms,
        cache_hit,
        pending_operations_count,
        out_of_sync_filter_active,
        out_of_sync_filter_progress,
        versions_filter,
        folder_activity,
        last_folder_updates,
        connected_device_count,
    );
    f.render_widget(status_bar, area);
}

/// Calculate required height for status bar based on terminal width and content
#[allow(clippy::too_many_arguments)]
pub fn calculate_status_height(
    terminal_width: u16,
    icon_renderer: &IconRenderer,
    focus_level: usize,
    folders: &[Folder],
    folder_statuses: &HashMap<String, FolderStatus>,
    folders_state_selected: Option<usize>,
    breadcrumb_folder_label: Option<String>,
    breadcrumb_folder_id: Option<String>,
    breadcrumb_item_count: Option<usize>,
    breadcrumb_selected_item: Option<(String, String, Option<ItemDisplay>)>,
    sort_mode: &str,
    sort_reverse: bool,
    last_load_time_ms: Option<u64>,
    cache_hit: Option<bool>,
    pending_operations_count: usize,
    out_of_sync_filter_active: bool,
    out_of_sync_filter_progress: Option<NeedPagingProgress>,
    versions_filter: Option<bool>,
    folder_activity: &HashMap<String, (String, std::time::SystemTime)>,
    last_folder_updates: &HashMap<String, (std::time::SystemTime, String)>,
    connected_device_count: Option<usize>,
) -> u16 {
    // Build status line WITHOUT block borders for accurate line counting
    let area = Rect::new(0, 0, terminal_width, 3); // Dummy rect for width calculation
    let status_line = if focus_level == 0 {
        let content = build_activity_status(
            icon_renderer,
            folders,
            folders_state_selected,
            folder_activity,
            last_folder_updates,
            connected_device_count,
        );
        content.format(area)
    } else {
        build_status_line(
            icon_renderer,
            focus_level,
            folders,
            folder_statuses,
            folders_state_selected,
            breadcrumb_folder_label,
            breadcrumb_folder_id,
            breadcrumb_item_count,
            breadcrumb_selected_item,
            sort_mode,
            sort_reverse,
            last_load_time_ms,
            cache_hit,
            pending_operations_count,
            out_of_sync_filter_active,
            out_of_sync_filter_progress,
            versions_filter,
        )
    };

    let status_spans = status_line_spans(&status_line);

    // Create paragraph WITHOUT block for accurate line counting
    let paragraph_for_counting =
        Paragraph::new(vec![Line::from(status_spans)]).wrap(Wrap { trim: false });

    // Calculate available width (subtract left + right borders)
    let available_width = terminal_width.saturating_sub(2);

    // Get exact line count for wrapped text
    let line_count = paragraph_for_counting.line_count(available_width);

    // Add top + bottom borders, ensure minimum of 3
    (line_count as u16).saturating_add(2).max(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::FolderState;

    #[test]
    fn test_map_folder_state_idle() {
        let (state, label) = map_folder_state("idle", 0, 0);
        assert_eq!(state, FolderState::Synced);
        assert_eq!(label, "Idle");
    }

    #[test]
    fn test_map_folder_state_idle_with_needs() {
        // Idle with items to sync = Out of Sync (matches web UI)
        let (state, label) = map_folder_state("idle", 0, 1);
        assert_eq!(state, FolderState::OutOfSync);
        assert_eq!(label, "Out of Sync");
    }

    #[test]
    fn test_map_folder_state_scanning() {
        let (state, label) = map_folder_state("scanning", 0, 0);
        assert_eq!(state, FolderState::Scanning);
        assert_eq!(label, "Scanning");
    }

    #[test]
    fn test_map_folder_state_syncing() {
        let (state, label) = map_folder_state("syncing", 0, 0);
        assert_eq!(state, FolderState::Syncing);
        assert_eq!(label, "Syncing");
    }

    #[test]
    fn test_map_folder_state_outofsync() {
        let (state, label) = map_folder_state("outofsync", 0, 0);
        assert_eq!(state, FolderState::OutOfSync);
        assert_eq!(label, "Out of Sync");
    }

    #[test]
    fn test_map_folder_state_error() {
        let (state, label) = map_folder_state("error", 0, 0);
        assert_eq!(state, FolderState::Error);
        assert_eq!(label, "Error");
    }

    #[test]
    fn test_map_folder_state_stopped() {
        let (state, label) = map_folder_state("stopped", 0, 0);
        assert_eq!(state, FolderState::Paused);
        assert_eq!(label, "Stopped");
    }

    #[test]
    fn test_map_folder_state_paused() {
        let (state, label) = map_folder_state("paused", 0, 0);
        assert_eq!(state, FolderState::Paused);
        assert_eq!(label, "Paused");
    }

    #[test]
    fn test_map_folder_state_unshared() {
        let (state, label) = map_folder_state("unshared", 0, 0);
        assert_eq!(state, FolderState::Unknown);
        assert_eq!(label, "Unshared");
    }

    #[test]
    fn test_map_folder_state_local_additions() {
        // Local additions takes precedence over API state
        let (state, label) = map_folder_state("idle", 5, 0);
        assert_eq!(state, FolderState::LocalOnly);
        assert_eq!(label, "Local Additions");
    }

    #[test]
    fn test_map_folder_state_local_additions_with_needs() {
        // Local additions takes precedence over need_total_items
        let (state, label) = map_folder_state("idle", 5, 10);
        assert_eq!(state, FolderState::LocalOnly);
        assert_eq!(label, "Local Additions");
    }

    #[test]
    fn test_map_folder_state_unknown() {
        // Fallback for unknown API states
        let (state, label) = map_folder_state("unknown-state", 0, 0);
        assert_eq!(state, FolderState::Unknown);
        assert_eq!(label, "Unknown");
    }

    #[test]
    fn test_map_folder_state_sync_preparing() {
        let (state, label) = map_folder_state("sync-preparing", 0, 0);
        assert_eq!(state, FolderState::Syncing);
        assert_eq!(label, "Preparing to Sync");
    }

    #[test]
    fn test_map_folder_state_scan_waiting() {
        let (state, label) = map_folder_state("scan-waiting", 0, 0);
        assert_eq!(state, FolderState::Scanning);
        assert_eq!(label, "Waiting to Scan");
    }

    #[test]
    fn test_map_folder_state_sync_waiting() {
        let (state, label) = map_folder_state("sync-waiting", 0, 0);
        assert_eq!(state, FolderState::Syncing);
        assert_eq!(label, "Waiting to Sync");
    }

    #[test]
    fn test_map_folder_state_clean_waiting() {
        let (state, label) = map_folder_state("clean-waiting", 0, 0);
        assert_eq!(state, FolderState::Scanning);
        assert_eq!(label, "Waiting to Clean");
    }

    #[test]
    fn test_map_folder_state_cleaning() {
        let (state, label) = map_folder_state("cleaning", 0, 0);
        assert_eq!(state, FolderState::Scanning);
        assert_eq!(label, "Cleaning Versions");
    }

    #[test]
    fn test_map_folder_state_starting() {
        // Added in Syncthing v2.1.0
        let (state, label) = map_folder_state("starting", 0, 0);
        assert_eq!(state, FolderState::Scanning);
        assert_eq!(label, "Starting");
    }

    // ========================================
    // OUT-OF-SYNC FILTER LABEL
    // ========================================

    fn filter_status_line(progress: Option<NeedPagingProgress>) -> String {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("Media".to_string()),
            None,
            Some(5),
            None,
            "A-Z",
            false,
            None,
            None,
            0,
            true,
            progress,
            None,
        )
    }

    #[test]
    fn test_filter_label_shows_paging_progress() {
        let status = filter_status_line(Some(NeedPagingProgress {
            loaded: 2000,
            total: 5400,
            partial: false,
        }));
        assert!(
            status.contains("Filter: Active (loading 2000/5400)"),
            "{}",
            status
        );
    }

    #[test]
    fn test_filter_label_shows_partial_list() {
        let status = filter_status_line(Some(NeedPagingProgress {
            loaded: 100_000,
            total: 250_000,
            partial: true,
        }));
        assert!(
            status.contains("Filter: Active (partial 100000/250000)"),
            "{}",
            status
        );
    }

    #[test]
    fn test_filter_label_plain_without_paging() {
        let status = filter_status_line(None);
        assert!(status.contains("Filter: Active"));
        assert!(!status.contains('('), "{}", status);
    }

    // ========================================
    // VERSIONS FILTER LABEL
    // ========================================

    #[test]
    fn test_versions_filter_text() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let line = |versions_filter| {
            build_status_line(
                &icon_renderer,
                1,
                &[],
                &HashMap::new(),
                None,
                Some("Media".to_string()),
                None,
                Some(5),
                None,
                "A-Z",
                false,
                None,
                None,
                0,
                false,
                None,
                versions_filter,
            )
        };
        let on = line(Some(false));
        assert!(on.contains("Filter: Versions"), "{}", on);
        assert!(!on.contains("(loading)"), "{}", on);
        let loading = line(Some(true));
        assert!(
            loading.contains("Filter: Versions (loading)"),
            "{}",
            loading
        );
        assert!(!line(None).contains("Filter:"));
    }

    // Tests for file/directory state display in breadcrumb view
    #[test]
    fn test_file_state_display_synced() {
        // Test: File with Synced state shows icon before "Selected:"
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1, // breadcrumb view
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::Synced)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false, // out_of_sync_filter_active
            None,
            None,
        );
        assert!(status.contains("📄✅ Synced"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_file_state_display_out_of_sync() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::OutOfSync)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false, // out_of_sync_filter_active
            None,
            None,
        );
        assert!(status.contains("📄❗ Out of Sync"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_file_state_display_local_only() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::LocalOnly)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄💻 Local Only"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_file_state_display_remote_only() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::RemoteOnly)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄⛅ Remote Only"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_file_state_display_syncing() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::Syncing)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄🔄 Syncing"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_dir_state_display_synced() {
        // Test: Directory with Synced state shows folder icon
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "subdir".to_string(),
                "FILE_INFO_TYPE_DIRECTORY".to_string(),
                Some(ItemDisplay::State(SyncState::Synced)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📁✅ Synced"));
        assert!(status.contains("Selected: subdir/"));
    }

    #[test]
    fn test_file_state_display_ignored_exists() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::Ignored { exists: true }),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄🔇 Ignored"));
        assert!(status.contains("Selected: test.txt"));
        assert!(status.contains("Ignored, not deleted!"));
    }

    #[test]
    fn test_file_state_display_ignored_deleted() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::Ignored { exists: false }),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄🚫 Ignored"));
        assert!(status.contains("Selected: test.txt"));
        assert!(status.contains("Ignored")); // Should have single "Ignored" (not "Ignored, not deleted!")
        assert!(!status.contains("Ignored, not deleted!"));
    }

    #[test]
    fn test_file_state_display_unknown() {
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some((
                "test.txt".to_string(),
                "file".to_string(),
                Some(ItemDisplay::State(SyncState::Unknown)),
            )),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(status.contains("📄❓ Unknown"));
        assert!(status.contains("Selected: test.txt"));
    }

    #[test]
    fn test_file_state_display_none() {
        // Test: No sync state (None) should not show state display
        let icon_renderer = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let status = build_status_line(
            &icon_renderer,
            1,
            &[],
            &HashMap::new(),
            None,
            Some("TestFolder".to_string()),
            None, // breadcrumb_folder_id
            Some(5),
            Some(("test.txt".to_string(), "file".to_string(), None)),
            "A-Z",
            false,
            None,
            None,
            0,
            false,
            None,
            None,
        );
        assert!(!status.contains("Synced"));
        assert!(!status.contains("Out of Sync"));
        assert!(status.contains("Selected: test.txt"));
    }

    // ========================================
    // ACTIVITY STATUS
    // ========================================

    fn activity_folder(devices: usize, versioning: crate::api::Versioning) -> Folder {
        Folder {
            id: "notes".to_string(),
            label: Some("notes".to_string()),
            path: "/data/notes".to_string(),
            paused: false,
            folder_type: "sendreceive".to_string(),
            devices: (0..devices)
                .map(|i| crate::api::FolderDevice {
                    device_id: format!("DEV{}", i),
                })
                .collect(),
            group: None,
            versioning,
        }
    }

    fn simple_keep_5() -> crate::api::Versioning {
        crate::api::Versioning {
            versioning_type: "simple".to_string(),
            params: [("keep".to_string(), "5".to_string())]
                .into_iter()
                .collect(),
            fs_path: String::new(),
        }
    }

    fn emoji_icons() -> IconRenderer {
        IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        )
    }

    #[test]
    fn test_activity_status_shows_versioning_and_devices() {
        let icons = emoji_icons();
        let folder = activity_folder(3, simple_keep_5());
        let mut activity = HashMap::new();
        activity.insert(
            "notes".to_string(),
            (
                "SYNCED file 'notes.md'".to_string(),
                std::time::SystemTime::now() - std::time::Duration::from_secs(300),
            ),
        );
        let content = build_activity_status(
            &icons,
            &[folder],
            Some(0),
            &activity,
            &HashMap::new(),
            Some(2),
        );
        assert_eq!(content.left, "🕐 Activity: SYNCED file 'notes.md' • 5m ago");
        assert_eq!(content.right, "⏪ Simple, keep 5 · 📡 3 devices");
    }

    #[test]
    fn test_activity_status_one_device_and_unshared() {
        let icons = emoji_icons();
        let one = build_activity_status(
            &icons,
            &[activity_folder(1, crate::api::Versioning::default())],
            Some(0),
            &HashMap::new(),
            &HashMap::new(),
            None,
        );
        assert_eq!(one.right, "⏪ No versioning · 📡 1 device");
        let none = build_activity_status(
            &icons,
            &[activity_folder(0, crate::api::Versioning::default())],
            Some(0),
            &HashMap::new(),
            &HashMap::new(),
            None,
        );
        assert_eq!(none.right, "⏪ No versioning · 📡 Not shared");
    }

    #[test]
    fn test_activity_status_without_selection_is_unchanged() {
        let content = build_activity_status(
            &emoji_icons(),
            &[],
            None,
            &HashMap::new(),
            &HashMap::new(),
            Some(2),
        );
        assert_eq!(content.left, "🕐 No recent activity");
        assert_eq!(content.right, "📡 2 devices connected");
    }

    #[test]
    fn test_versions_only_label() {
        assert_eq!(
            item_display_label(ItemDisplay::VersionsOnly),
            "Deleted (saved versions only)"
        );
    }

    // ========================================
    // STATUS LINE SPANS
    // ========================================

    #[test]
    fn test_filter_value_is_highlighted() {
        let spans = status_line_spans("Sort: A-Z | Filter: Versions (loading) | Items: 3");
        let at = spans
            .iter()
            .position(|s| s.content == "Filter:")
            .expect("Filter label");
        assert_eq!(spans[at].style.fg, Some(Color::Yellow));
        assert_eq!(spans[at + 1].content, " Versions (loading)");
        assert_eq!(spans[at + 1].style.fg, Some(Color::Cyan));
        assert!(spans[at + 1].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn test_other_values_stay_unstyled() {
        let spans = status_line_spans("Sort: A-Z | Filter: Active");
        let sort = spans.iter().find(|s| s.content == " A-Z").expect("sort");
        assert_eq!(sort.style, Style::default());
    }
}
