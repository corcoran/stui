//! Pure Application Model - Elm Architecture
//!
//! This module defines the pure, cloneable state for the application.
//! The Model is organized into focused sub-models for maintainability:
//!
//! - **SyncthingModel**: Syncthing API data (folders, devices, statuses)
//! - **NavigationModel**: Breadcrumb trail, focus, selection
//! - **UiModel**: User preferences, dialogs, popups
//! - **PerformanceModel**: Loading tracking, metrics, operations
//!
//! Key principles:
//! - Clone + Debug + PartialEq: Can snapshot and compare state
//! - No services: All I/O lives in Runtime
//! - Pure accessors: Helper methods are side-effect free
//! - Serializable: Can save/restore app state

pub mod navigation;
pub mod pending;
pub mod performance;
pub mod syncthing;
pub mod types;
pub mod ui;

pub use navigation::NavigationModel;
pub use pending::PendingChanges;
pub use performance::PerformanceModel;
pub use syncthing::SyncthingModel;
pub use types::*;
pub use ui::{TerminalRequest, Toast, ToastKind, UiModel};

/// Root application model composed of focused sub-models
#[derive(Clone, Debug)]
pub struct Model {
    /// Syncthing API data (folders, devices, statuses)
    pub syncthing: SyncthingModel,

    /// Navigation state (breadcrumbs, focus, selection)
    pub navigation: NavigationModel,

    /// UI preferences and popups
    pub ui: UiModel,

    /// Performance tracking and operational state
    pub performance: PerformanceModel,

    /// Local actions awaiting Syncthing's confirmation
    pub pending: PendingChanges,
}

impl Model {
    /// Create initial model with default settings
    pub fn new(vim_mode: bool) -> Self {
        Self {
            syncthing: SyncthingModel::new(),
            navigation: NavigationModel::new(),
            ui: UiModel::new(vim_mode),
            performance: PerformanceModel::new(),
            pending: PendingChanges::default(),
        }
    }

    /// Replace the folder list with `folders` in Syncthing's config order, ordered by group,
    /// keeping the selection on the same folder id. A selected folder that's gone selects
    /// the first folder, or nothing when empty.
    pub fn set_folders(&mut self, folders: Vec<crate::api::Folder>) {
        self.syncthing.folder_config_order = folders.iter().map(|f| f.id.clone()).collect();
        self.reorder_folders(folders);
    }

    /// Mark one folder paused or resumed
    pub fn set_folder_paused(&mut self, folder_id: &str, paused: bool) {
        if let Some(folder) = self
            .syncthing
            .folders
            .iter_mut()
            .find(|f| f.id == folder_id)
        {
            folder.paused = paused;
        }
    }

    /// Set one folder's group, regrouping the list from Syncthing's config order
    pub fn set_folder_group(&mut self, folder_id: &str, group: &str) {
        let mut folders = self.syncthing.folders.clone();
        if let Some(folder) = folders.iter_mut().find(|f| f.id == folder_id) {
            folder.group = Some(group.to_string());
        }
        let order = &self.syncthing.folder_config_order;
        folders.sort_by_key(|f| {
            order
                .iter()
                .position(|id| *id == f.id)
                .unwrap_or(usize::MAX)
        });
        self.reorder_folders(folders);
    }

    /// Replace one folder's versioning
    pub fn set_folder_versioning(&mut self, folder_id: &str, versioning: crate::api::Versioning) {
        if let Some(folder) = self
            .syncthing
            .folders
            .iter_mut()
            .find(|f| f.id == folder_id)
        {
            folder.versioning = versioning;
        }
    }

    fn reorder_folders(&mut self, folders: Vec<crate::api::Folder>) {
        let selected_id = self.selected_folder().map(|f| f.id.clone());
        let had_selection = self.navigation.folders_state_selection.is_some();
        self.syncthing.folders = crate::logic::folder_groups::order_by_group(folders);
        self.navigation.folders_state_selection = match selected_id {
            Some(id) => self
                .syncthing
                .folders
                .iter()
                .position(|f| f.id == id)
                .or((!self.syncthing.folders.is_empty()).then_some(0)),
            None if had_selection && !self.syncthing.folders.is_empty() => Some(0),
            None => None,
        };
    }

    /// Get currently selected folder (if any)
    pub fn selected_folder(&self) -> Option<&crate::api::Folder> {
        self.navigation
            .folders_state_selection
            .and_then(|idx| self.syncthing.folders.get(idx))
    }

    /// Get current breadcrumb level (if any)
    pub fn current_level(&self) -> Option<&BreadcrumbLevel> {
        self.navigation.current_level()
    }

    /// Check if system is idle (no user input for 300ms)
    pub fn is_idle(&self) -> bool {
        self.performance.is_idle()
    }

    /// Check if any modal dialog is showing
    pub fn has_modal(&self) -> bool {
        self.ui.has_modal()
    }

    /// Get folder by ID from Syncthing model
    pub fn get_folder(&self, folder_id: &str) -> Option<&crate::api::Folder> {
        self.syncthing.get_folder(folder_id)
    }

    /// Get folder status by ID
    pub fn get_folder_status(&self, folder_id: &str) -> Option<&crate::api::FolderStatus> {
        self.syncthing.get_folder_status(folder_id)
    }

    /// Get summary of local state (total files, dirs, bytes)
    pub fn get_local_state_summary(&self) -> (u64, u64, u64) {
        self.syncthing.get_local_state_summary()
    }

    /// Record user action (for idle detection)
    pub fn record_user_action(&mut self) {
        self.performance.record_user_action();
    }

    /// Close all modal dialogs
    pub fn close_all_modals(&mut self) {
        self.ui.close_all_modals();
    }

    /// Check if toast should be dismissed
    pub fn should_dismiss_toast(&self) -> bool {
        self.ui.should_dismiss_toast()
    }

    /// Dismiss toast message
    pub fn dismiss_toast(&mut self) {
        self.ui.dismiss_toast();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================
    // SET FOLDERS
    // ========================================

    fn gf(id: &str, group: Option<&str>) -> crate::api::Folder {
        let mut json = serde_json::json!({
            "id": id, "label": id, "path": "/data", "paused": false, "type": "sendreceive"
        });
        if let Some(group) = group {
            json["group"] = serde_json::json!(group);
        }
        serde_json::from_value(json).unwrap()
    }

    fn folder_ids(model: &Model) -> Vec<String> {
        model
            .syncthing
            .folders
            .iter()
            .map(|f| f.id.clone())
            .collect()
    }

    #[test]
    fn test_set_folders_orders_and_keeps_selected_id() {
        let mut model = Model::new(false);
        let folders = vec![
            gf("docs", Some("")),
            gf("media", Some("")),
            gf("projects", Some("Work")),
        ];
        model.syncthing.folders = folders.clone();
        model.navigation.folders_state_selection = Some(1);

        model.set_folders(folders);

        assert_eq!(folder_ids(&model), ["projects", "docs", "media"]);
        assert_eq!(model.navigation.folders_state_selection, Some(2));
    }

    #[test]
    fn test_set_folders_selected_folder_removed_selects_first() {
        let mut model = Model::new(false);
        model.syncthing.folders = vec![gf("docs", None), gf("media", None)];
        model.navigation.folders_state_selection = Some(1);

        model.set_folders(vec![gf("docs", None), gf("projects", None)]);

        assert_eq!(model.navigation.folders_state_selection, Some(0));
    }

    #[test]
    fn test_set_folders_empty_clears_selection() {
        let mut model = Model::new(false);
        model.syncthing.folders = vec![gf("docs", None)];
        model.navigation.folders_state_selection = Some(0);

        model.set_folders(vec![]);

        assert_eq!(model.navigation.folders_state_selection, None);
    }

    #[test]
    fn test_set_folder_group_keeps_config_order_within_group() {
        let mut model = Model::new(false);
        model.set_folders(vec![
            gf("docs", Some("")),
            gf("media", Some("")),
            gf("photos", Some("")),
            gf("vault", Some("")),
        ]);
        model.navigation.folders_state_selection = Some(2);

        model.set_folder_group("photos", "Work");
        assert_eq!(folder_ids(&model), ["photos", "docs", "media", "vault"]);
        assert_eq!(model.navigation.folders_state_selection, Some(0));

        model.set_folder_group("photos", "");
        assert_eq!(folder_ids(&model), ["docs", "media", "photos", "vault"]);
        assert_eq!(model.navigation.folders_state_selection, Some(2));
    }

    #[test]
    fn test_set_folders_without_selection_stays_unselected() {
        let mut model = Model::new(false);
        model.set_folders(vec![gf("docs", None)]);
        assert_eq!(model.navigation.folders_state_selection, None);
    }

    #[test]
    fn test_model_creation() {
        let model = Model::new(false);
        assert_eq!(model.syncthing.folders.len(), 0);
        assert_eq!(model.navigation.focus_level, 0);
        assert!(!model.ui.vim_mode);
        assert!(model.performance.prefetch_enabled);
    }

    #[test]
    fn test_model_is_cloneable() {
        let model = Model::new(false);
        let _cloned = model.clone();
    }

    #[test]
    fn test_selected_folder() {
        let model = Model::new(false);
        assert!(model.selected_folder().is_none());
    }

    #[test]
    fn test_current_level() {
        let model = Model::new(false);
        assert!(model.current_level().is_none());
    }

    #[test]
    fn test_has_modal() {
        let mut model = Model::new(false);
        assert!(!model.has_modal());

        model.ui.confirm_action = Some(ConfirmAction::Revert {
            folder_id: "test".to_string(),
            changed_files: vec![],
        });
        assert!(model.has_modal());
    }

    #[test]
    fn test_toast() {
        let mut model = Model::new(false);
        assert!(model.ui.toast.is_none());

        model.ui.show_info("Test");
        assert!(model.ui.toast.is_some());

        model.dismiss_toast();
        assert!(model.ui.toast.is_none());
    }

    #[test]
    fn test_set_folder_versioning_updates_only_that_folder() {
        let mut model = Model::new(false);
        model.syncthing.folders = vec![gf("docs", None), gf("media", None)];

        let versioning = crate::api::Versioning {
            versioning_type: "trashcan".to_string(),
            ..Default::default()
        };
        model.set_folder_versioning("media", versioning.clone());

        assert_eq!(model.syncthing.folders[0].versioning.versioning_type, "");
        assert_eq!(model.syncthing.folders[1].versioning, versioning);
    }

    #[test]
    fn test_vim_command_state() {
        let model = Model::new(false);
        assert_eq!(model.ui.vim_command_state, VimCommandState::None);
    }
}
