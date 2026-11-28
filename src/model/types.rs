//! Shared types for the Model
//!
//! These types are used across multiple sub-models and represent
//! fundamental domain concepts.

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use crate::api::{BrowseItem, FileDetails, FileVersion, LocalChangedFile, LogLine, SyncState};
use crate::logic::diff::DiffRow;
use crate::logic::system_log::LogFilter;
use crate::logic::versioning::VersionsLocation;

/// Vim command state for tracking double-key commands like 'gg'
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VimCommandState {
    None,
    WaitingForSecondG, // First 'g' pressed, waiting for second 'g'
}

/// Pattern selection menu state (for removing ignore patterns)
#[derive(Clone, Debug)]
pub struct PatternSelectionState {
    pub folder_id: String,
    pub item_name: String,
    pub patterns: Vec<String>,
    pub selected_index: Option<usize>,
}

/// Folder type selection menu state
/// One row of the folder group menu
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupMenuOption {
    Group(String),
    NoGroup,
    NewGroup,
}

/// Folder group menu opened with `e` in the folder view
#[derive(Debug, Clone)]
pub struct FolderGroupMenuState {
    pub folder_id: String,
    pub folder_label: String,
    /// "" when the folder has no group
    pub current_group: String,
    pub options: Vec<GroupMenuOption>,
    pub selected_index: usize,
}

/// Versioning type menu opened with `v` in the folder view
#[derive(Debug, Clone)]
pub struct VersioningMenuState {
    pub folder_id: String,
    pub folder_label: String,
    pub folder_paused: bool,
    pub current: crate::api::Versioning,
    pub location: crate::logic::versioning::VersionsLocation,
    pub rows: Vec<crate::logic::versioning::VersioningKind>,
    pub selected_index: usize,
}

/// Number form for the chosen versioning kind; `menu` is restored on Esc
#[derive(Debug, Clone)]
pub struct VersioningFormState {
    pub menu: VersioningMenuState,
    pub kind: crate::logic::versioning::VersioningKind,
    pub fields: Vec<crate::logic::versioning::FormField>,
    pub focused: usize,
    /// Field that failed validation on the last Enter
    pub invalid: Option<usize>,
}

/// Name input for a new group; `menu` is restored on Esc
#[derive(Debug, Clone)]
pub struct GroupNameInputState {
    pub menu: FolderGroupMenuState,
    pub text: String,
    pub show_empty_hint: bool,
}

#[derive(Clone, Debug)]
pub struct FolderTypeSelectionState {
    pub folder_id: String,
    pub folder_label: String,
    pub current_type: String,  // "sendonly", "sendreceive", "receiveonly"
    pub selected_index: usize, // 0=Send Only, 1=Send & Receive, 2=Receive Only
}

/// A single level in the breadcrumb trail
#[derive(Clone, Debug)]
pub struct BreadcrumbLevel {
    pub folder_id: String,
    pub folder_label: String,
    pub folder_path: String, // Container path for this folder
    pub prefix: Option<String>,
    pub items: Vec<BrowseItem>, // Source of truth (unfiltered)
    pub filtered_items: Option<Vec<BrowseItem>>, // Filtered view (if filter active)
    pub selected_index: Option<usize>,
    /// Displayed states (FileInfo, cache, or derived from the need index)
    pub file_sync_states: HashMap<String, SyncState>,
    /// Directories' own states from FileInfo or the cache, never derived. Displayed directory
    /// states are recomputed from these and the need index. When neither yields a state (no
    /// FileInfo yet and nothing derivable), the previously shown state is kept, so a stale
    /// derived state can persist until the directory's FileInfo arrives.
    pub direct_states: HashMap<String, SyncState>,
    pub ignored_exists: HashMap<String, bool>,
    pub translated_base_path: String,
    /// Names in `filtered_items` that exist only as saved versions
    pub deleted_rows: HashSet<String>,
}

impl BreadcrumbLevel {
    /// Get the active display list (filtered if filter is active, otherwise all items)
    pub fn display_items(&self) -> &Vec<BrowseItem> {
        self.filtered_items.as_ref().unwrap_or(&self.items)
    }

    /// Get currently selected item (respects filtered items if active)
    pub fn selected_item(&self) -> Option<&BrowseItem> {
        self.selected_index
            .and_then(|idx| self.display_items().get(idx))
    }

    /// Get sync state for a file/directory
    pub fn get_sync_state(&self, name: &str) -> Option<SyncState> {
        self.file_sync_states.get(name).copied()
    }

    /// Get relative path for an item
    pub fn relative_path(&self, item_name: &str) -> String {
        match &self.prefix {
            Some(prefix) => format!("{}/{}", prefix, item_name),
            None => item_name.to_string(),
        }
    }
}

/// File information popup state
/// Note: image_state removed - stays in Runtime (not cloneable)
#[derive(Clone, Debug)]
pub struct FileInfoPopupState {
    pub folder_id: String,
    pub file_path: String,
    pub browse_item: BrowseItem,
    pub file_details: Option<FileDetails>,
    pub file_content: Result<String, String>, // Ok(content) or Err(error message)
    pub exists_on_disk: bool,
    pub is_binary: bool,
    pub is_image: bool,
    pub art: Option<crate::logic::file::ArtStyle>,
    pub archive: Option<crate::logic::archive::ArchiveListing>,
    pub gzip: Option<crate::logic::gzip::GzipNote>,
    /// The text preview's screen rows, built on first draw; `None` until then.
    pub rendered_rows: Option<RenderedRows>,
    pub scroll_offset: u16,
    pub raw_view: bool,
    /// The file's saved versions; `None` when none are held for it
    pub versions: Option<PreviewVersions>,
    /// The selected version's diff; `None` on Current
    pub diff: Option<VersionDiff>,
    /// Whether a version with diff rows shows them instead of its contents
    pub show_diff: bool,
    // image_state moved to Runtime - ImagePreviewState is not Clone
}

/// The previewed file's saved versions and the entry shown. The content fields of
/// `FileInfoPopupState` hold the selected entry; `browse_item`, `file_details` and
/// `exists_on_disk` always describe the file in the folder.
#[derive(Clone, Debug)]
pub struct PreviewVersions {
    /// Newest first
    pub entries: Vec<FileVersion>,
    /// False for a file that exists only as saved versions
    pub has_current: bool,
    /// Index into `entries`; `None` is the current file
    pub selected: Option<usize>,
    pub location: VersionsLocation,
    pub trash_can: bool,
}

/// A saved version compared with the current file or, for a deleted file, its newest version
#[derive(Clone, Debug, PartialEq)]
pub enum VersionDiff {
    /// Empty when the two texts are the same
    Rows(std::sync::Arc<Vec<DiffRow>>),
    /// A side is over `MAX_FORMATTED_BYTES`
    TooLarge,
    /// The deleted file's newest version, which has nothing to compare with
    NoTarget,
    /// A side is an image, binary file, archive or ANSI art, or couldn't be read
    NotText,
}

/// Preview rows for one pane width and raw/formatted choice. Holding them means a frame
/// draws only the rows on screen instead of re-rendering the whole file.
#[derive(Clone, Debug)]
pub struct RenderedRows {
    pub width: u16,
    pub raw_view: bool,
    pub rows: std::sync::Arc<Vec<ratatui::text::Line<'static>>>,
}

impl FileInfoPopupState {
    /// The name that picks the rendered view: a gzip's inner file name, else the file path.
    pub fn view_path(&self) -> &str {
        self.gzip
            .as_ref()
            .map_or(&self.file_path, |g| &g.inner_name)
    }

    /// Key of the shown entry's image state: the file path, with `~{versionTime}` on a
    /// saved version
    pub fn image_key(&self) -> String {
        match self
            .versions
            .as_ref()
            .and_then(PreviewVersions::selected_version)
        {
            Some(version) => format!("{}~{}", self.file_path, version.version_time),
            None => self.file_path.clone(),
        }
    }
}

impl PreviewVersions {
    /// The selected saved version; `None` on Current
    pub fn selected_version(&self) -> Option<&FileVersion> {
        self.entries.get(self.selected?)
    }
}

/// Unified confirmation action enum
///
/// Replaces 4 separate Option<(...)> fields with single enum.
/// Each variant holds the data needed for that specific confirmation type.
#[derive(Clone, Debug, PartialEq)]
pub enum ConfirmAction {
    Revert {
        folder_id: String,
        changed_files: Vec<LocalChangedFile>,
    },
    Delete {
        path: String,
        name: String,
        is_dir: bool,
    },
    IgnoreDelete {
        path: String,
        name: String,
        is_dir: bool,
    },
    PauseResume {
        folder_id: String,
        label: String,
        is_paused: bool,
    },
    Rescan {
        folder_id: String,
        folder_label: String,
    },
    /// Restore a saved version of a file; `saved` and `name` are what the dialog shows
    RestoreVersion {
        folder_id: String,
        path: String,
        name: String,
        version_time: String,
        saved: String,
        deleted: bool,
        receive_only: bool,
        trash_can_nested: bool,
    },
    /// Restore every deleted file below a folder row from its newest saved version
    UndeleteFolder {
        target: UndeleteTarget,
        receive_only: bool,
    },
}

/// A restore request sent and not yet answered
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreInFlight {
    pub folder_id: String,
    pub path: String,
    pub name: String,
    pub saved: String,
    pub version_time: String,
    pub trash_can_nested: bool,
}

/// A deleted row to restore from its newest saved versions. `path` has no trailing slash;
/// `label` is the file name, or the folder name with a trailing `/`. `paths` are the held
/// versions' paths at or below `path`; `saved` is when a file's newest version was saved.
#[derive(Debug, Clone, PartialEq)]
pub struct UndeleteTarget {
    pub folder_id: String,
    pub path: String,
    pub label: String,
    pub is_dir: bool,
    pub paths: Vec<String>,
    pub saved: Option<String>,
}

/// The open preview's sync details are to be fetched again once the rescan after a restore
/// has returned
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewDetailsRefetch {
    pub folder_id: String,
    pub path: String,
    /// A rescan of the folder has returned
    pub rescanned: bool,
}

/// Out-of-sync filter state for breadcrumb view
#[derive(Debug, Clone)]
pub struct OutOfSyncFilterState {
    pub origin_level: usize,
    pub last_refresh: SystemTime,
    /// Selection the filter couldn't honour because the item wasn't loaded yet
    pub pending_selection: Option<PendingSelection>,
}

/// Versions filter in the breadcrumbs; `loading` until the folder's versions arrive
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionsFilterState {
    pub folder_id: String,
    pub loading: bool,
}

/// An item to select once a later need page brings it into the filtered list
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSelection {
    /// Prefix of the level the selection belongs to
    pub prefix: Option<String>,
    /// Name the user had selected
    pub wanted: String,
    /// Name the filter selected instead; any other selection means the user moved
    pub fallback: String,
}

/// Folder update history modal state
#[derive(Debug, Clone)]
pub struct FolderHistoryModal {
    pub folder_id: String,
    pub folder_label: String,
    pub entries: Vec<FolderHistoryEntry>,
    pub selected_index: usize,
    // Pagination state
    pub total_files_scanned: usize,
    pub loading: bool,
    pub has_more: bool,
    pub current_offset: usize,
    // Sorted file cache for pagination (path, mod_time, size)
    pub all_files_sorted: Option<Vec<(String, std::time::SystemTime, u64)>>,
}

/// Log viewer (`L` in the folder view)
#[derive(Debug, Clone)]
pub struct SystemLogState {
    /// Identifies this opening, so replies to an earlier one can be told apart
    pub generation: u64,
    /// In the order Syncthing recorded them
    pub lines: Vec<LogLine>,
    pub filter: LogFilter,
    /// Index into `lines`
    pub selected: Option<usize>,
    /// First row on screen, counting visible lines. Drawing clamps it to show the selection
    pub offset: usize,
    pub detail: Option<LogDetail>,
    /// Last request's failure, cleared by the next success
    pub error: Option<String>,
    pub in_flight: bool,
    /// A request has succeeded
    pub loaded: bool,
    pub last_request: std::time::Instant,
}

/// A log line shown in full. Holds its own copy: the line can drop out of the list.
#[derive(Debug, Clone)]
pub struct LogDetail {
    pub line: LogLine,
    pub scroll: u16,
}

/// A single entry in the folder history modal
#[derive(Debug, Clone)]
pub struct FolderHistoryEntry {
    pub timestamp: std::time::SystemTime,
    pub event_type: String,
    pub file_path: String,
    pub file_size: Option<u64>,
}

/// Device details modal state
#[derive(Debug, Clone)]
pub struct DeviceDetailsModal {
    pub devices: Vec<DeviceInfo>,
    pub selected_index: usize,
}

/// Device information for details modal
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub device_id: String,
    pub device_name: String,
    pub connected: bool,
    pub address: String,
    pub download_rate: Option<f64>, // bytes/sec
    pub upload_rate: Option<f64>,   // bytes/sec
    pub shared_folder_count: usize,
    pub total_folder_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================
    // CONFIRM ACTION
    // ========================================

    #[test]
    fn test_confirm_action_revert() {
        let action = ConfirmAction::Revert {
            folder_id: "test-folder".to_string(),
            changed_files: vec![
                LocalChangedFile {
                    name: "file1.txt".to_string(),
                    deleted: false,
                },
                LocalChangedFile {
                    name: "file2.txt".to_string(),
                    deleted: true,
                },
            ],
        };

        match action {
            ConfirmAction::Revert {
                folder_id,
                changed_files,
            } => {
                assert_eq!(folder_id, "test-folder");
                assert_eq!(changed_files.len(), 2);
            }
            _ => panic!("Expected Revert variant"),
        }
    }

    #[test]
    fn test_confirm_action_delete() {
        let action = ConfirmAction::Delete {
            path: "/path/to/file".to_string(),
            name: "file.txt".to_string(),
            is_dir: false,
        };

        match action {
            ConfirmAction::Delete { path, name, is_dir } => {
                assert_eq!(path, "/path/to/file");
                assert_eq!(name, "file.txt");
                assert!(!is_dir);
            }
            _ => panic!("Expected Delete variant"),
        }
    }

    #[test]
    fn test_confirm_action_ignore_delete() {
        let action = ConfirmAction::IgnoreDelete {
            path: "/path/to/dir".to_string(),
            name: "dir".to_string(),
            is_dir: true,
        };

        match action {
            ConfirmAction::IgnoreDelete { path, name, is_dir } => {
                assert_eq!(path, "/path/to/dir");
                assert_eq!(name, "dir");
                assert!(is_dir);
            }
            _ => panic!("Expected IgnoreDelete variant"),
        }
    }

    #[test]
    fn test_confirm_action_pause_resume() {
        let action = ConfirmAction::PauseResume {
            folder_id: "folder-123".to_string(),
            label: "My Folder".to_string(),
            is_paused: true,
        };

        match action {
            ConfirmAction::PauseResume {
                folder_id,
                label,
                is_paused,
            } => {
                assert_eq!(folder_id, "folder-123");
                assert_eq!(label, "My Folder");
                assert!(is_paused);
            }
            _ => panic!("Expected PauseResume variant"),
        }
    }

    #[test]
    fn test_confirm_action_is_cloneable() {
        let action = ConfirmAction::Delete {
            path: "/test".to_string(),
            name: "test".to_string(),
            is_dir: false,
        };
        let _cloned = action.clone();
    }

    #[test]
    fn test_confirm_action_equality() {
        let action1 = ConfirmAction::Revert {
            folder_id: "folder".to_string(),
            changed_files: vec![LocalChangedFile {
                name: "file.txt".to_string(),
                deleted: false,
            }],
        };
        let action2 = ConfirmAction::Revert {
            folder_id: "folder".to_string(),
            changed_files: vec![LocalChangedFile {
                name: "file.txt".to_string(),
                deleted: false,
            }],
        };
        let action3 = ConfirmAction::Delete {
            path: "/path".to_string(),
            name: "name".to_string(),
            is_dir: false,
        };

        assert_eq!(action1, action2);
        assert_ne!(action1, action3);
    }

    // ========================================
    // BREADCRUMB LEVEL
    // ========================================

    #[test]
    fn test_breadcrumb_level_filtered_items() {
        let mut level = BreadcrumbLevel {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
            folder_path: "/test".to_string(),
            prefix: None,
            items: vec![
                BrowseItem {
                    name: "file1.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 1024,
                },
                BrowseItem {
                    name: "file2.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 2048,
                },
            ],
            selected_index: None,
            file_sync_states: HashMap::new(),
            direct_states: Default::default(),
            ignored_exists: HashMap::new(),
            translated_base_path: "/test".to_string(),
            deleted_rows: Default::default(),
            filtered_items: None,
        };

        // Unfiltered - should show all items
        assert_eq!(level.items.len(), 2);
        assert_eq!(level.filtered_items, None);

        // Apply filter - keep only one item
        level.filtered_items = Some(vec![level.items[0].clone()]);

        // Original items unchanged
        assert_eq!(level.items.len(), 2);
        assert_eq!(level.filtered_items.as_ref().unwrap().len(), 1);

        // Clear filter
        level.filtered_items = None;
        assert_eq!(level.filtered_items, None);
    }

    #[test]
    fn test_selected_item_respects_filtered_items() {
        // Reproduces bug: dir1 (index 0), dir2 (index 1) in unfiltered list
        // Filter shows only dir2, making it visually at index 0
        // User selects index 0 expecting dir2, but gets dir1 instead
        let dir1 = BrowseItem {
            name: "dir1".to_string(),
            item_type: "FILE_INFO_TYPE_DIRECTORY".to_string(),
            mod_time: "2025-01-09T10:00:00Z".to_string(),
            size: 0,
        };
        let dir2 = BrowseItem {
            name: "dir2".to_string(),
            item_type: "FILE_INFO_TYPE_DIRECTORY".to_string(),
            mod_time: "2025-01-09T10:00:00Z".to_string(),
            size: 0,
        };

        let level = BreadcrumbLevel {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
            folder_path: "/test".to_string(),
            prefix: None,
            items: vec![dir1.clone(), dir2.clone()], // Unfiltered: [dir1, dir2]
            filtered_items: Some(vec![dir2.clone()]), // Filtered: [dir2] only
            selected_index: Some(0), // Select index 0 (should be dir2 from filtered list)
            file_sync_states: HashMap::new(),
            direct_states: Default::default(),
            ignored_exists: HashMap::new(),
            translated_base_path: "/test".to_string(),
            deleted_rows: Default::default(),
        };

        // BUG: selected_item() returns items[0] = dir1 instead of filtered_items[0] = dir2
        let selected = level.selected_item();
        assert!(selected.is_some(), "Should have a selected item");
        assert_eq!(
            selected.unwrap().name,
            "dir2",
            "Should select dir2 from filtered list, not dir1 from unfiltered list"
        );
    }

    #[test]
    fn test_display_items_empty_filter_shows_empty_not_all() {
        // Bug: When search has zero matches, filtered_items = None shows ALL items
        // Expected: filtered_items = Some(vec![]) shows ZERO items
        let level = BreadcrumbLevel {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
            folder_path: "/test".to_string(),
            prefix: None,
            items: vec![
                BrowseItem {
                    name: "file1.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 1024,
                },
                BrowseItem {
                    name: "file2.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 2048,
                },
            ],
            selected_index: None,
            file_sync_states: HashMap::new(),
            direct_states: Default::default(),
            ignored_exists: HashMap::new(),
            translated_base_path: "/test".to_string(),
            deleted_rows: Default::default(),
            filtered_items: Some(vec![]), // Zero matches - should show empty list
        };

        // Should show empty list, not fall back to all items
        let displayed = level.display_items();
        assert_eq!(
            displayed.len(),
            0,
            "Zero search matches should show empty list, not all items"
        );
    }

    #[test]
    fn test_display_items_none_filter_shows_all() {
        // Baseline: filtered_items = None should show all items (no filter active)
        let level = BreadcrumbLevel {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
            folder_path: "/test".to_string(),
            prefix: None,
            items: vec![
                BrowseItem {
                    name: "file1.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 1024,
                },
                BrowseItem {
                    name: "file2.txt".to_string(),
                    item_type: "FILE_INFO_TYPE_FILE".to_string(),
                    mod_time: "2025-01-09T10:00:00Z".to_string(),
                    size: 2048,
                },
            ],
            selected_index: None,
            file_sync_states: HashMap::new(),
            direct_states: Default::default(),
            ignored_exists: HashMap::new(),
            translated_base_path: "/test".to_string(),
            deleted_rows: Default::default(),
            filtered_items: None, // No filter active
        };

        // Should show all items
        let displayed = level.display_items();
        assert_eq!(displayed.len(), 2, "No filter (None) should show all items");
    }

    // ========================================
    // CONFIRM ACTION - RESCAN VARIANT
    // ========================================

    #[test]
    fn test_confirm_action_rescan() {
        let action = ConfirmAction::Rescan {
            folder_id: "folder-abc".to_string(),
            folder_label: "My Folder".to_string(),
        };

        match action {
            ConfirmAction::Rescan {
                folder_id,
                folder_label,
            } => {
                assert_eq!(folder_id, "folder-abc");
                assert_eq!(folder_label, "My Folder");
            }
            _ => panic!("Expected Rescan variant"),
        }
    }

    #[test]
    fn test_confirm_action_rescan_clone() {
        let action = ConfirmAction::Rescan {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
        };
        let cloned = action.clone();
        assert_eq!(action, cloned);
    }

    // ========================================
    // FOLDER HISTORY MODAL
    // ========================================

    #[test]
    fn test_folder_history_modal_creation() {
        let modal = FolderHistoryModal {
            folder_id: "test-folder".to_string(),
            folder_label: "Test Folder".to_string(),
            entries: vec![],
            selected_index: 0,
            total_files_scanned: 0,
            loading: false,
            has_more: true,
            current_offset: 0,
            all_files_sorted: None,
        };

        assert_eq!(modal.folder_id, "test-folder");
        assert_eq!(modal.folder_label, "Test Folder");
        assert_eq!(modal.entries.len(), 0);
        assert_eq!(modal.selected_index, 0);
    }

    #[test]
    fn test_folder_history_entry_creation() {
        use std::time::SystemTime;

        let entry = FolderHistoryEntry {
            timestamp: SystemTime::now(),
            event_type: "ItemFinished".to_string(),
            file_path: "test.txt".to_string(),
            file_size: Some(1024),
        };

        assert_eq!(entry.file_path, "test.txt");
        assert_eq!(entry.event_type, "ItemFinished");
        assert_eq!(entry.file_size, Some(1024));
    }

    #[test]
    fn test_folder_history_modal_is_clone() {
        use std::time::SystemTime;

        let modal = FolderHistoryModal {
            folder_id: "test".to_string(),
            folder_label: "Test".to_string(),
            entries: vec![FolderHistoryEntry {
                timestamp: SystemTime::now(),
                event_type: "ItemFinished".to_string(),
                file_path: "file.txt".to_string(),
                file_size: None,
            }],
            selected_index: 0,
            total_files_scanned: 0,
            loading: false,
            has_more: true,
            current_offset: 0,
            all_files_sorted: None,
        };

        let cloned = modal.clone();
        assert_eq!(modal.folder_id, cloned.folder_id);
        assert_eq!(modal.entries.len(), cloned.entries.len());
    }

    // ========================================
    // FOLDER HISTORY PAGINATION
    // ========================================

    #[test]
    fn test_folder_history_modal_initial_state() {
        let modal = FolderHistoryModal {
            folder_id: "test-folder".to_string(),
            folder_label: "Test Folder".to_string(),
            entries: vec![],
            selected_index: 0,
            total_files_scanned: 0,
            loading: false,
            has_more: true,
            current_offset: 0,
            all_files_sorted: None,
        };

        assert_eq!(modal.total_files_scanned, 0);
        assert!(!modal.loading);
        assert!(modal.has_more); // Initially assume more files exist
        assert_eq!(modal.current_offset, 0);
        assert!(modal.all_files_sorted.is_none()); // No cached files initially
    }

    #[test]
    fn test_pagination_state_updates() {
        use std::time::SystemTime;

        let mut modal = FolderHistoryModal {
            folder_id: "test-folder".to_string(),
            folder_label: "Test Folder".to_string(),
            entries: vec![],
            selected_index: 0,
            total_files_scanned: 0,
            loading: false,
            has_more: true,
            current_offset: 0,
            all_files_sorted: None,
        };

        // Simulate loading first batch
        modal.loading = true;
        assert!(modal.loading);

        // Simulate batch loaded
        modal.entries.push(FolderHistoryEntry {
            timestamp: SystemTime::now(),
            event_type: "Modified".to_string(),
            file_path: "file1.txt".to_string(),
            file_size: Some(1024),
        });
        modal.total_files_scanned = 100;
        modal.current_offset = 100;
        modal.loading = false;
        modal.has_more = true;

        assert_eq!(modal.entries.len(), 1);
        assert_eq!(modal.total_files_scanned, 100);
        assert_eq!(modal.current_offset, 100);
        assert!(!modal.loading);
        assert!(modal.has_more);
    }

    #[test]
    fn test_has_more_detection() {
        let mut modal = FolderHistoryModal {
            folder_id: "test-folder".to_string(),
            folder_label: "Test Folder".to_string(),
            entries: vec![],
            selected_index: 0,
            total_files_scanned: 50,
            loading: false,
            has_more: true,
            current_offset: 0,
            all_files_sorted: None,
        };

        // Simulate final batch with less than 100 files
        modal.has_more = false;

        assert!(!modal.has_more);
        assert_eq!(modal.total_files_scanned, 50);
    }
}
