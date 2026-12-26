//! Saved versions: fetching and holding a folder's `/rest/folder/versions`

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::App;
use crate::api::{FileVersion, Folder, VersionsError};
use crate::logic::display::level_sort_states;
use crate::logic::need_paging::out_of_sync_dir_prefixes;
use crate::logic::pending::Observation;
use crate::logic::sync_states::breadcrumb_item_path;
use crate::logic::versioning::versions_location;
use crate::logic::versions::{
    FilteredLevel, UndeleteOutcome, filter_level, list_time, listable, newest_first, newest_time,
    paths_below, sort_rows, version_paths,
};
use crate::model::pending::{PATH_DEADLINE, PendingKind};
use crate::model::syncthing::ConnectionState;
use crate::model::types::{
    ConfirmAction, PreviewDetailsRefetch, PreviewVersions, RestoreInFlight, UndeleteTarget,
    VersionsFilterState,
};
use crate::services::api::{ApiRequest, RestoreOutcome};

/// Wait after a change before refetching, so a burst of finished items costs one request
pub const VERSIONS_REFETCH_DELAY: Duration = Duration::from_secs(2);

/// What `apply_folder_versions` did with a reply
#[derive(Debug)]
pub enum VersionsReply {
    /// No entry for the folder, or the reply is for another generation
    Dropped,
    Stored,
    Failed(VersionsError),
}

/// What `v` in the breadcrumbs did
#[derive(Debug)]
pub enum VersionsToggle {
    /// The filter is on, from versions already held
    On,
    /// The filter is off
    Off,
    /// The filter waits for the versions it requested
    Loading,
    /// The filter was still waiting for versions and is off
    Cancelled,
    VersioningOff,
    External,
    Paused,
    NoVersions,
}

/// How a reply ended the versions filter's wait
#[derive(Debug)]
pub enum FilterReply {
    On,
    NoVersions,
    Failed(VersionsError),
}

impl App {
    /// Turn the versions filter on or off. Off, External and paused versioning are read from
    /// the folder config and send no request. With the folder's versions held the filter is on
    /// at once and they are fetched again; without them it waits for the fetch. A filter left
    /// on for another folder counts as off.
    pub fn toggle_versions_filter(&mut self) -> VersionsToggle {
        let shown = self
            .model
            .navigation
            .breadcrumb_trail
            .first()
            .map(|level| level.folder_id.as_str());
        let current = self
            .model
            .ui
            .versions_filter
            .as_ref()
            .map(|f| (Some(f.folder_id.as_str()) == shown, f.loading));
        match current {
            Some((true, true)) => {
                self.model.ui.versions_filter = None;
                return VersionsToggle::Cancelled;
            }
            Some((true, false)) => {
                self.clear_versions_filter(true, None);
                return VersionsToggle::Off;
            }
            Some((false, _)) => self.model.ui.versions_filter = None,
            None => {}
        }
        if self.model.navigation.focus_level == 0 {
            return VersionsToggle::Off;
        }
        let Some(folder) = self
            .model
            .navigation
            .breadcrumb_trail
            .first()
            .and_then(|level| {
                self.model
                    .syncthing
                    .folders
                    .iter()
                    .find(|f| f.id == level.folder_id)
            })
        else {
            return VersionsToggle::Off;
        };
        match folder.versioning.versioning_type.as_str() {
            "" => return VersionsToggle::VersioningOff,
            "external" => return VersionsToggle::External,
            _ if folder.paused => return VersionsToggle::Paused,
            _ => {}
        }
        let folder_id = folder.id.clone();
        let held_empty = self
            .model
            .syncthing
            .versions
            .get(&folder_id)
            .and_then(|v| v.by_path.as_ref())
            .map(|map| map.is_empty());
        self.request_folder_versions(&folder_id);
        if held_empty == Some(true) {
            return VersionsToggle::NoVersions;
        }

        if !self.model.ui.search_query.is_empty() || self.model.ui.search_mode {
            self.clear_search(Some("Search cleared - versions filter active"));
        }
        if self.model.ui.out_of_sync_filter.is_some() {
            self.clear_out_of_sync_filter(true, Some("Filter cleared - versions filter active"));
        }
        self.cancel_pending_toggle();

        let loading = held_empty.is_none();
        self.model.ui.versions_filter = Some(VersionsFilterState { folder_id, loading });
        if loading {
            VersionsToggle::Loading
        } else {
            self.apply_versions_filter();
            VersionsToggle::On
        }
    }

    /// Rebuild every level's rows from the held versions, sorted like the file list. Each
    /// level keeps its selected row by name, else selects its first row.
    pub fn apply_versions_filter(&mut self) {
        let Some(filter) = self
            .model
            .ui
            .versions_filter
            .as_ref()
            .filter(|f| !f.loading)
        else {
            return;
        };
        let Some(map) = self
            .model
            .syncthing
            .versions
            .get(&filter.folder_id)
            .and_then(|v| v.by_path.as_ref())
        else {
            return;
        };
        let dir_prefixes = out_of_sync_dir_prefixes(map.keys());
        let (mode, reverse) = (self.model.ui.sort_mode, self.model.ui.sort_reverse);
        for level in &mut self.model.navigation.breadcrumb_trail {
            if level.folder_id != filter.folder_id {
                continue;
            }
            let selected = level.selected_item().map(|item| item.name.clone());
            let FilteredLevel { mut rows, deleted } =
                filter_level(&level.items, level.prefix.as_deref(), map, &dir_prefixes);
            let states = level_sort_states(&self.model.syncthing, level, &self.model.pending);
            sort_rows(&mut rows, &deleted, mode, reverse, &states);
            level.filtered_items = Some(rows);
            level.deleted_rows = deleted;
            Self::restore_selection_in_filtered_items(level, selected);
        }
    }

    /// Turn the versions filter off. A level opened from a deleted directory row doesn't exist
    /// without the filter, so the trail is cut before the first such level and focus moves to
    /// the deepest level left.
    pub fn clear_versions_filter(&mut self, preserve_selection: bool, toast: Option<&str>) {
        self.model.ui.versions_filter = None;
        let nav = &mut self.model.navigation;
        let trail = &nav.breadcrumb_trail;
        let cut = (1..trail.len()).find(|&i| {
            let parent = &trail[i - 1];
            trail[i]
                .prefix
                .as_deref()
                .and_then(|p| p.strip_prefix(parent.prefix.as_deref().unwrap_or("")))
                .is_some_and(|rest| parent.deleted_rows.contains(rest.trim_end_matches('/')))
        });
        if let Some(cut) = cut {
            nav.breadcrumb_trail.truncate(cut);
            nav.focus_level = nav.focus_level.min(cut);
        }
        for level in &mut nav.breadcrumb_trail {
            let selected = level
                .selected_item()
                .filter(|_| preserve_selection)
                .map(|item| item.name.clone());
            level.filtered_items = None;
            level.deleted_rows.clear();
            Self::restore_selection_in_filtered_items(level, selected);
        }
        if let Some(msg) = toast {
            self.model.ui.show_info(msg.to_string());
        }
    }

    /// End the filter's wait for `folder_id`'s versions: `On` once they arrive, `NoVersions`
    /// or `Failed` with the filter off. A stored reply while the filter is on refilters.
    pub fn finish_versions_filter(
        &mut self,
        folder_id: &str,
        reply: &VersionsReply,
    ) -> Option<FilterReply> {
        let loading = match &self.model.ui.versions_filter {
            Some(filter) if filter.folder_id == folder_id => filter.loading,
            _ => return None,
        };
        match reply {
            VersionsReply::Dropped => None,
            VersionsReply::Stored if !loading => {
                self.apply_versions_filter();
                None
            }
            VersionsReply::Failed(_) if !loading => None,
            VersionsReply::Stored => {
                let empty = self
                    .model
                    .syncthing
                    .versions
                    .get(folder_id)
                    .and_then(|v| v.by_path.as_ref())
                    .is_none_or(|map| map.is_empty());
                if empty {
                    self.model.ui.versions_filter = None;
                    return Some(FilterReply::NoVersions);
                }
                if let Some(filter) = &mut self.model.ui.versions_filter {
                    filter.loading = false;
                }
                self.apply_versions_filter();
                Some(FilterReply::On)
            }
            VersionsReply::Failed(error) => {
                self.model.ui.versions_filter = None;
                Some(FilterReply::Failed(error.clone()))
            }
        }
    }

    /// Fetch the versions of a folder opened in the breadcrumbs, when Syncthing can list them
    pub fn start_folder_versions(&mut self, folder_id: &str) {
        if self
            .model
            .syncthing
            .folders
            .iter()
            .any(|f| f.id == folder_id && listable(f))
        {
            self.request_folder_versions(folder_id);
        }
    }

    /// Schedule a refetch of a held folder's versions `VERSIONS_REFETCH_DELAY` after `now`,
    /// replacing any earlier schedule
    pub fn note_versions_changed(&mut self, folder_id: &str, now: Instant) {
        if let Some(entry) = self.model.syncthing.versions.get_mut(folder_id) {
            entry.refetch_at = Some(now + VERSIONS_REFETCH_DELAY);
        }
    }

    /// Forget every folder's versions; replies still in flight are dropped on arrival
    pub fn drop_folder_versions(&mut self) {
        self.model.syncthing.versions.clear();
    }

    /// Fetch a folder's versions. While a fetch is in flight this queues one more instead.
    pub fn request_folder_versions(&mut self, folder_id: &str) {
        let syncthing = &mut self.model.syncthing;
        let entry = syncthing.versions.entry(folder_id.to_string()).or_default();
        if entry.in_flight {
            entry.queued = true;
            return;
        }
        syncthing.versions_generation += 1;
        let generation = syncthing.versions_generation;
        entry.generation = generation;
        entry.in_flight = true;
        let _ = self.api_tx.send(ApiRequest::GetFolderVersions {
            folder_id: folder_id.to_string(),
            generation,
        });
    }

    /// Store a reply for the request in flight and send a queued fetch
    pub fn apply_folder_versions(
        &mut self,
        folder_id: &str,
        generation: u64,
        result: Result<HashMap<String, Vec<FileVersion>>, VersionsError>,
    ) -> VersionsReply {
        let Some(entry) = self.model.syncthing.versions.get_mut(folder_id) else {
            return VersionsReply::Dropped;
        };
        if entry.generation != generation {
            return VersionsReply::Dropped;
        }
        entry.in_flight = false;
        let reply = match result {
            Ok(map) => {
                entry.by_path = Some(newest_first(map));
                VersionsReply::Stored
            }
            Err(e) => VersionsReply::Failed(e),
        };
        if std::mem::take(&mut entry.queued) {
            self.request_folder_versions(folder_id);
        }
        if matches!(reply, VersionsReply::Stored) {
            self.refresh_preview_versions(folder_id);
        }
        reply
    }

    /// Rebuild the open preview's version list from newly stored versions. A preview on
    /// Current (or without a list) keeps showing Current; one showing a version is left alone.
    /// A list that has Current keeps it, even while the focused level marks the file deleted
    /// (a restored file stays so until the level is relisted).
    fn refresh_preview_versions(&mut self, folder_id: &str) {
        let Some(popup) = self.model.ui.file_info_popup.as_ref() else {
            return;
        };
        if popup.folder_id != folder_id
            || popup
                .versions
                .as_ref()
                .is_some_and(|v| v.selected.is_some())
        {
            return;
        }
        let Some(folder) = self.model.syncthing.get_folder(folder_id) else {
            return;
        };
        let had_current = popup.versions.as_ref().is_some_and(|v| v.has_current);
        let mut rebuilt = self.preview_versions(folder, &popup.file_path);
        if had_current && let Some(versions) = rebuilt.as_mut() {
            versions.has_current = true;
            versions.selected = None;
        }
        if let Some(popup) = self.model.ui.file_info_popup.as_mut() {
            popup.versions = rebuilt;
        }
    }

    /// The saved versions held for `file_path`, for its preview. A file the focused level
    /// lists only as saved versions has no Current and opens on its newest version.
    pub(crate) fn preview_versions(
        &self,
        folder: &Folder,
        file_path: &str,
    ) -> Option<PreviewVersions> {
        let entries = self
            .model
            .syncthing
            .versions
            .get(&folder.id)?
            .by_path
            .as_ref()?
            .get(file_path)
            .filter(|entries| !entries.is_empty())?;
        let nav = &self.model.navigation;
        let deleted = nav
            .focus_level
            .checked_sub(1)
            .and_then(|i| nav.breadcrumb_trail.get(i))
            .is_some_and(|level| {
                level.folder_id == folder.id
                    && file_path
                        .strip_prefix(level.prefix.as_deref().unwrap_or(""))
                        .is_some_and(|name| level.deleted_rows.contains(name))
            });
        let tilde = self
            .model
            .syncthing
            .system_status
            .as_ref()
            .and_then(|s| s.tilde.as_deref());
        Some(PreviewVersions {
            entries: entries.clone(),
            has_current: !deleted,
            selected: deleted.then_some(0),
            location: versions_location(&folder.versioning, &folder.path, tilde, &self.path_map),
            trash_can: folder.versioning.versioning_type == "trashcan",
        })
    }

    /// Move down the preview's version list (`older`: to the next older entry) or up (to the
    /// next newer one). The list reads `Current` (when the file exists), then the versions
    /// newest to oldest, and wraps at both ends. Returns whether the selection moved; a list
    /// of one entry never moves.
    pub async fn step_preview_version(&mut self, older: bool) -> bool {
        let Some(versions) = self
            .model
            .ui
            .file_info_popup
            .as_mut()
            .and_then(|popup| popup.versions.as_mut())
        else {
            return false;
        };
        let offset = usize::from(versions.has_current);
        let len = versions.entries.len() + offset;
        if len < 2 {
            return false;
        }
        // Position in the list: 0 is Current when there is one
        let position = match versions.selected {
            Some(i) => i + offset,
            None => 0,
        };
        let next = if older {
            (position + 1) % len
        } else {
            (position + len - 1) % len
        };
        versions.selected = next.checked_sub(offset);
        self.load_preview_entry().await;
        true
    }

    /// Name and directory flag of the focused level's selected row when it exists only as
    /// saved versions
    pub fn selected_deleted_row(&self) -> Option<(String, bool)> {
        let level = self
            .model
            .navigation
            .focus_level
            .checked_sub(1)
            .and_then(|i| self.model.navigation.breadcrumb_trail.get(i))?;
        let item = level.selected_item()?;
        level.deleted_rows.contains(&item.name).then(|| {
            (
                item.name.clone(),
                item.item_type == "FILE_INFO_TYPE_DIRECTORY",
            )
        })
    }

    /// Where the selected deleted row is stored on this machine: a file's newest version
    /// (the first of its `version_paths` that exists), a directory's path under the versions
    /// location. `None` when the location is not mapped to this machine.
    pub fn deleted_row_host_path(&self) -> Option<String> {
        let (name, is_dir) = self.selected_deleted_row()?;
        let level = self
            .model
            .navigation
            .breadcrumb_trail
            .get(self.model.navigation.focus_level.checked_sub(1)?)?;
        let folder = self.model.syncthing.get_folder(&level.folder_id)?;
        let tilde = self
            .model
            .syncthing
            .system_status
            .as_ref()
            .and_then(|s| s.tilde.as_deref());
        let location = versions_location(&folder.versioning, &folder.path, tilde, &self.path_map);
        let root = location.host?;
        let root = root.trim_end_matches('/');
        let path = format!("{}{}", level.prefix.as_deref().unwrap_or(""), name);
        if is_dir {
            return Some(format!("{root}/{path}"));
        }
        let newest = self
            .model
            .syncthing
            .versions
            .get(&folder.id)
            .and_then(|v| v.by_path.as_ref())
            .and_then(|by_path| by_path.get(&path))
            .and_then(|entries| entries.first());
        let Some(newest) = newest else {
            return Some(format!("{root}/{path}"));
        };
        let candidates = version_paths(&path, &newest.version_time);
        let found = candidates
            .iter()
            .find(|rel| std::path::Path::new(&format!("{root}/{rel}")).exists())
            .or_else(|| candidates.first())?;
        Some(format!("{root}/{found}"))
    }

    /// The selected deleted row of the focused level as an undelete target; `None` for any
    /// other row or while the folder's versions aren't held
    pub fn undelete_target(&self) -> Option<UndeleteTarget> {
        let (name, is_dir) = self.selected_deleted_row()?;
        let nav = &self.model.navigation;
        let level = nav.breadcrumb_trail.get(nav.focus_level.checked_sub(1)?)?;
        let map = self
            .model
            .syncthing
            .versions
            .get(&level.folder_id)?
            .by_path
            .as_ref()?;
        let path = breadcrumb_item_path(level.prefix.as_deref(), &name);
        let (label, paths, saved) = if is_dir {
            (format!("{name}/"), paths_below(map, &path), None)
        } else {
            let saved =
                newest_time(map, &path).map(|time| list_time(time, &jiff::ZonedDateTime::now()));
            (name, vec![path.clone()], saved)
        };
        Some(UndeleteTarget {
            folder_id: level.folder_id.clone(),
            path,
            label,
            is_dir,
            paths,
            saved,
        })
    }

    /// Whether an undelete or the preview's restore is running for `path` or a path below it
    pub fn restore_running_at_or_below(&self, folder_id: &str, path: &str) -> bool {
        let below = format!("{path}/");
        self.model.pending.undeleting_at_or_below(folder_id, path)
            || self.model.ui.restore_in_flight.as_ref().is_some_and(|f| {
                f.folder_id == folder_id && (f.path == path || f.path.starts_with(&below))
            })
    }

    /// Mark the row and each of the target's paths as undeleting and send the request
    pub fn start_undelete(&mut self, target: &UndeleteTarget) {
        let row = std::iter::once(&target.path).filter(|p| !target.paths.contains(p));
        for path in row.chain(&target.paths) {
            self.record_pending(&target.folder_id, path, PendingKind::Undeleting);
        }
        let receive_only = self
            .model
            .syncthing
            .get_folder(&target.folder_id)
            .is_some_and(|f| f.folder_type == "receiveonly");
        let _ = self.api_tx.send(ApiRequest::UndeleteFromVersions {
            folder_id: target.folder_id.clone(),
            path: target.path.clone(),
            is_dir: target.is_dir,
            receive_only,
        });
    }

    /// Apply an undelete's reply to the `Undeleting` changes at or below `path`: present paths
    /// are confirmed, other restored paths (every path when Syncthing didn't answer) get
    /// `PATH_DEADLINE` from now, and the rest (skipped, failed, never posted, or all of them
    /// when the request failed) are dropped. When anything may have been restored, the row's
    /// own change gets `PATH_DEADLINE` even when it is present and its level is listed again,
    /// so the row stays 🔄 until a listing shows it. Always refetches the folder's versions and
    /// status.
    pub fn finish_undelete(&mut self, folder_id: &str, path: &str, outcome: &UndeleteOutcome) {
        let now = Instant::now();
        let below = format!("{path}/");
        let undeleting: Vec<String> = self
            .model
            .pending
            .in_folder(folder_id)
            .filter(|(p, change)| {
                change.kind == PendingKind::Undeleting && (*p == path || p.starts_with(&below))
            })
            .map(|(p, _)| p.to_string())
            .collect();
        let (restored, present): (HashSet<&str>, HashSet<&str>) = match outcome {
            UndeleteOutcome::Done(result) => (
                result.restored.iter().map(String::as_str).collect(),
                result.present.iter().map(String::as_str).collect(),
            ),
            UndeleteOutcome::Failed(_) | UndeleteOutcome::NoAnswer(_) => Default::default(),
        };
        let no_answer = matches!(outcome, UndeleteOutcome::NoAnswer(_));
        let restored_any = no_answer || !restored.is_empty();
        for p in &undeleting {
            if restored_any && p == path {
                self.model
                    .pending
                    .set_deadline(folder_id, p, now + PATH_DEADLINE);
            } else if present.contains(p.as_str()) {
                let listed = Observation::Listed {
                    present: true,
                    requested_at: now,
                };
                self.observe_path(folder_id, p, listed);
            } else if no_answer || restored.contains(p.as_str()) {
                self.model
                    .pending
                    .set_deadline(folder_id, p, now + PATH_DEADLINE);
            } else {
                self.observe_path(folder_id, p, Observation::ActionFailed);
            }
        }
        if restored_any {
            self.relist_level_of(folder_id, path);
        }
        self.request_folder_versions(folder_id);
        let _ = self.api_tx.send(ApiRequest::GetFolderStatus {
            folder_id: folder_id.to_string(),
            requested_at: now,
        });
    }

    /// Send the restore a confirmation asked for. Does nothing while another restore runs.
    pub fn start_restore(&mut self, action: &ConfirmAction) {
        let ConfirmAction::RestoreVersion {
            folder_id,
            path,
            name,
            version_time,
            saved,
            trash_can_nested,
            ..
        } = action
        else {
            return;
        };
        if self.model.ui.restore_in_flight.is_some() {
            return;
        }
        self.model.ui.restore_in_flight = Some(RestoreInFlight {
            folder_id: folder_id.clone(),
            path: path.clone(),
            name: name.clone(),
            saved: saved.clone(),
            version_time: version_time.clone(),
            trash_can_nested: *trash_can_nested,
        });
        let _ = self.api_tx.send(ApiRequest::RestoreVersion {
            folder_id: folder_id.clone(),
            path: path.clone(),
            version_time: version_time.clone(),
        });
    }

    /// End the restore of `path` in `folder_id` and return it; `None` when it isn't the one
    /// in flight. Restored rescans the path, refetches the folder's versions and moves an open
    /// preview of the file to Current. Gone refetches the versions and moves an open preview
    /// with a current file to Current. Failed rescans the path and refetches the versions but
    /// leaves the preview as it is.
    pub fn finish_restore(
        &mut self,
        folder_id: &str,
        path: &str,
        outcome: &RestoreOutcome,
    ) -> Option<RestoreInFlight> {
        let flight = self
            .model
            .ui
            .restore_in_flight
            .take_if(|f| f.folder_id == folder_id && f.path == path)?;
        if matches!(outcome, RestoreOutcome::Failed(_)) {
            self.rescan_paths(folder_id, vec![path.to_string()]);
            self.request_folder_versions(folder_id);
            return Some(flight);
        }
        let restored = matches!(outcome, RestoreOutcome::Restored);
        if restored {
            self.rescan_paths(folder_id, vec![path.to_string()]);
        }
        self.request_folder_versions(folder_id);
        let Some(popup) = self
            .model
            .ui
            .file_info_popup
            .as_mut()
            .filter(|p| p.folder_id == folder_id && p.file_path == path)
        else {
            return Some(flight);
        };
        let Some(versions) = popup.versions.as_mut() else {
            return Some(flight);
        };
        if !restored && !versions.has_current {
            return Some(flight);
        }
        versions.has_current = true;
        versions.selected = None;
        if restored {
            let restored_entry = versions
                .entries
                .iter()
                .find(|v| v.version_time == flight.version_time)
                .map(|v| (v.size, v.mod_time.clone()));
            if let Some((size, mod_time)) = restored_entry {
                popup.browse_item.size = size;
                popup.browse_item.mod_time = mod_time;
            }
            popup.file_details = None;
            self.model.ui.preview_details_refetch = Some(PreviewDetailsRefetch {
                folder_id: folder_id.to_string(),
                path: path.to_string(),
                rescanned: false,
            });
        }
        self.model.ui.preview_reload_pending = true;
        if restored {
            let nav = &mut self.model.navigation;
            if let Some(level) = nav
                .focus_level
                .checked_sub(1)
                .and_then(|i| nav.breadcrumb_trail.get_mut(i))
                .filter(|level| level.folder_id == folder_id)
                && let Some(name) = path.strip_prefix(level.prefix.as_deref().unwrap_or(""))
            {
                level.deleted_rows.remove(name);
            }
        }
        Some(flight)
    }

    /// Read the preview's entry again when a restore reply asked for it
    pub async fn load_pending_preview_entry(&mut self) {
        if std::mem::take(&mut self.model.ui.preview_reload_pending) {
            self.load_preview_entry().await;
        }
    }

    /// Fetch the preview's sync details once the rescan after a restore has returned, since
    /// only then do they describe the restored file. Dropped when the preview moved on.
    pub async fn load_pending_preview_details(&mut self) {
        if !self
            .model
            .ui
            .preview_details_refetch
            .as_ref()
            .is_some_and(|r| r.rescanned)
        {
            return;
        }
        let Some(refetch) = self.model.ui.preview_details_refetch.take() else {
            return;
        };
        let shows_file = self
            .model
            .ui
            .file_info_popup
            .as_ref()
            .is_some_and(|p| p.folder_id == refetch.folder_id && p.file_path == refetch.path);
        if !shows_file {
            return;
        }
        let details = self
            .client
            .get_file_info(&refetch.folder_id, &refetch.path)
            .await
            .ok();
        if let Some(popup) = self
            .model
            .ui
            .file_info_popup
            .as_mut()
            .filter(|p| p.folder_id == refetch.folder_id && p.file_path == refetch.path)
        {
            popup.file_details = details;
        }
    }

    /// While connected, send each fetch whose `refetch_at` has passed. The first poll after
    /// a disconnect fetches every held folder, since changes made meanwhile sent no event.
    pub fn poll_folder_versions(&mut self, now: Instant) {
        if self.model.syncthing.connection_state != ConnectionState::Connected {
            self.model.syncthing.versions_missed_connection = true;
            return;
        }
        if std::mem::take(&mut self.model.syncthing.versions_missed_connection) {
            let held: Vec<String> = self.model.syncthing.versions.keys().cloned().collect();
            for folder_id in held {
                self.request_folder_versions(&folder_id);
            }
        }
        let due: Vec<String> = self
            .model
            .syncthing
            .versions
            .iter_mut()
            .filter(|(_, v)| v.refetch_at.is_some_and(|at| at <= now))
            .map(|(id, v)| {
                v.refetch_at = None;
                id.clone()
            })
            .collect();
        for folder_id in due {
            self.request_folder_versions(&folder_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::VersionsReply;
    use crate::App;
    use crate::api::{FileVersion, VersionsError};
    use crate::handlers::handle_api_response;
    use crate::model::syncthing::ConnectionState;
    use crate::services::api::{ApiRequest, ApiResponse};
    use crate::test_support::create_test_app_with_api_rx;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc::UnboundedReceiver;

    fn setup() -> (App, UnboundedReceiver<ApiRequest>) {
        let (mut app, rx) = create_test_app_with_api_rx();
        app.model.syncthing.connection_state = ConnectionState::Connected;
        (app, rx)
    }

    fn version(time: &str) -> FileVersion {
        FileVersion {
            version_time: time.to_string(),
            mod_time: time.to_string(),
            size: 1,
        }
    }

    fn map() -> HashMap<String, Vec<FileVersion>> {
        HashMap::from([(
            "a.txt".to_string(),
            vec![
                version("2026-01-01T10:00:00Z"),
                version("2026-01-02T10:00:00Z"),
            ],
        )])
    }

    /// Folder id and generation of the next queued versions request
    fn sent_versions(rx: &mut UnboundedReceiver<ApiRequest>) -> Option<(String, u64)> {
        match rx.try_recv().ok()? {
            ApiRequest::GetFolderVersions {
                folder_id,
                generation,
            } => Some((folder_id, generation)),
            other => panic!("unexpected request {other:?}"),
        }
    }

    /// Entry for `f1` holding `map()` with its request consumed
    fn loaded() -> (App, UnboundedReceiver<ApiRequest>) {
        let (mut app, mut rx) = setup();
        app.request_folder_versions("f1");
        sent_versions(&mut rx);
        app.apply_folder_versions("f1", 1, Ok(map()));
        (app, rx)
    }

    #[test]
    fn test_request_sends_with_new_generation() {
        let (mut app, mut rx) = setup();
        app.request_folder_versions("f1");
        assert_eq!(sent_versions(&mut rx), Some(("f1".to_string(), 1)));
        let entry = &app.model.syncthing.versions["f1"];
        assert!(entry.in_flight);
        assert_eq!(entry.generation, 1);
        assert_eq!(app.model.syncthing.versions_generation, 1);
    }

    #[test]
    fn test_request_while_in_flight_queues_one() {
        let (mut app, mut rx) = setup();
        app.request_folder_versions("f1");
        app.request_folder_versions("f1");
        assert_eq!(sent_versions(&mut rx), Some(("f1".to_string(), 1)));
        assert_eq!(sent_versions(&mut rx), None);
        assert!(app.model.syncthing.versions["f1"].queued);

        app.apply_folder_versions("f1", 1, Ok(map()));
        assert_eq!(sent_versions(&mut rx), Some(("f1".to_string(), 2)));
        assert_eq!(sent_versions(&mut rx), None);
        assert!(!app.model.syncthing.versions["f1"].queued);
    }

    #[test]
    fn test_reply_stores_newest_first() {
        let (app, _rx) = loaded();
        let entry = &app.model.syncthing.versions["f1"];
        assert!(!entry.in_flight);
        let list = &entry.by_path.as_ref().unwrap()["a.txt"];
        assert_eq!(list[0].version_time, "2026-01-02T10:00:00Z");
    }

    #[test]
    fn test_reply_with_other_generation_is_dropped() {
        let (mut app, mut rx) = setup();
        app.request_folder_versions("f1");
        sent_versions(&mut rx);
        let reply = app.apply_folder_versions("f1", 7, Ok(map()));
        assert!(matches!(reply, VersionsReply::Dropped));
        let entry = &app.model.syncthing.versions["f1"];
        assert!(entry.by_path.is_none());
        assert!(entry.in_flight);
    }

    #[test]
    fn test_reply_without_entry_is_dropped() {
        let (mut app, _rx) = setup();
        let reply = app.apply_folder_versions("nope", 1, Ok(map()));
        assert!(matches!(reply, VersionsReply::Dropped));
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[test]
    fn test_error_keeps_held_versions() {
        let (mut app, mut rx) = loaded();
        app.request_folder_versions("f1");
        sent_versions(&mut rx);
        let reply = app.apply_folder_versions("f1", 2, Err(VersionsError::Paused));
        assert!(matches!(
            reply,
            VersionsReply::Failed(VersionsError::Paused)
        ));
        let entry = &app.model.syncthing.versions["f1"];
        assert!(entry.by_path.is_some());
        assert!(!entry.in_flight);
    }

    #[test]
    fn test_poll_sends_due_refetch() {
        let (mut app, mut rx) = loaded();
        let now = Instant::now();
        app.model
            .syncthing
            .versions
            .get_mut("f1")
            .unwrap()
            .refetch_at = Some(now - Duration::from_secs(1));
        app.poll_folder_versions(now);
        assert_eq!(sent_versions(&mut rx), Some(("f1".to_string(), 2)));
        assert_eq!(sent_versions(&mut rx), None);
        assert!(app.model.syncthing.versions["f1"].refetch_at.is_none());
    }

    #[test]
    fn test_poll_waits_until_due() {
        let (mut app, mut rx) = loaded();
        let now = Instant::now();
        app.model
            .syncthing
            .versions
            .get_mut("f1")
            .unwrap()
            .refetch_at = Some(now + Duration::from_secs(1));
        app.poll_folder_versions(now);
        assert_eq!(sent_versions(&mut rx), None);
        assert!(app.model.syncthing.versions["f1"].refetch_at.is_some());
    }

    #[test]
    fn test_poll_pauses_while_disconnected() {
        let (mut app, mut rx) = loaded();
        let now = Instant::now();
        app.model
            .syncthing
            .versions
            .get_mut("f1")
            .unwrap()
            .refetch_at = Some(now - Duration::from_secs(1));
        app.model.syncthing.connection_state = ConnectionState::Connecting {
            attempt: 1,
            last_error: None,
            next_retry_secs: 5,
        };
        app.poll_folder_versions(now);
        assert_eq!(sent_versions(&mut rx), None);
        assert!(app.model.syncthing.versions["f1"].refetch_at.is_some());
    }

    #[test]
    fn test_handler_applies_reply() {
        let (mut app, mut rx) = setup();
        app.request_folder_versions("f1");
        sent_versions(&mut rx);
        handle_api_response(
            &mut app,
            ApiResponse::FolderVersions {
                folder_id: "f1".to_string(),
                generation: 1,
                result: Ok(map()),
            },
        );
        assert!(app.model.syncthing.versions["f1"].by_path.is_some());
    }

    // ========================================
    // WHEN VERSIONS ARE FETCHED AND DROPPED
    // ========================================

    fn folder_of(id: &str, kind: &str, paused: bool) -> crate::api::Folder {
        serde_json::from_value(serde_json::json!({
            "id": id, "path": "/data/f", "paused": paused, "type": "sendreceive",
            "versioning": {"type": kind}
        }))
        .unwrap()
    }

    /// App with folder `f1` of the given versioning, selected, browsing answered by a stub
    async fn app_with(kind: &str, paused: bool) -> (App, UnboundedReceiver<ApiRequest>) {
        let url = crate::test_http::spawn_json_stub("[]").await;
        let (mut app, rx) = crate::test_support::create_test_app_at(&url);
        app.model.syncthing.connection_state = ConnectionState::Connected;
        app.model.set_folders(vec![folder_of("f1", kind, paused)]);
        app.model.navigation.folders_state_selection = Some(0);
        (app, rx)
    }

    fn versions_requests(rx: &mut UnboundedReceiver<ApiRequest>) -> usize {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|r| matches!(r, ApiRequest::GetFolderVersions { .. }))
            .count()
    }

    #[tokio::test]
    async fn test_opening_breadcrumbs_fetches_versions() {
        let (mut app, mut rx) = app_with("simple", false).await;
        app.load_root_level(false).await.unwrap();
        assert_eq!(app.model.navigation.focus_level, 1);
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[tokio::test]
    async fn test_enter_folder_fetches_versions() {
        let (mut app, mut rx) = app_with("staggered", false).await;
        app.enter_folder("f1").await.unwrap();
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[tokio::test]
    async fn test_preview_only_root_does_not_fetch() {
        let (mut app, mut rx) = app_with("simple", false).await;
        app.load_root_level(true).await.unwrap();
        assert_eq!(versions_requests(&mut rx), 0);
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[tokio::test]
    async fn test_off_external_paused_do_not_fetch() {
        for (kind, paused) in [("", false), ("external", false), ("simple", true)] {
            let (mut app, mut rx) = app_with(kind, paused).await;
            app.load_root_level(false).await.unwrap();
            assert_eq!(versions_requests(&mut rx), 0, "{kind:?} paused={paused}");
            assert!(app.model.syncthing.versions.is_empty());
        }
    }

    #[test]
    fn test_note_changed_pushes_refetch_back() {
        let (mut app, mut rx) = loaded();
        let t0 = Instant::now();
        app.note_versions_changed("f1", t0);
        app.note_versions_changed("f1", t0 + Duration::from_secs(1));
        let at = app.model.syncthing.versions["f1"].refetch_at;
        assert_eq!(at, Some(t0 + Duration::from_secs(3)));

        app.poll_folder_versions(t0 + Duration::from_secs(2));
        assert_eq!(versions_requests(&mut rx), 0);
        app.poll_folder_versions(t0 + Duration::from_secs(3));
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[test]
    fn test_note_changed_without_held_versions_does_nothing() {
        let (mut app, _rx) = setup();
        app.note_versions_changed("f1", Instant::now());
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[test]
    fn test_item_finished_schedules_refetch() {
        let (mut app, _rx) = loaded();
        crate::handlers::handle_cache_invalidation(
            &mut app,
            crate::test_support::item_finished("f1", "a.txt"),
        );
        assert!(app.model.syncthing.versions["f1"].refetch_at.is_some());
    }

    #[test]
    fn test_failed_item_finished_does_not_schedule() {
        let (mut app, _rx) = loaded();
        crate::handlers::handle_cache_invalidation(
            &mut app,
            crate::test_support::item_failed("f1", "a.txt"),
        );
        assert!(app.model.syncthing.versions["f1"].refetch_at.is_none());
    }

    #[test]
    fn test_item_finished_without_held_versions_does_nothing() {
        let (mut app, _rx) = setup();
        crate::handlers::handle_cache_invalidation(
            &mut app,
            crate::test_support::item_finished("f1", "a.txt"),
        );
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[test]
    fn test_leaving_cleaning_refetches() {
        let (mut app, mut rx) = loaded();
        handle_api_response(
            &mut app,
            crate::test_support::status_result("f1", "cleaning"),
        );
        assert_eq!(versions_requests(&mut rx), 0);
        let later = Instant::now() + Duration::from_millis(5);
        handle_api_response(
            &mut app,
            crate::test_support::status_result_at("f1", "idle", later),
        );
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[test]
    fn test_leaving_cleaning_without_held_versions_does_nothing() {
        let (mut app, mut rx) = setup();
        handle_api_response(
            &mut app,
            crate::test_support::status_result("f1", "cleaning"),
        );
        let later = Instant::now() + Duration::from_millis(5);
        handle_api_response(
            &mut app,
            crate::test_support::status_result_at("f1", "idle", later),
        );
        assert_eq!(versions_requests(&mut rx), 0);
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[tokio::test]
    async fn test_config_change_refetches_or_drops() {
        let (mut app, mut rx) = loaded();
        app.model
            .set_folders(vec![folder_of("f1", "simple", false)]);

        app.apply_folder_config(vec![folder_of("f1", "staggered", false)])
            .await;
        assert_eq!(versions_requests(&mut rx), 1);
        assert!(app.model.syncthing.versions.contains_key("f1"));

        app.apply_folder_config(vec![folder_of("f1", "", false)])
            .await;
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[tokio::test]
    async fn test_config_change_dropping_folder_drops_versions() {
        let (mut app, _rx) = loaded();
        app.model
            .set_folders(vec![folder_of("f1", "simple", false)]);
        app.apply_folder_config(vec![]).await;
        assert!(app.model.syncthing.versions.is_empty());
    }

    #[tokio::test]
    async fn test_unchanged_config_keeps_versions_without_fetching() {
        let (mut app, mut rx) = loaded();
        app.model
            .set_folders(vec![folder_of("f1", "simple", false)]);
        app.apply_folder_config(vec![folder_of("f1", "simple", false)])
            .await;
        assert_eq!(versions_requests(&mut rx), 0);
        assert!(app.model.syncthing.versions.contains_key("f1"));
    }

    #[tokio::test]
    async fn test_back_to_folder_list_drops_versions() {
        let (mut app, _rx) = app_with("simple", false).await;
        app.load_root_level(false).await.unwrap();
        assert!(app.model.syncthing.versions.contains_key("f1"));
        app.go_back();
        assert_eq!(app.model.navigation.focus_level, 0);
        assert!(app.model.syncthing.versions.is_empty());
    }

    // ========================================
    // FILTER
    // ========================================

    use super::VersionsToggle;
    use crate::api::BrowseItem;
    use crate::model::ui::ToastKind;
    use crate::test_support::{dir_item, file_item, paths, view_folder_root};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// Rows of the root under the filter for `tree_versions()`
    const ROWS: [&str; 4] = ["docs", "old", "a.txt", "gone.txt"];

    /// Folder `f1`, labelled Notes
    fn notes(kind: &str, paused: bool) -> crate::api::Folder {
        serde_json::from_value(serde_json::json!({
            "id": "f1", "label": "Notes", "path": "/data/f1", "paused": paused,
            "type": "sendreceive", "versioning": {"type": kind}
        }))
        .unwrap()
    }

    /// A file at the root, one in `docs/`, a deleted file and a deleted directory
    fn tree_versions() -> HashMap<String, Vec<FileVersion>> {
        ["a.txt", "docs/c.txt", "gone.txt", "old/x.txt"]
            .into_iter()
            .map(|p| (p.to_string(), vec![version("2026-01-01T10:00:00Z")]))
            .collect()
    }

    /// Breadcrumbs at the root of Notes with the given versioning, no versions held
    fn browsing(kind: &str, paused: bool) -> (App, UnboundedReceiver<ApiRequest>) {
        let (mut app, rx) = setup();
        app.model.set_folders(vec![notes(kind, paused)]);
        view_folder_root(
            &mut app,
            "f1",
            vec![
                file_item("a.txt"),
                file_item("b.txt"),
                dir_item("docs"),
                dir_item("empty"),
            ],
        );
        (app, rx)
    }

    /// `browsing` Simple versioning holding `versions`, its request consumed
    fn browsing_holding(
        versions: HashMap<String, Vec<FileVersion>>,
    ) -> (App, UnboundedReceiver<ApiRequest>) {
        let (mut app, mut rx) = browsing("simple", false);
        app.request_folder_versions("f1");
        let (_, generation) = sent_versions(&mut rx).unwrap();
        app.apply_folder_versions("f1", generation, Ok(versions));
        (app, rx)
    }

    fn browsing_held() -> (App, UnboundedReceiver<ApiRequest>) {
        browsing_holding(tree_versions())
    }

    async fn press(app: &mut App, code: KeyCode) {
        press_with(app, code, KeyModifiers::NONE).await;
    }

    async fn press_with(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        crate::handlers::handle_key(app, KeyEvent::new(code, modifiers))
            .await
            .unwrap();
    }

    fn reply(
        app: &mut App,
        generation: u64,
        result: Result<HashMap<String, Vec<FileVersion>>, VersionsError>,
    ) {
        handle_api_response(
            app,
            ApiResponse::FolderVersions {
                folder_id: "f1".to_string(),
                generation,
                result,
            },
        );
    }

    fn rows(app: &App, level: usize) -> Vec<String> {
        app.model.navigation.breadcrumb_trail[level]
            .display_items()
            .iter()
            .map(|i| i.name.clone())
            .collect()
    }

    fn selected(app: &App, level: usize) -> Option<String> {
        app.model.navigation.breadcrumb_trail[level]
            .selected_item()
            .map(|i| i.name.clone())
    }

    fn toast(app: &App) -> Option<(String, ToastKind)> {
        app.model
            .ui
            .toast
            .as_ref()
            .map(|t| (t.message.clone(), t.kind))
    }

    fn unfiltered(app: &App) -> bool {
        app.model
            .navigation
            .breadcrumb_trail
            .iter()
            .all(|l| l.filtered_items.is_none() && l.deleted_rows.is_empty())
    }

    /// Open a level for `prefix` below the focused one, as `enter_directory` would
    fn push_level(app: &mut App, prefix: &str, items: Vec<BrowseItem>) {
        let mut level = app.model.navigation.breadcrumb_trail[0].clone();
        level.prefix = Some(prefix.to_string());
        level.selected_index = if items.is_empty() { None } else { Some(0) };
        level.items = items;
        level.filtered_items = None;
        level.deleted_rows.clear();
        level.file_sync_states.clear();
        app.model.navigation.breadcrumb_trail.push(level);
        app.model.navigation.focus_level += 1;
    }

    #[test]
    fn test_v_with_held_versions_filters_at_once_and_refetches() {
        let (mut app, mut rx) = browsing_held();
        assert!(matches!(app.toggle_versions_filter(), VersionsToggle::On));
        assert_eq!(rows(&app, 0), ROWS);
        assert_eq!(
            app.model.navigation.breadcrumb_trail[0].deleted_rows,
            paths(&["old", "gone.txt"])
        );
        let filter = app.model.ui.versions_filter.as_ref().expect("filter on");
        assert_eq!(filter.folder_id, "f1");
        assert!(!filter.loading);
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[test]
    fn test_v_without_versions_loads_then_filters() {
        let (mut app, mut rx) = browsing("simple", false);
        assert!(matches!(
            app.toggle_versions_filter(),
            VersionsToggle::Loading
        ));
        assert!(app.model.ui.versions_filter.as_ref().unwrap().loading);
        assert!(unfiltered(&app));

        let (_, generation) = sent_versions(&mut rx).unwrap();
        reply(&mut app, generation, Ok(tree_versions()));
        assert!(!app.model.ui.versions_filter.as_ref().unwrap().loading);
        assert_eq!(rows(&app, 0), ROWS);
        assert!(app.model.ui.toast.is_none());
    }

    #[tokio::test]
    async fn test_v_loading_reply_empty_turns_off_with_toast() {
        let (mut app, mut rx) = browsing("simple", false);
        press(&mut app, KeyCode::Char('v')).await;
        let (_, generation) = sent_versions(&mut rx).unwrap();
        reply(&mut app, generation, Ok(HashMap::new()));
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert_eq!(
            toast(&app),
            Some(("No saved versions in Notes".to_string(), ToastKind::Info))
        );
    }

    #[tokio::test]
    async fn test_v_with_held_empty_versions_says_none_at_once() {
        let (mut app, mut rx) = browsing_holding(HashMap::new());
        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert_eq!(
            toast(&app),
            Some(("No saved versions in Notes".to_string(), ToastKind::Info))
        );
        assert_eq!(versions_requests(&mut rx), 1);
    }

    #[tokio::test]
    async fn test_v_loading_reply_error_turns_off_with_toast() {
        let (mut app, mut rx) = browsing("simple", false);
        press(&mut app, KeyCode::Char('v')).await;
        let (_, generation) = sent_versions(&mut rx).unwrap();
        reply(
            &mut app,
            generation,
            Err(VersionsError::Failed("500 - boom".to_string())),
        );
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert_eq!(
            toast(&app),
            Some((
                "Failed to list versions: 500 - boom".to_string(),
                ToastKind::Error
            ))
        );
    }

    #[tokio::test]
    async fn test_v_off_external_paused_warn_without_request() {
        for (kind, paused, message) in [
            (
                "",
                false,
                "Versioning is off for Notes. Turn it on with v in the folder list",
            ),
            (
                "external",
                false,
                "Notes uses external versioning, which Syncthing can't list",
            ),
            (
                "simple",
                true,
                "Notes is paused, so Syncthing can't list its versions",
            ),
        ] {
            let (mut app, mut rx) = browsing(kind, paused);
            press(&mut app, KeyCode::Char('v')).await;
            assert_eq!(
                toast(&app),
                Some((message.to_string(), ToastKind::Warning)),
                "{kind:?} paused={paused}"
            );
            assert_eq!(versions_requests(&mut rx), 0);
            assert!(app.model.ui.versions_filter.is_none());
            assert!(unfiltered(&app));
        }
    }

    #[tokio::test]
    async fn test_v_reply_no_versioner_or_paused_warns() {
        for (error, message) in [
            (
                VersionsError::NoVersioner,
                "Versioning is off for Notes. Turn it on with v in the folder list",
            ),
            (
                VersionsError::Paused,
                "Notes is paused, so Syncthing can't list its versions",
            ),
        ] {
            let (mut app, mut rx) = browsing("simple", false);
            press(&mut app, KeyCode::Char('v')).await;
            let (_, generation) = sent_versions(&mut rx).unwrap();
            reply(&mut app, generation, Err(error));
            assert!(app.model.ui.versions_filter.is_none());
            assert_eq!(toast(&app), Some((message.to_string(), ToastKind::Warning)));
        }
    }

    #[tokio::test]
    async fn test_second_v_turns_off() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        app.model.navigation.breadcrumb_trail[0].selected_index = Some(2);
        assert_eq!(selected(&app, 0).as_deref(), Some("a.txt"));

        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert_eq!(selected(&app, 0).as_deref(), Some("a.txt"));
        assert!(app.model.ui.toast.is_none());
    }

    #[tokio::test]
    async fn test_second_v_while_loading_cancels() {
        let (mut app, mut rx) = browsing("simple", false);
        press(&mut app, KeyCode::Char('v')).await;
        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.versions_filter.is_none());

        let (_, generation) = sent_versions(&mut rx).unwrap();
        reply(&mut app, generation, Ok(tree_versions()));
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert!(app.model.ui.toast.is_none());
    }

    #[tokio::test]
    async fn test_v_clears_search_with_toast() {
        let (mut app, _rx) = browsing_held();
        app.model.ui.search_query = "a*".to_string();
        app.model.ui.search_origin_level = Some(1);
        app.model.navigation.breadcrumb_trail[0].filtered_items = Some(vec![file_item("a.txt")]);

        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.search_query.is_empty());
        assert_eq!(
            toast(&app),
            Some((
                "Search cleared - versions filter active".to_string(),
                ToastKind::Info
            ))
        );
        assert_eq!(rows(&app, 0), ROWS);
    }

    #[tokio::test]
    async fn test_v_clears_out_of_sync_filter_with_toast() {
        let (mut app, _rx) = browsing_held();
        app.model.ui.out_of_sync_filter = Some(crate::model::types::OutOfSyncFilterState {
            origin_level: 1,
            last_refresh: std::time::SystemTime::now(),
            pending_selection: None,
        });
        app.model.navigation.breadcrumb_trail[0].filtered_items = Some(vec![file_item("b.txt")]);

        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.out_of_sync_filter.is_none());
        assert_eq!(
            toast(&app),
            Some((
                "Filter cleared - versions filter active".to_string(),
                ToastKind::Info
            ))
        );
        assert_eq!(rows(&app, 0), ROWS);
    }

    #[tokio::test]
    async fn test_search_clears_versions_filter_with_toast() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        press_with(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
        assert!(app.model.ui.search_mode);
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
        assert_eq!(
            toast(&app),
            Some((
                "Versions filter cleared - search active".to_string(),
                ToastKind::Info
            ))
        );
    }

    #[tokio::test]
    async fn test_f_clears_versions_filter_with_toast() {
        let (mut app, _rx) = browsing_held();
        // A cached need row, so `f` turns its filter on without a toast of its own
        let mut status = crate::test_support::folder_status("idle");
        status.need_total_items = 1;
        app.model
            .syncthing
            .folder_statuses
            .insert("f1".to_string(), status);
        app.cache
            .cache_needed_files("f1", &crate::test_support::need_page(&[], &["b.txt"]), 0)
            .unwrap();

        press(&mut app, KeyCode::Char('v')).await;
        press(&mut app, KeyCode::Char('f')).await;
        assert!(app.model.ui.versions_filter.is_none());
        assert!(app.model.ui.out_of_sync_filter.is_some());
        assert!(
            app.model.navigation.breadcrumb_trail[0]
                .deleted_rows
                .is_empty()
        );
        assert_eq!(
            toast(&app),
            Some((
                "Versions filter cleared - filter active".to_string(),
                ToastKind::Info
            ))
        );
    }

    #[tokio::test]
    async fn test_filter_applies_to_new_level_on_enter() {
        let (mut app, _rx) = browsing_held();
        app.cache
            .save_browse_items(
                "f1",
                Some("docs/"),
                &[file_item("c.txt"), file_item("d.txt")],
                0,
            )
            .unwrap();
        press(&mut app, KeyCode::Char('v')).await;
        app.model.navigation.breadcrumb_trail[0].selected_index = Some(0);
        assert_eq!(selected(&app, 0).as_deref(), Some("docs"));

        app.enter_directory().await.unwrap();
        assert_eq!(app.model.navigation.focus_level, 2);
        assert_eq!(rows(&app, 1), ["c.txt"]);
    }

    #[tokio::test]
    async fn test_filter_survives_sort_change() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        app.model.navigation.breadcrumb_trail[0].selected_index = Some(3);
        assert_eq!(selected(&app, 0).as_deref(), Some("gone.txt"));

        press(&mut app, KeyCode::Char('S')).await;
        assert_eq!(rows(&app, 0), ["old", "docs", "gone.txt", "a.txt"]);
        assert_eq!(selected(&app, 0).as_deref(), Some("gone.txt"));

        press(&mut app, KeyCode::Char('s')).await;
        assert!(app.model.ui.versions_filter.is_some());
        let mut shown = rows(&app, 0);
        shown.sort();
        assert_eq!(shown, ["a.txt", "docs", "gone.txt", "old"]);
        assert_eq!(selected(&app, 0).as_deref(), Some("gone.txt"));
    }

    #[tokio::test]
    async fn test_empty_level_has_no_selection_and_keys_do_not_panic() {
        let (mut app, _rx) = browsing_held();
        push_level(&mut app, "empty/", vec![file_item("z.txt")]);
        press(&mut app, KeyCode::Char('v')).await;
        let level = &app.model.navigation.breadcrumb_trail[1];
        assert!(level.display_items().is_empty());
        assert_eq!(level.selected_index, None);

        for code in [
            KeyCode::Enter,
            KeyCode::Char('c'),
            KeyCode::Char('d'),
            KeyCode::Char('['),
        ] {
            press(&mut app, code).await;
        }
        assert!(app.model.ui.confirm_action.is_none());
        assert!(app.model.ui.file_info_popup.is_none());
        assert_eq!(app.model.navigation.focus_level, 2);

        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.versions_filter.is_none());
        assert_eq!(selected(&app, 1).as_deref(), Some("z.txt"));
    }

    #[tokio::test]
    async fn test_off_inside_deleted_dir_backs_out() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        // Open the deleted directory `old`, which Syncthing lists as empty
        app.model.navigation.breadcrumb_trail[0].selected_index = Some(1);
        push_level(&mut app, "old/", vec![]);
        app.apply_versions_filter();
        assert_eq!(rows(&app, 1), ["x.txt"]);

        press(&mut app, KeyCode::Char('v')).await;
        assert!(app.model.ui.versions_filter.is_none());
        assert_eq!(app.model.navigation.focus_level, 1);
        assert_eq!(app.model.navigation.breadcrumb_trail.len(), 1);
        assert!(unfiltered(&app));
    }

    #[tokio::test]
    async fn test_back_to_folder_list_clears_versions_filter() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        press(&mut app, KeyCode::Left).await;
        assert_eq!(app.model.navigation.focus_level, 0);
        assert!(app.model.ui.versions_filter.is_none());
        assert!(unfiltered(&app));
    }

    #[tokio::test]
    async fn test_config_turning_versioning_off_clears_filter() {
        for held in [true, false] {
            let (mut app, _rx) = if held {
                browsing_held()
            } else {
                browsing("simple", false)
            };
            app.toggle_versions_filter();
            if held {
                app.model.navigation.breadcrumb_trail[0].selected_index = Some(2);
            }
            app.apply_folder_config(vec![notes("", false)]).await;
            assert!(app.model.ui.versions_filter.is_none(), "held={held}");
            assert!(unfiltered(&app), "held={held}");
            assert_eq!(app.model.navigation.focus_level, 1);
            if held {
                assert_eq!(selected(&app, 0).as_deref(), Some("a.txt"));
            }
        }
    }

    #[tokio::test]
    async fn test_config_leaving_folder_clears_filter() {
        let (mut app, _rx) = browsing_held();
        app.toggle_versions_filter();
        app.apply_folder_config(vec![notes("simple", true)]).await;
        assert_eq!(app.model.navigation.focus_level, 0);
        assert!(app.model.ui.versions_filter.is_none());
    }

    #[test]
    fn test_stale_filter_for_another_folder_does_not_block_v() {
        let (mut app, _rx) = browsing_held();
        app.model.ui.versions_filter = Some(crate::model::types::VersionsFilterState {
            folder_id: "other".to_string(),
            loading: false,
        });
        assert!(matches!(app.toggle_versions_filter(), VersionsToggle::On));
        assert_eq!(
            app.model.ui.versions_filter.as_ref().unwrap().folder_id,
            "f1"
        );
        assert_eq!(rows(&app, 0), ROWS);
    }

    #[test]
    fn test_refetch_reply_refilters() {
        let (mut app, mut rx) = browsing_held();
        app.toggle_versions_filter();
        let (_, generation) = sent_versions(&mut rx).unwrap();
        let mut versions = tree_versions();
        versions.insert("b.txt".to_string(), vec![version("2026-01-03T10:00:00Z")]);
        reply(&mut app, generation, Ok(versions));
        assert_eq!(rows(&app, 0), ["docs", "old", "a.txt", "b.txt", "gone.txt"]);
    }

    #[test]
    fn test_browse_reply_refilters_current_level() {
        let (mut app, _rx) = browsing_held();
        app.toggle_versions_filter();
        // gone.txt is back on disk
        handle_api_response(
            &mut app,
            ApiResponse::BrowseResult {
                folder_id: "f1".to_string(),
                prefix: None,
                items: Ok(vec![
                    file_item("a.txt"),
                    file_item("gone.txt"),
                    dir_item("docs"),
                ]),
                requested_at: Instant::now(),
            },
        );
        assert_eq!(rows(&app, 0), ROWS);
        assert_eq!(
            app.model.navigation.breadcrumb_trail[0].deleted_rows,
            paths(&["old"])
        );
    }

    // ========================================
    // PREVIEW
    // ========================================

    use crate::model::FileInfoPopupState;
    use std::path::PathBuf;

    /// Versions of `notes.md`, newest first, and the names Simple versioning stores them under
    const NEWER: &str = "2026-11-27T14:30:05+01:00";
    const OLDER: &str = "2026-11-20T09:00:00+01:00";
    const NEWER_FILE: &str = "notes~20261127-143005.md";
    const OLDER_FILE: &str = "notes~20261120-090000.md";

    /// Folder `docs` with Simple versioning at a fresh temp dir holding `notes.md` and
    /// `other.md`, browsed at its root, with `stored` written under `.stversions`. Versions are
    /// held for `notes.md` (NEWER, OLDER) and for `other.md`, `gone.md` and `photo.png`
    /// (NEWER); neither `gone.md` nor `photo.png` is written to the folder.
    fn versioned_folder(
        tag: &str,
        stored: &[(&str, &[u8])],
    ) -> (App, UnboundedReceiver<ApiRequest>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("stui-versions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".stversions")).unwrap();
        std::fs::write(dir.join("notes.md"), "current\n").unwrap();
        std::fs::write(dir.join("other.md"), "other\n").unwrap();
        for (name, bytes) in stored {
            std::fs::write(dir.join(".stversions").join(name), bytes).unwrap();
        }
        let (mut app, rx) = setup();
        app.model.set_folders(vec![
            serde_json::from_value(serde_json::json!({
                "id": "docs", "label": "Docs", "path": dir.display().to_string(),
                "paused": false, "type": "sendreceive", "versioning": {"type": "simple"}
            }))
            .unwrap(),
        ]);
        view_folder_root(
            &mut app,
            "docs",
            vec![file_item("notes.md"), file_item("other.md")],
        );
        let held = HashMap::from([
            ("notes.md".to_string(), vec![version(NEWER), version(OLDER)]),
            ("other.md".to_string(), vec![version(NEWER)]),
            ("gone.md".to_string(), vec![version(NEWER)]),
            ("photo.png".to_string(), vec![version(NEWER)]),
        ]);
        app.model.syncthing.versions.insert(
            "docs".to_string(),
            crate::model::syncthing::FolderVersions {
                by_path: Some(held),
                ..Default::default()
            },
        );
        (app, rx, dir)
    }

    async fn preview(app: &mut App, name: &str) {
        app.fetch_file_info_and_content("docs".to_string(), name.to_string(), file_item(name))
            .await;
    }

    fn popup(app: &App) -> &FileInfoPopupState {
        app.model.ui.file_info_popup.as_ref().expect("preview open")
    }

    /// The preview's selected entry: `None` is Current
    fn entry(app: &App) -> Option<usize> {
        popup(app).versions.as_ref().expect("versions").selected
    }

    fn content(app: &App) -> Result<&str, &str> {
        popup(app).file_content.as_deref().map_err(String::as_str)
    }

    #[tokio::test]
    async fn test_preview_lists_versions_on_current() {
        let (mut app, _rx, dir) = versioned_folder("current", &[]);
        preview(&mut app, "notes.md").await;
        let versions = popup(&app).versions.as_ref().expect("versions");
        assert_eq!(versions.selected, None);
        assert!(versions.has_current);
        assert!(!versions.trash_can);
        let times: Vec<&str> = versions
            .entries
            .iter()
            .map(|v| v.version_time.as_str())
            .collect();
        assert_eq!(times, [NEWER, OLDER]);
        assert_eq!(
            versions.location.host,
            Some(format!("{}/.stversions", dir.display()))
        );
        assert_eq!(content(&app), Ok("current\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_preview_without_versions_has_none() {
        let (mut app, _rx, dir) = versioned_folder("none", &[]);
        std::fs::write(dir.join("plain.md"), "plain\n").unwrap();
        preview(&mut app, "plain.md").await;
        assert!(popup(&app).versions.is_none());

        app.model.syncthing.versions.clear();
        preview(&mut app, "notes.md").await;
        assert!(popup(&app).versions.is_none());
        assert_eq!(content(&app), Ok("current\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_bracket_right_shows_newest_version() {
        let (mut app, _rx, dir) = versioned_folder(
            "right",
            &[(NEWER_FILE, b"newest\n"), (OLDER_FILE, b"older\n")],
        );
        preview(&mut app, "notes.md").await;
        let shown = app.model.ui.file_info_popup.as_mut().unwrap();
        shown.scroll_offset = 7;
        shown.raw_view = true;
        shown.rendered_rows = Some(crate::model::types::RenderedRows {
            width: 40,
            raw_view: true,
            rows: std::sync::Arc::new(vec![]),
        });

        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));
        assert_eq!(content(&app), Ok("newest\n"));
        let shown = popup(&app);
        assert!(shown.rendered_rows.is_none());
        assert_eq!(shown.scroll_offset, 0);
        assert!(!shown.raw_view);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_brackets_walk_the_list_and_wrap() {
        let (mut app, _rx, dir) = versioned_folder(
            "wrap",
            &[(NEWER_FILE, b"newest\n"), (OLDER_FILE, b"older\n")],
        );
        preview(&mut app, "notes.md").await;
        assert_eq!(entry(&app), None);

        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));
        assert_eq!(content(&app), Ok("newest\n"));
        press(&mut app, KeyCode::Char('[')).await;
        assert_eq!(entry(&app), None);
        assert_eq!(content(&app), Ok("current\n"));

        // `[` from Current wraps to the oldest version
        press(&mut app, KeyCode::Char('[')).await;
        assert_eq!(entry(&app), Some(1));
        assert_eq!(content(&app), Ok("older\n"));

        // `]` from the oldest wraps to Current
        assert!(app.step_preview_version(true).await);
        assert_eq!(entry(&app), None);
        assert_eq!(content(&app), Ok("current\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_brackets_wrap_without_current() {
        let (mut app, _rx, dir) = versioned_folder(
            "wrapdeleted",
            &[
                ("gone~20261127-143005.md", b"newest\n"),
                ("gone~20261126-143005.md", b"older\n"),
            ],
        );
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path = Some(HashMap::from([(
            "gone.md".to_string(),
            vec![version(NEWER), version(OLDER)],
        )]));
        preview(&mut app, "gone.md").await;
        assert_eq!(entry(&app), Some(0));

        // `[` from the newest wraps to the oldest
        assert!(app.step_preview_version(false).await);
        assert_eq!(entry(&app), Some(1));
        // `]` from the oldest wraps to the newest
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_version_falls_back_to_old_style_and_untagged() {
        let (mut app, _rx, dir) = versioned_folder(
            "fallback",
            &[
                ("notes.md~20261127-143005", b"old style\n"),
                ("notes.md", b"untagged\n"),
            ],
        );
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(content(&app), Ok("old style\n"));
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(content(&app), Ok("untagged\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_missing_version_file_message_and_refetch() {
        let (mut app, mut rx, dir) = versioned_folder("missing", &[]);
        preview(&mut app, "notes.md").await;
        assert_eq!(versions_requests(&mut rx), 0);
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));
        assert_eq!(content(&app), Err("This version is no longer on disk"));
        assert!(!popup(&app).is_image);
        assert_eq!(versions_requests(&mut rx), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_unmapped_location_message() {
        let (mut app, _rx, dir) = versioned_folder("unmapped", &[(NEWER_FILE, b"newest\n")]);
        app.path_map = HashMap::from([("/elsewhere".to_string(), "/home/u/sync".to_string())]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(
            content(&app),
            Err(format!(
                "Versions are stored in {}/.stversions, which isn't mapped to this machine. \
                 Add it to path_map to preview them.",
                dir.display()
            )
            .as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_deleted_file_opens_on_newest_version() {
        let (mut app, _rx, dir) =
            versioned_folder("deleted", &[("gone~20261127-143005.md", b"gone\n")]);
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        preview(&mut app, "gone.md").await;
        let versions = popup(&app).versions.as_ref().expect("versions");
        assert!(!versions.has_current);
        assert_eq!(versions.selected, Some(0));
        assert_eq!(content(&app), Ok("gone\n"));
        assert!(!popup(&app).exists_on_disk);

        assert!(!app.step_preview_version(false).await);
        assert!(!app.step_preview_version(true).await);
        press(&mut app, KeyCode::Char('[')).await;
        assert_eq!(entry(&app), Some(0));
        assert_eq!(content(&app), Ok("gone\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_deleted_file_preview_requests_no_file_info() {
        let (mut app, _rx, dir) = versioned_folder("noinfo", &[]);
        let (url, mut lines) = crate::test_http::spawn_stub("404 Not Found", "").await;
        app.client = crate::SyncthingClient::new(url, "k".to_string());
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());

        preview(&mut app, "gone.md").await;
        assert!(lines.try_recv().is_err());

        preview(&mut app, "notes.md").await;
        assert!(lines.try_recv().is_ok_and(|l| l.contains("/rest/db/file")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_o_on_version_warns() {
        let (mut app, _rx, dir) = versioned_folder("open", &[(NEWER_FILE, b"newest\n")]);
        app.open_env.ssh = true;
        app.editor_command = Some("nvim".to_string());
        preview(&mut app, "notes.md").await;

        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('o')).await;
        assert!(app.model.ui.terminal_requests.is_empty());
        assert_eq!(
            toast(&app),
            Some((
                "o opens the current file. Select Current with [".to_string(),
                ToastKind::Warning
            ))
        );

        press(&mut app, KeyCode::Char('[')).await;
        press(&mut app, KeyCode::Char('o')).await;
        assert_eq!(
            app.model.ui.terminal_requests,
            vec![crate::model::TerminalRequest::RunInTerminal {
                program: "nvim".to_string(),
                args: vec![dir.join("notes.md").display().to_string()],
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_o_on_deleted_file_warns() {
        let (mut app, _rx, dir) =
            versioned_folder("opengone", &[("gone~20261127-143005.md", b"gone\n")]);
        app.open_env.ssh = true;
        app.editor_command = Some("nvim".to_string());
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        preview(&mut app, "gone.md").await;

        press(&mut app, KeyCode::Char('o')).await;
        assert!(app.model.ui.terminal_requests.is_empty());
        assert_eq!(
            toast(&app),
            Some(("gone.md was deleted".to_string(), ToastKind::Warning))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_shift_down_opens_next_file_on_current() {
        let (mut app, _rx, dir) = versioned_folder("next", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));

        press_with(&mut app, KeyCode::Down, KeyModifiers::SHIFT).await;
        assert_eq!(popup(&app).file_path, "other.md");
        assert_eq!(entry(&app), None);
        assert_eq!(content(&app), Ok("other\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn png_1x1() -> Vec<u8> {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(1, 1, image::Rgb([200, 30, 30]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    async fn next_image(app: &mut App) -> (String, crate::ImagePreviewState) {
        tokio::time::timeout(Duration::from_secs(10), app.image_update_rx.recv())
            .await
            .expect("image loaded")
            .expect("image channel open")
    }

    #[tokio::test]
    async fn test_image_version_uses_its_own_key() {
        let png = png_1x1();
        let (mut app, _rx, dir) = versioned_folder("image", &[("photo~20261127-143005.png", &png)]);
        std::fs::write(dir.join("photo.png"), &png).unwrap();
        app.image_picker = Some(ratatui_image::picker::Picker::halfblocks());

        preview(&mut app, "photo.png").await;
        assert_eq!(popup(&app).image_key(), "photo.png");
        let (key, _) = next_image(&mut app).await;
        assert_eq!(key, "photo.png");

        press(&mut app, KeyCode::Char(']')).await;
        let version_key = format!("photo.png~{NEWER}");
        assert_eq!(popup(&app).image_key(), version_key);
        assert!(popup(&app).is_image);
        let (key, state) = next_image(&mut app).await;
        assert_eq!(key, version_key);
        assert!(matches!(state, crate::ImagePreviewState::Ready { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // PREVIEW DIFF
    // ========================================

    use crate::logic::diff::{DiffRow, DiffRowKind};
    use crate::logic::formatted::MAX_FORMATTED_BYTES;
    use crate::model::VersionDiff;

    fn diff(app: &App) -> Option<&VersionDiff> {
        popup(app).diff.as_ref()
    }

    /// The shown version's diff rows; panics when it has none
    fn diff_rows(app: &App) -> &[DiffRow] {
        match diff(app) {
            Some(VersionDiff::Rows(rows)) => rows,
            other => panic!("expected diff rows, got {other:?}"),
        }
    }

    /// The text of each row of `kind`
    fn texts(rows: &[DiffRow], kind: DiffRowKind) -> Vec<String> {
        rows.iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.segments.iter().map(|(_, s)| s.as_str()).collect())
            .collect()
    }

    #[tokio::test]
    async fn test_version_diff_against_current() {
        let (mut app, _rx, dir) = versioned_folder("diff", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;

        let rows = diff_rows(&app);
        assert_eq!(
            texts(rows, DiffRowKind::FileHeader),
            [
                format!("--- notes.md  {}", saved(NEWER)),
                "+++ notes.md  current".to_string()
            ]
        );
        assert_eq!(texts(rows, DiffRowKind::Removed), ["newest"]);
        assert_eq!(texts(rows, DiffRowKind::Added), ["current"]);
        assert!(popup(&app).show_diff);
        assert_eq!(content(&app), Ok("newest\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_diff_labels_name_the_file_without_its_folder() {
        let (mut app, _rx, dir) = versioned_folder("diffsub", &[]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join(".stversions/sub")).unwrap();
        std::fs::write(dir.join("sub/deep.md"), "current\n").unwrap();
        std::fs::write(
            dir.join(".stversions/sub/deep~20261127-143005.md"),
            "newest\n",
        )
        .unwrap();
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path
            .as_mut()
            .unwrap()
            .insert("sub/deep.md".to_string(), vec![version(NEWER)]);
        preview(&mut app, "sub/deep.md").await;
        press(&mut app, KeyCode::Char(']')).await;

        assert_eq!(
            texts(diff_rows(&app), DiffRowKind::FileHeader),
            [
                format!("--- deep.md  {}", saved(NEWER)),
                "+++ deep.md  current".to_string()
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_current_has_no_diff() {
        let (mut app, _rx, dir) = versioned_folder("nodiff", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        assert_eq!(diff(&app), None);

        press(&mut app, KeyCode::Char(']')).await;
        assert!(diff(&app).is_some());
        press(&mut app, KeyCode::Char('[')).await;
        assert_eq!(entry(&app), None);
        assert_eq!(diff(&app), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_identical_version_has_empty_rows() {
        let (mut app, _rx, dir) = versioned_folder("same", &[(NEWER_FILE, b"current\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert!(diff_rows(&app).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_binary_version_is_not_text() {
        let (mut app, _rx, dir) = versioned_folder("bindiff", &[(NEWER_FILE, b"new\0est\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert!(popup(&app).is_binary);
        assert_eq!(diff(&app), Some(&VersionDiff::NotText));

        // OLDER is not on disk
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(1));
        assert!(content(&app).is_err());
        assert_eq!(diff(&app), Some(&VersionDiff::NotText));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_binary_current_file_is_not_text() {
        let (mut app, _rx, dir) = versioned_folder("bincurrent", &[(NEWER_FILE, b"newest\n")]);
        std::fs::write(dir.join("notes.md"), b"cur\0rent\n").unwrap();
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(content(&app), Ok("newest\n"));
        assert_eq!(diff(&app), Some(&VersionDiff::NotText));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_deleted_file_diffs_against_newest() {
        let (mut app, _rx, dir) = versioned_folder(
            "diffgone",
            &[
                ("gone~20261127-143005.md", b"gone newest\n"),
                ("gone~20261120-090000.md", b"gone older\n"),
            ],
        );
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path
            .as_mut()
            .unwrap()
            .insert("gone.md".to_string(), vec![version(NEWER), version(OLDER)]);
        preview(&mut app, "gone.md").await;
        assert_eq!(entry(&app), Some(0));
        assert_eq!(diff(&app), Some(&VersionDiff::NoTarget));

        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(1));
        assert_eq!(content(&app), Ok("gone older\n"));
        let rows = diff_rows(&app);
        assert_eq!(
            texts(rows, DiffRowKind::FileHeader),
            [
                format!("--- gone.md  {}", saved(OLDER)),
                format!("+++ gone.md  {}", saved(NEWER))
            ]
        );
        assert_eq!(texts(rows, DiffRowKind::Removed), ["gone older"]);
        assert_eq!(texts(rows, DiffRowKind::Added), ["gone newest"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_too_large_to_diff() {
        let over = vec![b'a'; MAX_FORMATTED_BYTES + 1];
        let limit = vec![b'a'; MAX_FORMATTED_BYTES];
        let (mut app, _rx, dir) =
            versioned_folder("toolarge", &[(NEWER_FILE, &over), (OLDER_FILE, &limit)]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert!(content(&app).is_ok());
        assert_eq!(diff(&app), Some(&VersionDiff::TooLarge));

        press(&mut app, KeyCode::Char(']')).await;
        assert!(!diff_rows(&app).is_empty());

        std::fs::write(dir.join("notes.md"), &over).unwrap();
        app.load_preview_entry().await;
        assert_eq!(diff(&app), Some(&VersionDiff::TooLarge));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_show_diff_holds_while_stepping_and_resets_for_another_file() {
        let (mut app, _rx, dir) = versioned_folder(
            "showdiff",
            &[(NEWER_FILE, b"newest\n"), (OLDER_FILE, b"older\n")],
        );
        preview(&mut app, "notes.md").await;
        assert!(popup(&app).show_diff);
        press(&mut app, KeyCode::Char(']')).await;
        app.model.ui.file_info_popup.as_mut().unwrap().show_diff = false;

        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(1));
        assert!(!popup(&app).show_diff);
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), None);
        assert!(!popup(&app).show_diff);

        press_with(&mut app, KeyCode::Down, KeyModifiers::SHIFT).await;
        assert_eq!(popup(&app).file_path, "other.md");
        assert!(popup(&app).show_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_d_toggles_and_resets_rows() {
        let (mut app, _rx, dir) = versioned_folder("dkey", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert!(popup(&app).show_diff);
        app.model.ui.file_info_popup.as_mut().unwrap().scroll_offset = 7;
        app.model.ui.file_info_popup.as_mut().unwrap().rendered_rows =
            Some(crate::model::types::RenderedRows {
                width: 10,
                raw_view: false,
                rows: std::sync::Arc::new(Vec::new()),
            });

        press(&mut app, KeyCode::Char('d')).await;
        assert!(!popup(&app).show_diff);
        assert!(popup(&app).rendered_rows.is_none());
        assert_eq!(popup(&app).scroll_offset, 0);

        press(&mut app, KeyCode::Char('d')).await;
        assert!(popup(&app).show_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_ctrl_d_still_scrolls() {
        let (mut app, _rx, dir) = versioned_folder("ctrld", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press_with(&mut app, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(popup(&app).show_diff);
        assert_eq!(popup(&app).scroll_offset, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_d_on_current_warns() {
        let (mut app, _rx, dir) = versioned_folder("dcur", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char('d')).await;
        assert_eq!(
            toast(&app),
            Some((
                "Select a version with ] to diff it".to_string(),
                ToastKind::Warning
            ))
        );
        assert!(popup(&app).show_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_d_on_binary_toasts() {
        let (mut app, _rx, dir) = versioned_folder("dbin", &[(NEWER_FILE, b"new\0est\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('d')).await;
        assert_eq!(
            toast(&app),
            Some(("This file can't be diffed".to_string(), ToastKind::Info))
        );
        assert!(popup(&app).show_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_d_on_too_large_toasts() {
        let over = vec![b'a'; MAX_FORMATTED_BYTES + 1];
        let (mut app, _rx, dir) = versioned_folder("dbig", &[(NEWER_FILE, &over)]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('d')).await;
        assert_eq!(
            toast(&app),
            Some(("This file can't be diffed".to_string(), ToastKind::Info))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_d_on_newest_deleted_toasts() {
        let (mut app, _rx, dir) =
            versioned_folder("dgone", &[("gone~20261127-143005.md", b"gone newest\n")]);
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path
            .as_mut()
            .unwrap()
            .insert("gone.md".to_string(), vec![version(NEWER)]);
        preview(&mut app, "gone.md").await;
        assert_eq!(diff(&app), Some(&VersionDiff::NoTarget));
        press(&mut app, KeyCode::Char('d')).await;
        assert_eq!(
            toast(&app),
            Some((
                "The newest version has nothing to compare with".to_string(),
                ToastKind::Info
            ))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_r_does_nothing_on_diff() {
        let (mut app, _rx, dir) = versioned_folder("rdiff", &[(NEWER_FILE, b"newest\n")]);
        std::fs::write(dir.join("notes.md"), "current\n").unwrap();
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        // A rendered type: r would flip raw_view if it were not blocked
        app.model.ui.file_info_popup.as_mut().unwrap().file_path = "notes.json".to_string();
        press(&mut app, KeyCode::Char('r')).await;
        assert!(!popup(&app).raw_view);

        press(&mut app, KeyCode::Char('d')).await;
        press(&mut app, KeyCode::Char('r')).await;
        assert!(popup(&app).raw_view);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // DELETED ROWS
    // ========================================

    /// `versioned_folder` with the versions filter on: `gone.md` is a deleted file and `old` a
    /// deleted directory (it holds `old/x.md`), both stored under `.stversions`
    fn with_deleted_rows(tag: &str) -> (App, UnboundedReceiver<ApiRequest>, PathBuf) {
        let (mut app, mut rx, dir) =
            versioned_folder(tag, &[("gone~20261127-143005.md", b"gone\n")]);
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path
            .as_mut()
            .unwrap()
            .insert("old/x.md".to_string(), vec![version(NEWER)]);
        assert!(matches!(app.toggle_versions_filter(), VersionsToggle::On));
        while rx.try_recv().is_ok() {}
        (app, rx, dir)
    }

    fn select_row(app: &mut App, name: &str) {
        let level = &mut app.model.navigation.breadcrumb_trail[0];
        level.selected_index = level.display_items().iter().position(|i| i.name == name);
        assert!(level.selected_index.is_some(), "no row {name}");
    }

    #[tokio::test]
    async fn test_selected_deleted_row() {
        let (mut app, _rx, dir) = with_deleted_rows("selrow");
        select_row(&mut app, "gone.md");
        assert_eq!(
            app.selected_deleted_row(),
            Some(("gone.md".to_string(), false))
        );
        select_row(&mut app, "old");
        assert_eq!(app.selected_deleted_row(), Some(("old".to_string(), true)));
        select_row(&mut app, "notes.md");
        assert_eq!(app.selected_deleted_row(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_blocked_keys_warn_on_deleted_file() {
        let (mut app, mut rx, dir) = with_deleted_rows("blockfile");
        select_row(&mut app, "gone.md");
        for key in ['d', 'i', 'I', 'o'] {
            app.model.ui.toast = None;
            press(&mut app, KeyCode::Char(key)).await;
            assert_eq!(
                toast(&app),
                Some((
                    "gone.md was deleted. Enter shows its versions".to_string(),
                    ToastKind::Warning
                )),
                "key {key}"
            );
            assert!(app.model.ui.confirm_action.is_none(), "key {key}");
            assert!(rx.try_recv().is_err(), "key {key}");
            assert!(app.model.ui.terminal_requests.is_empty(), "key {key}");
        }
        assert!(dir.join("notes.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_blocked_keys_warn_on_deleted_dir() {
        let (mut app, mut rx, dir) = with_deleted_rows("blockdir");
        select_row(&mut app, "old");
        for key in ['d', 'i', 'I', 'o'] {
            app.model.ui.toast = None;
            press(&mut app, KeyCode::Char(key)).await;
            assert_eq!(
                toast(&app),
                Some(("old was deleted".to_string(), ToastKind::Warning)),
                "key {key}"
            );
            assert!(app.model.ui.confirm_action.is_none(), "key {key}");
            assert!(rx.try_recv().is_err(), "key {key}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_c_copies_newest_version_path() {
        let (mut app, _rx, dir) = with_deleted_rows("copyfile");
        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('c')).await;
        let expected = format!("{}/.stversions/gone~20261127-143005.md", dir.display());
        assert_eq!(
            app.model.ui.terminal_requests,
            vec![crate::model::TerminalRequest::Copy(expected)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_c_on_deleted_dir_copies_its_versions_path() {
        let (mut app, _rx, dir) = with_deleted_rows("copydir");
        select_row(&mut app, "old");
        press(&mut app, KeyCode::Char('c')).await;
        assert_eq!(
            app.model.ui.terminal_requests,
            vec![crate::model::TerminalRequest::Copy(format!(
                "{}/.stversions/old",
                dir.display()
            ))]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_c_unmapped_warns() {
        let (mut app, _rx, dir) = with_deleted_rows("copyunmapped");
        app.path_map = HashMap::from([("/elsewhere".to_string(), "/mnt".to_string())]);
        assert_eq!(app.deleted_row_host_path(), None);
        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('c')).await;
        assert!(app.model.ui.terminal_requests.is_empty());
        assert_eq!(
            toast(&app),
            Some((
                "Versions aren't mapped to this machine (path_map)".to_string(),
                ToastKind::Warning
            ))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_c_on_live_row_copies_its_path() {
        let (mut app, _rx, dir) = with_deleted_rows("copylive");
        select_row(&mut app, "notes.md");
        press(&mut app, KeyCode::Char('c')).await;
        assert_eq!(
            app.model.ui.terminal_requests,
            vec![crate::model::TerminalRequest::Copy(
                "/data/docs/notes.md".to_string()
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_enter_and_question_mark_on_deleted_file_preview_newest_version() {
        for key in [KeyCode::Enter, KeyCode::Char('?')] {
            let (mut app, _rx, dir) = with_deleted_rows("enterfile");
            select_row(&mut app, "gone.md");
            press(&mut app, key).await;
            let versions = popup(&app).versions.as_ref().expect("versions");
            assert!(!versions.has_current);
            assert_eq!(versions.selected, Some(0));
            assert_eq!(content(&app), Ok("gone\n"));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn test_question_mark_on_deleted_dir_warns_without_preview() {
        let (mut app, mut rx, dir) = with_deleted_rows("qdir");
        select_row(&mut app, "old");
        press(&mut app, KeyCode::Char('?')).await;
        assert!(app.model.ui.file_info_popup.is_none());
        assert_eq!(
            toast(&app),
            Some(("old was deleted".to_string(), ToastKind::Warning))
        );
        assert!(rx.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_enter_on_deleted_dir_opens_it_with_filter_rows() {
        let url = crate::test_http::spawn_json_stub("[]").await;
        let (mut app, _rx) = crate::test_support::create_test_app_at(&url);
        app.model.set_folders(vec![
            serde_json::from_value(serde_json::json!({
                "id": "docs", "label": "Docs", "path": "/data/docs",
                "paused": false, "type": "sendreceive", "versioning": {"type": "simple"}
            }))
            .unwrap(),
        ]);
        view_folder_root(&mut app, "docs", vec![file_item("notes.md")]);
        app.model.syncthing.connection_state = ConnectionState::Connected;
        app.model.syncthing.versions.insert(
            "docs".to_string(),
            crate::model::syncthing::FolderVersions {
                by_path: Some(HashMap::from([
                    ("old/x.md".to_string(), vec![version(NEWER)]),
                    ("old/sub/y.md".to_string(), vec![version(NEWER)]),
                ])),
                ..Default::default()
            },
        );
        assert!(matches!(app.toggle_versions_filter(), VersionsToggle::On));
        select_row(&mut app, "old");

        press(&mut app, KeyCode::Enter).await;
        assert_eq!(app.model.navigation.focus_level, 2);
        let level = &app.model.navigation.breadcrumb_trail[1];
        assert_eq!(level.prefix.as_deref(), Some("old/"));
        let names: Vec<_> = level
            .display_items()
            .iter()
            .map(|i| i.name.clone())
            .collect();
        assert_eq!(names, vec!["sub", "x.md"]);
        assert!(level.deleted_rows.contains("x.md") && level.deleted_rows.contains("sub"));
    }

    // ========================================
    // FILTER ROWS ON PARENT REPLIES, RECONNECT, LIVE DELETE
    // ========================================

    #[tokio::test]
    async fn test_parent_level_browse_reply_refreshes_filter_rows() {
        let (mut app, _rx) = browsing_held();
        press(&mut app, KeyCode::Char('v')).await;
        assert!(
            app.model.navigation.breadcrumb_trail[0]
                .deleted_rows
                .contains("gone.txt")
        );
        push_level(&mut app, "docs/", vec![file_item("c.txt")]);
        app.apply_versions_filter();

        handle_api_response(
            &mut app,
            ApiResponse::BrowseResult {
                folder_id: "f1".to_string(),
                prefix: None,
                items: Ok(vec![
                    file_item("a.txt"),
                    file_item("b.txt"),
                    dir_item("docs"),
                    file_item("gone.txt"),
                ]),
                requested_at: Instant::now() + Duration::from_secs(1),
            },
        );

        let root = &app.model.navigation.breadcrumb_trail[0];
        assert!(!root.deleted_rows.contains("gone.txt"));
        assert!(root.deleted_rows.contains("old"));
        assert!(rows(&app, 0).contains(&"gone.txt".to_string()));
    }

    #[tokio::test]
    async fn test_reconnect_refetches_held_versions() {
        let (mut app, mut rx) = browsing_held();
        app.model.syncthing.connection_state = ConnectionState::Connecting {
            attempt: 1,
            last_error: None,
            next_retry_secs: 5,
        };
        app.poll_folder_versions(Instant::now());
        assert_eq!(versions_requests(&mut rx), 0);

        handle_api_response(
            &mut app,
            ApiResponse::FolderStatusResult {
                folder_id: "f1".to_string(),
                status: Ok(crate::test_support::folder_status("idle")),
                requested_at: Instant::now(),
            },
        );
        assert_eq!(
            app.model.syncthing.connection_state,
            ConnectionState::Connected
        );
        app.poll_folder_versions(Instant::now());
        assert_eq!(versions_requests(&mut rx), 1);
        app.poll_folder_versions(Instant::now());
        assert_eq!(versions_requests(&mut rx), 0);
    }

    #[tokio::test]
    async fn test_d_on_live_row_with_filter_on_asks_to_delete() {
        let (mut app, _rx, dir) = with_deleted_rows("livedelete");
        app.model.navigation.breadcrumb_trail[0].translated_base_path = dir.display().to_string();
        select_row(&mut app, "notes.md");
        press(&mut app, KeyCode::Char('d')).await;
        assert!(matches!(
            app.model.ui.confirm_action,
            Some(crate::model::ConfirmAction::Delete { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // LATE VERSIONS REPLY AND OPEN PREVIEW
    // ========================================

    fn store_reply(app: &mut App, folder: &str, versions: HashMap<String, Vec<FileVersion>>) {
        let entry = app
            .model
            .syncthing
            .versions
            .entry(folder.to_string())
            .or_default();
        entry.generation = 9;
        app.apply_folder_versions(folder, 9, Ok(versions));
    }

    #[tokio::test]
    async fn test_late_reply_adds_versions_to_open_preview() {
        let (mut app, _rx, dir) = versioned_folder("late", &[(NEWER_FILE, b"newest\n")]);
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path = None;
        preview(&mut app, "notes.md").await;
        assert!(popup(&app).versions.is_none());

        store_reply(
            &mut app,
            "docs",
            HashMap::from([("notes.md".to_string(), vec![version(OLDER), version(NEWER)])]),
        );
        let versions = popup(&app).versions.as_ref().expect("versions appear");
        assert_eq!(versions.selected, None);
        assert!(versions.has_current);
        let times: Vec<&str> = versions
            .entries
            .iter()
            .map(|e| e.version_time.as_str())
            .collect();
        assert_eq!(times, [NEWER, OLDER]);
        assert_eq!(content(&app), Ok("current\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_late_reply_leaves_a_shown_version_alone() {
        let (mut app, _rx, dir) = versioned_folder(
            "lateshown",
            &[(NEWER_FILE, b"newest\n"), (OLDER_FILE, b"older\n")],
        );
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(entry(&app), Some(0));
        let before = popup(&app).versions.as_ref().map(|v| v.entries.len());
        assert_eq!(before, Some(2));

        store_reply(
            &mut app,
            "docs",
            HashMap::from([("notes.md".to_string(), vec![version(NEWER)])]),
        );
        let after = popup(&app).versions.as_ref().expect("versions");
        assert_eq!(Some(after.entries.len()), before);
        assert_eq!(after.selected, Some(0));
        assert_eq!(content(&app), Ok("newest\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_reply_for_another_folder_leaves_preview_alone() {
        let (mut app, _rx, dir) = versioned_folder("lateother", &[(NEWER_FILE, b"newest\n")]);
        app.model
            .syncthing
            .versions
            .get_mut("docs")
            .unwrap()
            .by_path = None;
        preview(&mut app, "notes.md").await;

        store_reply(
            &mut app,
            "elsewhere",
            HashMap::from([("notes.md".to_string(), vec![version(NEWER)])]),
        );
        assert!(popup(&app).versions.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // RESTORE
    // ========================================

    use crate::model::ConfirmAction;

    fn restore_requests(rx: &mut UnboundedReceiver<ApiRequest>) -> Vec<ApiRequest> {
        let mut out = Vec::new();
        while let Ok(req) = rx.try_recv() {
            if matches!(req, ApiRequest::RestoreVersion { .. }) {
                out.push(req);
            }
        }
        out
    }

    fn saved(time: &str) -> String {
        crate::logic::versions::list_time(time, &jiff::ZonedDateTime::now())
    }

    #[tokio::test]
    async fn test_u_on_version_asks_to_confirm() {
        let (mut app, _rx, dir) = versioned_folder("rask", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            app.model.ui.confirm_action,
            Some(ConfirmAction::RestoreVersion {
                folder_id: "docs".to_string(),
                path: "notes.md".to_string(),
                name: "notes.md".to_string(),
                version_time: NEWER.to_string(),
                saved: saved(NEWER),
                deleted: false,
                receive_only: false,
                trash_can_nested: false,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_capital_r_on_version_does_nothing() {
        let (mut app, _rx, dir) = versioned_folder("rcap", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('R')).await;
        assert!(app.model.ui.confirm_action.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_ctrl_u_still_scrolls_up() {
        let (mut app, _rx, dir) = versioned_folder("ctrlu", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        app.model.ui.file_info_popup.as_mut().unwrap().scroll_offset = 20;
        press_with(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(app.model.ui.confirm_action.is_none());
        assert_eq!(popup(&app).scroll_offset, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_u_on_current_warns() {
        let (mut app, _rx, dir) = versioned_folder("rcur", &[]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char('u')).await;
        assert!(app.model.ui.confirm_action.is_none());
        assert_eq!(
            toast(&app),
            Some((
                "Select a version with ] to restore it".to_string(),
                ToastKind::Warning
            ))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_u_while_restore_runs_toasts() {
        let (mut app, mut rx, dir) = versioned_folder("rrun", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('u')).await;
        press(&mut app, KeyCode::Char('y')).await;
        assert!(app.model.ui.restore_in_flight.is_some());
        press(&mut app, KeyCode::Char('u')).await;
        assert!(app.model.ui.confirm_action.is_none());
        assert_eq!(
            toast(&app),
            Some(("A restore is already running".to_string(), ToastKind::Info))
        );
        assert_eq!(restore_requests(&mut rx).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_u_while_the_file_undeletes_toasts() {
        let (mut app, mut rx, dir) = versioned_folder("uundel", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        app.record_pending("docs", "notes.md", PendingKind::Undeleting);
        press(&mut app, KeyCode::Char('u')).await;
        assert!(app.model.ui.confirm_action.is_none());
        assert_eq!(
            toast(&app),
            Some(("A restore is already running".to_string(), ToastKind::Info))
        );
        assert!(restore_requests(&mut rx).is_empty());

        app.model.pending.remove("docs", "notes.md");
        app.record_pending("docs", "other.md", PendingKind::Undeleting);
        press(&mut app, KeyCode::Char('u')).await;
        assert!(matches!(
            app.model.ui.confirm_action,
            Some(ConfirmAction::RestoreVersion { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_y_sends_one_restore() {
        let (mut app, mut rx, dir) = versioned_folder("ry", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('u')).await;
        press(&mut app, KeyCode::Char('y')).await;
        assert!(app.model.ui.confirm_action.is_none());
        let flight = app.model.ui.restore_in_flight.clone().expect("in flight");
        assert_eq!(flight.folder_id, "docs");
        assert_eq!(flight.path, "notes.md");
        assert_eq!(flight.name, "notes.md");
        assert_eq!(flight.saved, saved(NEWER));
        // A second confirmation answered while one runs sends nothing
        app.model.ui.confirm_action = Some(ConfirmAction::RestoreVersion {
            folder_id: "docs".to_string(),
            path: "other.md".to_string(),
            name: "other.md".to_string(),
            version_time: NEWER.to_string(),
            saved: saved(NEWER),
            deleted: false,
            receive_only: false,
            trash_can_nested: false,
        });
        press(&mut app, KeyCode::Char('y')).await;
        let sent = restore_requests(&mut rx);
        assert_eq!(sent.len(), 1);
        assert!(matches!(
            &sent[0],
            ApiRequest::RestoreVersion { folder_id, path, version_time }
                if folder_id == "docs" && path == "notes.md" && version_time == NEWER
        ));
        assert_eq!(app.model.ui.restore_in_flight.unwrap().path, "notes.md");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_n_and_esc_cancel_without_request() {
        let (mut app, mut rx, dir) = versioned_folder("rn", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        for key in [KeyCode::Char('n'), KeyCode::Char('N'), KeyCode::Esc] {
            press(&mut app, KeyCode::Char('u')).await;
            assert!(app.model.ui.confirm_action.is_some());
            press(&mut app, key).await;
            assert!(app.model.ui.confirm_action.is_none());
            assert!(app.model.ui.restore_in_flight.is_none());
            assert!(app.model.ui.file_info_popup.is_some());
        }
        assert!(restore_requests(&mut rx).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_deleted_and_receive_only_flags() {
        let (mut app, _rx, dir) =
            versioned_folder("rflags", &[("gone~20261127-143005.md", b"x\n")]);
        app.model.set_folders(vec![
            serde_json::from_value(serde_json::json!({
                "id": "docs", "label": "Docs", "path": dir.display().to_string(),
                "paused": false, "type": "receiveonly", "versioning": {"type": "simple"}
            }))
            .unwrap(),
        ]);
        app.model.navigation.breadcrumb_trail[0]
            .deleted_rows
            .insert("gone.md".to_string());
        preview(&mut app, "gone.md").await;
        let versions = popup(&app).versions.as_ref().expect("versions");
        assert!(!versions.has_current);
        press(&mut app, KeyCode::Char('u')).await;
        match &app.model.ui.confirm_action {
            Some(ConfirmAction::RestoreVersion {
                deleted,
                receive_only,
                trash_can_nested,
                ..
            }) => {
                assert!(*deleted);
                assert!(*receive_only);
                assert!(!*trash_can_nested);
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_trash_can_nested_only_with_a_current_file_in_a_subfolder() {
        let (mut app, _rx, dir) = versioned_folder("rtrash", &[]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/inner.md"), "inner\n").unwrap();
        for (path, current, nested) in [
            ("sub/inner.md", true, true),
            ("sub/inner.md", false, false),
            ("notes.md", true, false),
        ] {
            app.model.ui.confirm_action = None;
            app.model.ui.file_info_popup = None;
            preview(&mut app, "notes.md").await;
            let state = app.model.ui.file_info_popup.as_mut().unwrap();
            state.file_path = path.to_string();
            let versions = state.versions.as_mut().unwrap();
            versions.trash_can = true;
            versions.has_current = current;
            versions.selected = Some(0);
            press(&mut app, KeyCode::Char('u')).await;
            match &app.model.ui.confirm_action {
                Some(ConfirmAction::RestoreVersion {
                    trash_can_nested, ..
                }) => assert_eq!(*trash_can_nested, nested, "{path} current={current}"),
                other => panic!("{other:?}"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_confirmation_drawn_over_preview() {
        let (mut app, _rx, dir) = versioned_folder("rdraw", &[(NEWER_FILE, b"newest\n")]);
        preview(&mut app, "notes.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('u')).await;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        terminal.draw(|f| crate::ui::render(f, &mut app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Restore version"), "{text}");
        assert!(text.contains("y: restore"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // AFTER A RESTORE
    // ========================================

    use crate::model::types::RestoreInFlight;
    use crate::services::api::RestoreOutcome;

    /// Preview `name` in `versioned_folder`, step to its newest version and confirm its
    /// restore, with every request sent so far consumed
    async fn restoring(app: &mut App, rx: &mut UnboundedReceiver<ApiRequest>, name: &str) {
        preview(app, name).await;
        if entry(app).is_none() {
            press(app, KeyCode::Char(']')).await;
        }
        press(app, KeyCode::Char('u')).await;
        press(app, KeyCode::Char('y')).await;
        assert!(app.model.ui.restore_in_flight.is_some());
        while rx.try_recv().is_ok() {}
    }

    fn restored(app: &mut App, path: &str, outcome: RestoreOutcome) {
        handle_api_response(
            app,
            ApiResponse::VersionRestored {
                folder_id: "docs".to_string(),
                path: path.to_string(),
                outcome,
            },
        );
    }

    /// Paths of each rescan sent, and the number of versions fetches for `docs`
    fn follow_ups(rx: &mut UnboundedReceiver<ApiRequest>) -> (Vec<Vec<String>>, usize) {
        let (mut rescans, mut fetches) = (Vec::new(), 0);
        while let Ok(req) = rx.try_recv() {
            match req {
                ApiRequest::RescanFolder { folder_id, paths } if folder_id == "docs" => {
                    rescans.push(paths)
                }
                ApiRequest::GetFolderVersions { folder_id, .. } if folder_id == "docs" => {
                    fetches += 1
                }
                other => panic!("unexpected request {other:?}"),
            }
        }
        (rescans, fetches)
    }

    #[tokio::test]
    async fn test_restored_rescans_refetches_and_shows_current() {
        let (mut app, mut rx, dir) = versioned_folder("rdone", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;
        assert_eq!(content(&app), Ok("newest\n"));
        std::fs::write(dir.join("notes.md"), "restored\n").unwrap();

        restored(&mut app, "notes.md", RestoreOutcome::Restored);
        assert_eq!(follow_ups(&mut rx), (vec![vec!["notes.md".to_string()]], 1));
        assert!(app.model.ui.restore_in_flight.is_none());
        assert_eq!(entry(&app), None);
        assert_eq!(
            toast(&app),
            Some((
                format!("Restored notes.md from {}", saved(NEWER)),
                ToastKind::Success
            ))
        );

        assert_eq!(content(&app), Ok("newest\n"));
        app.load_pending_preview_entry().await;
        assert!(!app.model.ui.preview_reload_pending);
        assert_eq!(content(&app), Ok("restored\n"));
        assert!(popup(&app).diff.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_restored_deleted_file_becomes_current() {
        let (mut app, mut rx, dir) = with_deleted_rows("rdel");
        restoring(&mut app, &mut rx, "gone.md").await;
        assert!(!popup(&app).versions.as_ref().unwrap().has_current);
        std::fs::write(dir.join("gone.md"), "restored\n").unwrap();

        restored(&mut app, "gone.md", RestoreOutcome::Restored);
        assert!(
            !app.model.navigation.breadcrumb_trail[0]
                .deleted_rows
                .contains("gone.md")
        );
        let versions = popup(&app).versions.as_ref().expect("versions");
        assert!(versions.has_current);
        assert_eq!(versions.selected, None);
        app.load_pending_preview_entry().await;
        assert_eq!(content(&app), Ok("restored\n"));
        assert!(popup(&app).exists_on_disk);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reply to `docs`'s versions fetch in flight, through the handler
    fn docs_versions_reply(app: &mut App, versions: HashMap<String, Vec<FileVersion>>) {
        let generation = app.model.syncthing.versions["docs"].generation;
        handle_api_response(
            app,
            ApiResponse::FolderVersions {
                folder_id: "docs".to_string(),
                generation,
                result: Ok(versions),
            },
        );
    }

    #[tokio::test]
    async fn test_restored_file_stays_current_until_relisted() {
        let (mut app, mut rx, dir) = with_deleted_rows("rrelist");
        restoring(&mut app, &mut rx, "gone.md").await;
        std::fs::write(dir.join("gone.md"), "restored\n").unwrap();
        restored(&mut app, "gone.md", RestoreOutcome::Restored);
        app.load_pending_preview_entry().await;

        // The level isn't relisted, so each refiltering marks gone.md deleted again
        let held = HashMap::from([("gone.md".to_string(), vec![version(NEWER)])]);
        for reply in 1..=2 {
            docs_versions_reply(&mut app, held.clone());
            assert!(
                app.model.navigation.breadcrumb_trail[0]
                    .deleted_rows
                    .contains("gone.md")
            );
            let versions = popup(&app).versions.as_ref().expect("versions");
            assert!(versions.has_current, "reply {reply}");
            assert_eq!(versions.selected, None, "reply {reply}");
        }
        assert_eq!(content(&app), Ok("restored\n"));

        press(&mut app, KeyCode::Char(']')).await;
        press(&mut app, KeyCode::Char('u')).await;
        assert!(matches!(
            app.model.ui.confirm_action,
            Some(ConfirmAction::RestoreVersion { deleted: false, .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_gone_warns_and_moves_to_current() {
        let (mut app, mut rx, dir) = versioned_folder("rgone", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;

        restored(&mut app, "notes.md", RestoreOutcome::Gone);
        assert_eq!(follow_ups(&mut rx), (vec![], 1));
        assert!(app.model.ui.restore_in_flight.is_none());
        assert_eq!(entry(&app), None);
        assert_eq!(
            toast(&app),
            Some((
                "That version is gone. The list has been refreshed.".to_string(),
                ToastKind::Warning
            ))
        );
        app.load_pending_preview_entry().await;
        assert_eq!(content(&app), Ok("current\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_gone_on_deleted_file_keeps_its_version() {
        let (mut app, mut rx, dir) = with_deleted_rows("rgonedel");
        restoring(&mut app, &mut rx, "gone.md").await;

        restored(&mut app, "gone.md", RestoreOutcome::Gone);
        // The filter's fetch is still in flight, so the refetch queues behind it
        assert_eq!(follow_ups(&mut rx), (vec![], 0));
        assert!(app.model.syncthing.versions["docs"].queued);
        assert_eq!(entry(&app), Some(0));
        assert!(!app.model.ui.preview_reload_pending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_failed_toast_and_trash_can_hint() {
        let (mut app, mut rx, dir) = versioned_folder("rfail", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;

        restored(
            &mut app,
            "notes.md",
            RestoreOutcome::Failed("folder is paused".to_string()),
        );
        assert_eq!(follow_ups(&mut rx), (vec![vec!["notes.md".to_string()]], 1));
        assert!(app.model.ui.restore_in_flight.is_none());
        assert_eq!(entry(&app), Some(0));
        assert!(!app.model.ui.preview_reload_pending);
        assert_eq!(
            toast(&app),
            Some((
                "Failed to restore notes.md: folder is paused".to_string(),
                ToastKind::Error
            ))
        );

        app.model.ui.restore_in_flight = Some(RestoreInFlight {
            folder_id: "docs".to_string(),
            path: "sub/inner.md".to_string(),
            name: "inner.md".to_string(),
            saved: "Nov 26 09:12".to_string(),
            version_time: NEWER.to_string(),
            trash_can_nested: true,
        });
        restored(
            &mut app,
            "sub/inner.md",
            RestoreOutcome::Failed("no such file".to_string()),
        );
        assert_eq!(
            toast(&app),
            Some((
                "Failed to restore inner.md: no such file Trash can can't restore over an \
                 existing file in a subfolder. Move or delete the current file, then restore."
                    .to_string(),
                ToastKind::Error
            ))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_reply_without_matching_restore_is_ignored() {
        let (mut app, mut rx, dir) = versioned_folder("rnomatch", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;

        restored(&mut app, "other.md", RestoreOutcome::Restored);
        assert_eq!(follow_ups(&mut rx), (vec![], 0));
        assert_eq!(
            app.model.ui.restore_in_flight.as_ref().unwrap().path,
            "notes.md"
        );
        assert_eq!(entry(&app), Some(0));
        assert!(app.model.ui.toast.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_reply_after_preview_closed() {
        let (mut app, mut rx, dir) = versioned_folder("rclosed", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;
        app.model.ui.file_info_popup = None;

        restored(&mut app, "notes.md", RestoreOutcome::Restored);
        assert_eq!(follow_ups(&mut rx), (vec![vec!["notes.md".to_string()]], 1));
        assert_eq!(
            toast(&app),
            Some((
                format!("Restored notes.md from {}", saved(NEWER)),
                ToastKind::Success
            ))
        );
        assert!(!app.model.ui.preview_reload_pending);
        app.load_pending_preview_entry().await;
        assert!(app.model.ui.file_info_popup.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_reply_after_moving_to_another_file() {
        let (mut app, mut rx, dir) = versioned_folder(
            "rmoved",
            &[
                (NEWER_FILE, b"newest\n"),
                ("other~20261127-143005.md", b"other old\n"),
            ],
        );
        restoring(&mut app, &mut rx, "notes.md").await;
        preview(&mut app, "other.md").await;
        press(&mut app, KeyCode::Char(']')).await;
        assert_eq!(content(&app), Ok("other old\n"));
        app.model.ui.file_info_popup.as_mut().unwrap().scroll_offset = 1;

        restored(&mut app, "notes.md", RestoreOutcome::Restored);
        assert!(!app.model.ui.preview_reload_pending);
        assert_eq!(toast(&app).map(|(_, kind)| kind), Some(ToastKind::Success));
        app.load_pending_preview_entry().await;
        assert_eq!(popup(&app).file_path, "other.md");
        assert_eq!(entry(&app), Some(0));
        assert_eq!(content(&app), Ok("other old\n"));
        assert_eq!(popup(&app).scroll_offset, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ========================================
    // METADATA AFTER A RESTORE
    // ========================================

    const FILE_INFO: &str = r#"{"local":{"sequence":7},"global":{"sequence":7},"availability":[]}"#;

    fn empty_details() -> crate::api::FileDetails {
        crate::api::FileDetails {
            local: None,
            global: None,
            availability: vec![],
        }
    }

    fn refetch(rescanned: bool) -> crate::model::types::PreviewDetailsRefetch {
        crate::model::types::PreviewDetailsRefetch {
            folder_id: "docs".to_string(),
            path: "notes.md".to_string(),
            rescanned,
        }
    }

    #[tokio::test]
    async fn test_restore_takes_size_and_mod_time_of_version() {
        let (mut app, mut rx, dir) = versioned_folder("rmeta", &[(NEWER_FILE, b"newest\n")]);
        restoring(&mut app, &mut rx, "notes.md").await;
        let state = app.model.ui.file_info_popup.as_mut().unwrap();
        state.browse_item.size = 99;
        state.file_details = Some(empty_details());
        let version = &mut state.versions.as_mut().unwrap().entries[0];
        assert_eq!(version.version_time, NEWER);
        version.size = 10;
        version.mod_time = "2026-11-26T09:12:00Z".to_string();

        restored(&mut app, "notes.md", RestoreOutcome::Restored);
        let state = popup(&app);
        assert_eq!(state.browse_item.size, 10);
        assert_eq!(state.browse_item.mod_time, "2026-11-26T09:12:00Z");
        assert!(state.file_details.is_none());
        assert_eq!(app.model.ui.preview_details_refetch, Some(refetch(false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_gone_and_failed_leave_metadata() {
        for outcome in [
            RestoreOutcome::Gone,
            RestoreOutcome::Failed("no".to_string()),
        ] {
            let (mut app, mut rx, dir) = versioned_folder("rmetakeep", &[(NEWER_FILE, b"n\n")]);
            restoring(&mut app, &mut rx, "notes.md").await;
            let state = app.model.ui.file_info_popup.as_mut().unwrap();
            state.browse_item.size = 99;
            state.browse_item.mod_time = "2026-01-01T00:00:00Z".to_string();
            state.file_details = Some(empty_details());
            let selected = state.versions.as_ref().unwrap().selected;
            let failed = matches!(outcome, RestoreOutcome::Failed(_));

            restored(&mut app, "notes.md", outcome);
            let (rescans, fetches) = follow_ups(&mut rx);
            assert_eq!(
                rescans,
                if failed {
                    vec![vec!["notes.md".to_string()]]
                } else {
                    vec![]
                }
            );
            assert_eq!(fetches, 1);
            let state = popup(&app);
            if failed {
                assert_eq!(state.versions.as_ref().unwrap().selected, selected);
            }
            assert_eq!(state.browse_item.size, 99);
            assert_eq!(state.browse_item.mod_time, "2026-01-01T00:00:00Z");
            assert!(state.file_details.is_some());
            assert!(app.model.ui.preview_details_refetch.is_none());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    fn rescan_reply(app: &mut App, folder_id: &str) {
        handle_api_response(
            app,
            ApiResponse::RescanResult {
                folder_id: folder_id.to_string(),
                success: true,
                error: None,
            },
        );
    }

    #[test]
    fn test_rescan_reply_marks_preview_details_rescanned() {
        let (mut app, _rx) = setup();
        app.model.ui.preview_details_refetch = Some(refetch(false));
        rescan_reply(&mut app, "other");
        assert_eq!(app.model.ui.preview_details_refetch, Some(refetch(false)));
        rescan_reply(&mut app, "docs");
        assert_eq!(app.model.ui.preview_details_refetch, Some(refetch(true)));
    }

    #[tokio::test]
    async fn test_preview_details_fetched_after_rescan() {
        let url = crate::test_http::spawn_json_stub(FILE_INFO).await;
        let (mut app, _rx) = crate::test_support::create_test_app_at(&url);
        app.model.ui.file_info_popup = Some(FileInfoPopupState {
            folder_id: "docs".to_string(),
            file_path: "notes.md".to_string(),
            browse_item: file_item("notes.md"),
            file_details: None,
            file_content: Ok(String::new()),
            exists_on_disk: true,
            is_binary: false,
            is_image: false,
            art: None,
            archive: None,
            gzip: None,
            rendered_rows: None,
            scroll_offset: 0,
            raw_view: false,
            versions: None,
            diff: None,
            show_diff: true,
        });

        app.model.ui.preview_details_refetch = Some(refetch(false));
        app.load_pending_preview_details().await;
        assert!(popup(&app).file_details.is_none());
        assert_eq!(app.model.ui.preview_details_refetch, Some(refetch(false)));

        app.model.ui.preview_details_refetch = Some(refetch(true));
        app.load_pending_preview_details().await;
        assert!(app.model.ui.preview_details_refetch.is_none());
        let details = popup(&app).file_details.as_ref().expect("details");
        assert_eq!(details.local.as_ref().unwrap().sequence, 7);

        app.model.ui.file_info_popup.as_mut().unwrap().file_details = None;
        app.model.ui.file_info_popup.as_mut().unwrap().file_path = "other.md".to_string();
        app.model.ui.preview_details_refetch = Some(refetch(true));
        app.load_pending_preview_details().await;
        assert!(app.model.ui.preview_details_refetch.is_none());
        assert!(popup(&app).file_details.is_none());
    }

    // ========================================
    // UNDELETE
    // ========================================

    use crate::api::SyncState;
    use crate::logic::display::{ItemDisplay, level_item_display};
    use crate::logic::versions::{UndeleteOutcome, UndeleteResult};
    use crate::model::UndeleteTarget;
    use crate::model::pending::{PATH_DEADLINE, PendingKind};

    const GONE_TIME: &str = "2026-11-26T09:12:00Z";

    /// Notes at its root under the versions filter: `a.txt` exists, `gone.md` is a deleted
    /// file, `old` a deleted directory holding `old/a.md` and `old/sub/b.md`, and
    /// `docs/gone2.md` is deleted inside the existing `docs`. No request is in flight.
    fn undeleting() -> (App, UnboundedReceiver<ApiRequest>) {
        let versions = HashMap::from([
            ("a.txt".to_string(), vec![version("2026-01-01T10:00:00Z")]),
            (
                "gone.md".to_string(),
                vec![version("2026-11-20T08:00:00Z"), version(GONE_TIME)],
            ),
            ("old/a.md".to_string(), vec![version(GONE_TIME)]),
            ("old/sub/b.md".to_string(), vec![version(GONE_TIME)]),
            ("docs/gone2.md".to_string(), vec![version(GONE_TIME)]),
        ]);
        let (mut app, mut rx) = browsing_holding(versions.clone());
        assert!(matches!(app.toggle_versions_filter(), VersionsToggle::On));
        let (_, generation) = sent_versions(&mut rx).expect("refetch");
        app.apply_folder_versions("f1", generation, Ok(versions));
        assert!(rx.try_recv().is_err());
        (app, rx)
    }

    fn pending_kind(app: &App, path: &str) -> Option<PendingKind> {
        app.model.pending.get("f1", path).map(|c| c.kind.clone())
    }

    /// Versions fetches, status requests and root listings of `f1` sent since the last call
    fn undelete_follow_ups(rx: &mut UnboundedReceiver<ApiRequest>) -> (usize, usize, usize) {
        let (mut fetches, mut statuses, mut listings) = (0, 0, 0);
        while let Ok(req) = rx.try_recv() {
            match req {
                ApiRequest::GetFolderVersions { folder_id, .. } if folder_id == "f1" => {
                    fetches += 1
                }
                ApiRequest::GetFolderStatus { folder_id, .. } if folder_id == "f1" => statuses += 1,
                ApiRequest::BrowseFolder {
                    folder_id, prefix, ..
                } if folder_id == "f1" && prefix.is_none() => listings += 1,
                other => panic!("unexpected request {other:?}"),
            }
        }
        (fetches, statuses, listings)
    }

    fn row_display(app: &App, name: &str) -> Option<ItemDisplay> {
        let level = &app.model.navigation.breadcrumb_trail[0];
        let item = level.display_items().iter().find(|i| i.name == name)?;
        level_item_display(&app.model.syncthing, level, item, &app.model.pending)
    }

    /// Start the undelete of the root row `name` and drop the requests it sent
    fn start_row(app: &mut App, rx: &mut UnboundedReceiver<ApiRequest>, name: &str) {
        select_row(app, name);
        let target = app.undelete_target().expect("deleted row");
        app.start_undelete(&target);
        while rx.try_recv().is_ok() {}
    }

    /// Failed paths fail with `denied`
    fn undelete_done(
        restored: &[&str],
        present: &[&str],
        skipped: &[&str],
        failed: &[&str],
    ) -> UndeleteOutcome {
        let owned = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect();
        UndeleteOutcome::Done(UndeleteResult {
            restored: owned(restored),
            skipped: owned(skipped),
            failed: failed
                .iter()
                .map(|p| (p.to_string(), "denied".to_string()))
                .collect(),
            present: owned(present),
        })
    }

    fn undeleted(app: &mut App, path: &str, is_dir: bool, outcome: UndeleteOutcome) {
        handle_api_response(
            app,
            ApiResponse::Undeleted {
                folder_id: "f1".to_string(),
                path: path.to_string(),
                is_dir,
                outcome,
            },
        );
    }

    #[test]
    fn test_undelete_target_for_deleted_folder_row() {
        let (mut app, _rx) = undeleting();
        select_row(&mut app, "old");
        assert_eq!(
            app.undelete_target(),
            Some(UndeleteTarget {
                folder_id: "f1".to_string(),
                path: "old".to_string(),
                label: "old/".to_string(),
                is_dir: true,
                paths: vec!["old/a.md".to_string(), "old/sub/b.md".to_string()],
                saved: None,
            })
        );
        select_row(&mut app, "gone.md");
        assert_eq!(
            app.undelete_target(),
            Some(UndeleteTarget {
                folder_id: "f1".to_string(),
                path: "gone.md".to_string(),
                label: "gone.md".to_string(),
                is_dir: false,
                paths: vec!["gone.md".to_string()],
                saved: Some(saved(GONE_TIME)),
            })
        );
        for name in ["a.txt", "docs"] {
            select_row(&mut app, name);
            assert_eq!(app.undelete_target(), None, "{name}");
        }
    }

    #[test]
    fn test_undelete_target_in_a_subfolder() {
        let (mut app, _rx) = undeleting();
        push_level(&mut app, "docs/", vec![file_item("c.txt")]);
        app.apply_versions_filter();
        let level = &mut app.model.navigation.breadcrumb_trail[1];
        level.selected_index = level
            .display_items()
            .iter()
            .position(|i| i.name == "gone2.md");
        let target = app.undelete_target().expect("deleted row");
        assert_eq!(target.path, "docs/gone2.md");
        assert_eq!(target.label, "gone2.md");
        assert_eq!(target.paths, vec!["docs/gone2.md".to_string()]);
    }

    #[test]
    fn test_start_undelete_records_and_sends() {
        let (mut app, mut rx) = undeleting();
        for (name, is_dir, paths) in [
            ("old", true, vec!["old", "old/a.md", "old/sub/b.md"]),
            ("gone.md", false, vec!["gone.md"]),
        ] {
            select_row(&mut app, name);
            let target = app.undelete_target().expect("deleted row");
            app.start_undelete(&target);
            for path in paths {
                assert_eq!(
                    pending_kind(&app, path),
                    Some(PendingKind::Undeleting),
                    "{path}"
                );
            }
            let sent: Vec<ApiRequest> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert!(
                matches!(
                    &sent[0],
                    ApiRequest::UndeleteFromVersions {
                        folder_id,
                        path,
                        is_dir: dir,
                        receive_only: false,
                    } if folder_id == "f1" && path == name && *dir == is_dir
                ),
                "{sent:?}"
            );
        }
    }

    /// `undeleting` in a Receive Only folder
    fn undeleting_receive_only() -> (App, UnboundedReceiver<ApiRequest>) {
        let (mut app, rx) = undeleting();
        let mut folder = notes("simple", false);
        folder.folder_type = "receiveonly".to_string();
        app.model.set_folders(vec![folder]);
        (app, rx)
    }

    #[test]
    fn test_start_undelete_names_a_receive_only_folder() {
        let (mut app, mut rx) = undeleting_receive_only();
        select_row(&mut app, "old");
        let target = app.undelete_target().expect("deleted row");
        app.start_undelete(&target);
        let sent: Vec<ApiRequest> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ApiRequest::UndeleteFromVersions {
                    receive_only: true,
                    ..
                }]
            ),
            "{sent:?}"
        );
    }

    #[test]
    fn test_finish_undelete_resolves_paths() {
        let (mut app, mut rx) = undeleting();
        for path in ["old/a", "old/b", "old/c", "old/d", "old2/x", "other.md"] {
            app.record_pending("f1", path, PendingKind::Undeleting);
        }
        let before = Instant::now();
        app.finish_undelete(
            "f1",
            "old",
            &undelete_done(&["old/a", "old/b"], &["old/a"], &["old/c"], &["old/d"]),
        );
        let after = Instant::now();
        for path in ["old/a", "old/c", "old/d"] {
            assert_eq!(pending_kind(&app, path), None, "{path}");
        }
        let b = app.model.pending.get("f1", "old/b").expect("old/b pending");
        assert_eq!(b.kind, PendingKind::Undeleting);
        let deadline = b.deadline.expect("deadline");
        assert!(deadline >= before + PATH_DEADLINE && deadline <= after + PATH_DEADLINE);
        for path in ["old2/x", "other.md"] {
            let change = app.model.pending.get("f1", path).expect(path);
            assert!(change.deadline.is_none(), "{path}");
        }
        assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 1));
    }

    #[test]
    fn test_finish_undelete_drops_paths_it_did_not_post() {
        let (mut app, _rx) = undeleting();
        app.record_pending("f1", "old/pruned", PendingKind::Undeleting);
        app.record_pending("f1", "old/c", PendingKind::Unignored);
        app.finish_undelete("f1", "old", &undelete_done(&[], &[], &["old/c"], &[]));
        assert_eq!(pending_kind(&app, "old/pruned"), None);
        assert_eq!(pending_kind(&app, "old/c"), Some(PendingKind::Unignored));
    }

    #[test]
    fn test_finish_undelete_failed_clears_all() {
        let (mut app, mut rx) = undeleting();
        for path in ["old/a.md", "old/sub/b.md", "old2/c.md"] {
            app.record_pending("f1", path, PendingKind::Undeleting);
        }
        app.finish_undelete(
            "f1",
            "old",
            &UndeleteOutcome::Failed("folder is paused".to_string()),
        );
        assert!(!app.model.pending.undeleting_at_or_below("f1", "old"));
        assert_eq!(
            pending_kind(&app, "old2/c.md"),
            Some(PendingKind::Undeleting)
        );
        assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 0));
    }

    #[test]
    fn test_finish_undelete_no_answer_keeps_paths_with_deadline() {
        let (mut app, mut rx) = undeleting();
        for path in ["old", "old/a.md", "old/sub/b.md", "old2/c.md"] {
            app.record_pending("f1", path, PendingKind::Undeleting);
        }
        let before = Instant::now();
        app.finish_undelete(
            "f1",
            "old",
            &UndeleteOutcome::NoAnswer("operation timed out".to_string()),
        );
        let after = Instant::now();
        for path in ["old", "old/a.md", "old/sub/b.md"] {
            let change = app.model.pending.get("f1", path).expect(path);
            assert_eq!(change.kind, PendingKind::Undeleting, "{path}");
            let deadline = change.deadline.expect("deadline");
            assert!(
                deadline >= before + PATH_DEADLINE && deadline <= after + PATH_DEADLINE,
                "{path}"
            );
        }
        let other = app.model.pending.get("f1", "old2/c.md").expect("old2/c.md");
        assert!(other.deadline.is_none());
        assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 1));
    }

    #[test]
    fn test_restored_row_stays_syncing_until_listed() {
        for (name, is_dir, files) in [
            ("old", true, vec!["old/a.md", "old/sub/b.md"]),
            ("gone.md", false, vec!["gone.md"]),
        ] {
            let (mut app, mut rx) = undeleting();
            start_row(&mut app, &mut rx, name);
            undeleted(
                &mut app,
                name,
                is_dir,
                undelete_done(&files, &files, &[], &[]),
            );
            let row = app.model.pending.get("f1", name).expect(name);
            assert!(row.deadline.is_some(), "{name}");
            assert_eq!(
                row_display(&app, name),
                Some(ItemDisplay::State(SyncState::Syncing)),
                "{name}"
            );
            assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 1), "{name}");

            let mut items = vec![
                file_item("a.txt"),
                file_item("b.txt"),
                dir_item("docs"),
                dir_item("empty"),
            ];
            items.push(if is_dir {
                dir_item(name)
            } else {
                file_item(name)
            });
            handle_api_response(
                &mut app,
                ApiResponse::BrowseResult {
                    folder_id: "f1".to_string(),
                    prefix: None,
                    items: Ok(items),
                    requested_at: Instant::now(),
                },
            );
            assert_eq!(pending_kind(&app, name), None, "{name}");
            assert!(
                !app.model.navigation.breadcrumb_trail[0]
                    .deleted_rows
                    .contains(name),
                "{name}"
            );
            assert_ne!(
                row_display(&app, name),
                Some(ItemDisplay::VersionsOnly),
                "{name}"
            );
        }
    }

    #[test]
    fn test_listing_without_the_row_keeps_it_syncing() {
        let (mut app, mut rx) = undeleting();
        start_row(&mut app, &mut rx, "old");
        let both = ["old/a.md", "old/sub/b.md"];
        undeleted(&mut app, "old", true, undelete_done(&both, &both, &[], &[]));
        handle_api_response(
            &mut app,
            ApiResponse::BrowseResult {
                folder_id: "f1".to_string(),
                prefix: None,
                items: Ok(vec![file_item("a.txt"), dir_item("docs")]),
                requested_at: Instant::now(),
            },
        );
        assert_eq!(pending_kind(&app, "old"), Some(PendingKind::Undeleting));
        assert_eq!(
            row_display(&app, "old"),
            Some(ItemDisplay::State(SyncState::Syncing))
        );
    }

    #[test]
    fn test_finish_undelete_without_restores_drops_row() {
        let both = ["old/a.md", "old/sub/b.md"];
        for outcome in [
            undelete_done(&[], &[], &both, &[]),
            undelete_done(&[], &[], &[], &both),
            UndeleteOutcome::Failed("folder is paused".to_string()),
        ] {
            let (mut app, mut rx) = undeleting();
            start_row(&mut app, &mut rx, "old");
            app.finish_undelete("f1", "old", &outcome);
            assert!(
                !app.model.pending.undeleting_at_or_below("f1", "old"),
                "{outcome:?}"
            );
            assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 0), "{outcome:?}");
            assert_eq!(
                row_display(&app, "old"),
                Some(ItemDisplay::VersionsOnly),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn test_undeleted_reply_toasts() {
        let (mut app, _rx) = undeleting();
        let paused = || UndeleteOutcome::Failed("folder is paused".to_string());
        for (path, is_dir, outcome, expected) in [
            (
                "old",
                true,
                undelete_done(&["old/a.md", "old/sub/b.md"], &[], &[], &[]),
                ("Restored 2 files in old/", ToastKind::Success),
            ),
            (
                "notes.md",
                false,
                paused(),
                (
                    "Failed to restore notes.md: folder is paused",
                    ToastKind::Error,
                ),
            ),
            (
                "docs/gone2.md",
                false,
                paused(),
                (
                    "Failed to restore gone2.md: folder is paused",
                    ToastKind::Error,
                ),
            ),
            (
                "docs/old",
                true,
                undelete_done(&[], &[], &["docs/old/a.md"], &[]),
                ("Nothing to restore in old/", ToastKind::Warning),
            ),
            (
                "docs/old",
                true,
                undelete_done(&["docs/old/a.md"], &[], &[], &["docs/old/sub/x.md"]),
                (
                    "Restored 1 of 2 files in old/. sub/x.md: denied",
                    ToastKind::Error,
                ),
            ),
            (
                "old",
                true,
                UndeleteOutcome::NoAnswer("operation timed out".to_string()),
                (
                    "No answer from Syncthing for old/. It may still be restoring.",
                    ToastKind::Warning,
                ),
            ),
        ] {
            app.model.ui.toast = None;
            undeleted(&mut app, path, is_dir, outcome);
            assert_eq!(
                toast(&app),
                Some((expected.0.to_string(), expected.1)),
                "{path}"
            );
        }
    }

    #[test]
    fn test_undeleted_reply_after_leaving_folder() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "old");
        let target = app.undelete_target().expect("deleted row");
        app.start_undelete(&target);
        while rx.try_recv().is_ok() {}

        app.clear_versions_filter(false, None);
        app.drop_folder_versions();
        app.model.navigation.breadcrumb_trail.clear();
        app.model.navigation.focus_level = 0;

        let both = ["old/a.md", "old/sub/b.md"];
        undeleted(&mut app, "old", true, undelete_done(&both, &both, &[], &[]));
        assert_eq!(
            toast(&app),
            Some(("Restored 2 files in old/".to_string(), ToastKind::Success))
        );
        for path in both {
            assert_eq!(pending_kind(&app, path), None, "{path}");
        }
        let row = app.model.pending.get("f1", "old").expect("row change");
        assert!(row.deadline.is_some());
        assert_eq!(undelete_follow_ups(&mut rx), (1, 1, 0));
    }

    // ========================================
    // `u` ON ROWS
    // ========================================

    fn undelete_requests(rx: &mut UnboundedReceiver<ApiRequest>) -> Vec<ApiRequest> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|req| matches!(req, ApiRequest::UndeleteFromVersions { .. }))
            .collect()
    }

    #[tokio::test]
    async fn test_u_on_deleted_file_restores_at_once() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            toast(&app),
            Some((
                format!("Restoring gone.md from {}\u{2026}", saved(GONE_TIME)),
                ToastKind::Success
            ))
        );
        let sent = undelete_requests(&mut rx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(app.model.ui.confirm_action.is_none());
        assert!(app.model.pending.undeleting_at_or_below("f1", "gone.md"));
    }

    #[tokio::test]
    async fn test_u_on_deleted_folder_confirms() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "old");
        press(&mut app, KeyCode::Char('u')).await;
        match &app.model.ui.confirm_action {
            Some(ConfirmAction::UndeleteFolder {
                target,
                receive_only,
            }) => {
                assert_eq!(target.paths.len(), 2);
                assert_eq!(target.label, "old/");
                assert!(!receive_only);
            }
            other => panic!("{other:?}"),
        }
        assert!(undelete_requests(&mut rx).is_empty());

        press(&mut app, KeyCode::Char('y')).await;
        assert!(app.model.ui.confirm_action.is_none());
        assert_eq!(
            toast(&app),
            Some((
                "Restoring 2 files in old/\u{2026}".to_string(),
                ToastKind::Success
            ))
        );
        assert_eq!(undelete_requests(&mut rx).len(), 1);

        for key in [KeyCode::Char('n'), KeyCode::Esc] {
            let (mut app, mut rx) = undeleting();
            select_row(&mut app, "old");
            press(&mut app, KeyCode::Char('u')).await;
            press(&mut app, key).await;
            assert!(app.model.ui.confirm_action.is_none(), "{key:?}");
            assert!(undelete_requests(&mut rx).is_empty(), "{key:?}");
            assert!(!app.model.pending.undeleting_at_or_below("f1", "old"));
        }
    }

    #[tokio::test]
    async fn test_u_on_deleted_folder_in_receive_only_folder() {
        let (mut app, mut rx) = undeleting_receive_only();
        select_row(&mut app, "old");
        press(&mut app, KeyCode::Char('u')).await;
        match &app.model.ui.confirm_action {
            Some(ConfirmAction::UndeleteFolder {
                target,
                receive_only,
            }) => {
                assert_eq!(target.label, "old/");
                assert!(*receive_only);
            }
            other => panic!("{other:?}"),
        }
        assert!(undelete_requests(&mut rx).is_empty());

        press(&mut app, KeyCode::Char('y')).await;
        let sent = undelete_requests(&mut rx);
        assert!(
            matches!(
                sent.as_slice(),
                [ApiRequest::UndeleteFromVersions {
                    receive_only: true,
                    ..
                }]
            ),
            "{sent:?}"
        );
    }

    #[tokio::test]
    async fn test_u_twice_on_same_row() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "old");
        press(&mut app, KeyCode::Char('u')).await;
        press(&mut app, KeyCode::Char('y')).await;
        assert_eq!(undelete_requests(&mut rx).len(), 1);

        app.model.ui.toast = None;
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            toast(&app),
            Some((
                "old/ is already being restored".to_string(),
                ToastKind::Info
            ))
        );
        assert!(app.model.ui.confirm_action.is_none());
        assert!(undelete_requests(&mut rx).is_empty());

        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('u')).await;
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            toast(&app),
            Some((
                "gone.md is already being restored".to_string(),
                ToastKind::Info
            ))
        );
        assert_eq!(undelete_requests(&mut rx).len(), 1);
    }

    fn previewing_restore(app: &mut App, path: &str) {
        app.model.ui.restore_in_flight = Some(RestoreInFlight {
            folder_id: "f1".to_string(),
            path: path.to_string(),
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            saved: saved(GONE_TIME),
            version_time: GONE_TIME.to_string(),
            trash_can_nested: false,
        });
    }

    #[tokio::test]
    async fn test_u_on_deleted_row_while_a_preview_restore_runs_below() {
        for (row, restoring, label) in [
            ("gone.md", "gone.md", "gone.md"),
            ("old", "old/sub/b.md", "old/"),
        ] {
            let (mut app, mut rx) = undeleting();
            previewing_restore(&mut app, restoring);
            select_row(&mut app, row);
            press(&mut app, KeyCode::Char('u')).await;
            assert_eq!(
                toast(&app),
                Some((
                    format!("{label} is already being restored"),
                    ToastKind::Info
                )),
                "{row}"
            );
            assert!(app.model.ui.confirm_action.is_none(), "{row}");
            assert!(undelete_requests(&mut rx).is_empty(), "{row}");
            assert!(
                !app.model.pending.undeleting_at_or_below("f1", row),
                "{row}"
            );
        }
    }

    #[tokio::test]
    async fn test_u_on_deleted_file_while_another_preview_restore_runs() {
        let (mut app, mut rx) = undeleting();
        previewing_restore(&mut app, "old2/gone.md");
        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(undelete_requests(&mut rx).len(), 1);
    }

    #[tokio::test]
    async fn test_rescan_reply_does_not_expire_running_undelete() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "gone.md");
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(undelete_requests(&mut rx).len(), 1);

        rescan_reply(&mut app, "f1");
        app.expire_pending(Instant::now() + PATH_DEADLINE + Duration::from_secs(1));
        assert_eq!(pending_kind(&app, "gone.md"), Some(PendingKind::Undeleting));

        app.model.ui.toast = None;
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            toast(&app),
            Some((
                "gone.md is already being restored".to_string(),
                ToastKind::Info
            ))
        );
        assert!(undelete_requests(&mut rx).is_empty());
    }

    #[tokio::test]
    async fn test_u_on_existing_row_keeps_undelete_rules() {
        let (mut app, mut rx) = undeleting();
        select_row(&mut app, "a.txt");
        press(&mut app, KeyCode::Char('u')).await;
        assert_eq!(
            toast(&app),
            Some((
                "Only files deleted on this device can be undeleted".to_string(),
                ToastKind::Warning
            ))
        );
        assert!(undelete_requests(&mut rx).is_empty());
    }
}
