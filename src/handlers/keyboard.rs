//! Keyboard Input Handler
//!
//! Handles all keyboard input and user interactions.
//! This is the largest handler, processing ~60 different key combinations.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

use crate::App;
use crate::model::pending::PendingKind;
use crate::model::{self, ConfirmAction};

/// Check if folder history modal should load more files
///
/// Returns true if user is near bottom (within 10 items) and more files are available
fn should_load_more_history(modal: &crate::model::types::FolderHistoryModal) -> bool {
    let near_bottom = modal.selected_index >= modal.entries.len().saturating_sub(10);
    near_bottom && !modal.loading && modal.has_more
}

/// Set the menu's folder to `group`, then regroup the list and report the outcome.
/// Choosing the folder's current group sends nothing.
async fn apply_folder_group(
    app: &mut App,
    menu: &crate::model::types::FolderGroupMenuState,
    group: String,
) {
    if group == menu.current_group {
        return;
    }
    match app.client.set_folder_group(&menu.folder_id, &group).await {
        Ok(()) => {
            app.model.set_folder_group(&menu.folder_id, &group);
            if group.is_empty() {
                app.model
                    .ui
                    .show_success(format!("{} removed from its group", menu.folder_label));
            } else {
                app.model
                    .ui
                    .show_success(format!("{} moved to {}", menu.folder_label, group));
            }
        }
        Err(e) => app
            .model
            .ui
            .show_error(format!("Failed to set group: {}", e)),
    }
}

/// Save `versioning` for the menu's folder and report the outcome. True when Syncthing took it.
async fn apply_versioning(
    app: &mut App,
    menu: &crate::model::types::VersioningMenuState,
    versioning: crate::api::Versioning,
) -> bool {
    match app
        .save_versioning(&menu.folder_id, versioning.clone())
        .await
    {
        Ok(()) => {
            let message = crate::logic::versioning::saved_toast(
                &menu.folder_label,
                &versioning,
                &menu.location,
                menu.folder_paused,
            );
            app.model.ui.show_success(message);
            true
        }
        Err(e) => {
            app.model
                .ui
                .show_error(format!("Failed to set versioning: {:#}", e));
            false
        }
    }
}

/// Handle keyboard input
///
/// Processes all keyboard events and dispatches to appropriate actions.
/// The Ignored icon stays until FileInfo returns, so this is the immediate feedback.
fn unignore_toast(item_name: &str) -> String {
    format!("Unignored {}, rescanning...", item_name)
}

fn unignore_blocked_toast(path: &std::path::Path) -> String {
    format!(
        "Cannot un-ignore: deletion in progress for {}",
        path.display()
    )
}

/// Movement in the log viewer: rows in the list, or lines in the detail view
enum LogMotion {
    By(i16),
    First,
    Last,
}

/// Lines `PageUp`/`PageDown` and `Ctrl-b`/`Ctrl-f` scroll the preview; `Ctrl-u`/`Ctrl-d` half
const PREVIEW_PAGE: u16 = 20;

/// The motion for a key other than `g`
fn log_motion(key: &KeyEvent, vim: bool) -> Option<LogMotion> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Up => LogMotion::By(-1),
        KeyCode::Down => LogMotion::By(1),
        KeyCode::PageUp => LogMotion::By(-10),
        KeyCode::PageDown => LogMotion::By(10),
        KeyCode::Home => LogMotion::First,
        KeyCode::End => LogMotion::Last,
        KeyCode::Char('k') if vim => LogMotion::By(-1),
        KeyCode::Char('j') if vim => LogMotion::By(1),
        KeyCode::Char('G') if vim => LogMotion::Last,
        KeyCode::Char('u') if vim && ctrl => LogMotion::By(-5),
        KeyCode::Char('d') if vim && ctrl => LogMotion::By(5),
        KeyCode::Char('b') if vim && ctrl => LogMotion::By(-10),
        KeyCode::Char('f') if vim && ctrl => LogMotion::By(10),
        _ => return None,
    })
}

fn handle_system_log_key(app: &mut App, key: KeyEvent) {
    use crate::logic::system_log;

    let vim = app.model.ui.vim_mode;
    let g_pressed = vim && key.code == KeyCode::Char('g');
    let (vim_state, jump_to_first) =
        crate::logic::ui::next_vim_command_state(app.model.ui.vim_command_state, g_pressed);
    app.model.ui.vim_command_state = vim_state;
    let motion = if jump_to_first {
        Some(LogMotion::First)
    } else {
        log_motion(&key, vim)
    };

    let Some(state) = app.model.ui.system_log.as_mut() else {
        return;
    };
    match (motion, state.detail.as_mut()) {
        (Some(LogMotion::By(n)), Some(detail)) => {
            detail.scroll = detail.scroll.saturating_add_signed(n)
        }
        (Some(LogMotion::First), Some(detail)) => detail.scroll = 0,
        // Drawing clamps it to the last line
        (Some(LogMotion::Last), Some(detail)) => detail.scroll = u16::MAX,
        (Some(LogMotion::By(n)), None) => system_log::move_selection(state, n.into()),
        (Some(LogMotion::First), None) => system_log::select_first(state),
        (Some(LogMotion::Last), None) => system_log::select_last(state),
        (None, Some(_)) => {
            if key.code == KeyCode::Esc {
                state.detail = None;
            }
        }
        (None, None) => match key.code {
            KeyCode::Esc => app.close_system_log(),
            KeyCode::Char('L') => system_log::cycle_filter(state),
            KeyCode::Enter => {
                state.detail = state.selected.and_then(|i| state.lines.get(i)).map(|line| {
                    crate::model::types::LogDetail {
                        line: line.clone(),
                        scroll: 0,
                    }
                });
            }
            _ => {}
        },
    }
}

pub async fn handle_key(app: &mut App, key: KeyEvent) -> Result<()> {
    // Update last user action timestamp for idle detection
    app.model.performance.last_user_action = Instant::now();

    // Handle setup help dialog first (shown when no cache and connection fails)
    if app.model.ui.show_setup_help {
        match key.code {
            KeyCode::Char('r') | KeyCode::Char('R') => {
                // Close dialog and let automatic background retry continue
                app.model.ui.show_setup_help = false;
                return Ok(());
            }
            KeyCode::Char('c') | KeyCode::Char('C') => {
                // Copy config path to clipboard
                let path = app.model.ui.config_path.clone();
                let outcome = match app.configured_clipboard_command() {
                    Some(command) => crate::app::file_ops::run_clipboard_command(&command, &path),
                    None => {
                        app.model
                            .ui
                            .terminal_requests
                            .push(crate::model::TerminalRequest::Copy(path.clone()));
                        crate::app::file_ops::CopyOutcome::SentToTerminal(path)
                    }
                };
                match outcome {
                    crate::app::file_ops::CopyOutcome::Copied(_) => app
                        .model
                        .ui
                        .show_success("Config path copied to clipboard".to_string()),
                    crate::app::file_ops::CopyOutcome::Failed { error, .. } => app
                        .model
                        .ui
                        .show_error(format!("Failed to copy: {}", error)),
                    crate::app::file_ops::CopyOutcome::Invalid(message) => {
                        app.model.ui.show_error(message)
                    }
                    crate::app::file_ops::CopyOutcome::SentToTerminal(_) => app
                        .model
                        .ui
                        .show_success("Config path sent to the terminal clipboard".to_string()),
                    crate::app::file_ops::CopyOutcome::NothingToCopy => {}
                }
                return Ok(());
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                // Quit app
                app.model.ui.should_quit = true;
                return Ok(());
            }
            _ => {
                // Ignore other keys while setup help is showing
                return Ok(());
            }
        }
    }

    // Handle unified confirmation prompts first
    if let Some(action) = app.model.ui.confirm_action.clone() {
        // Handle Rescan separately (needs y/f/n instead of y/n)
        if let ConfirmAction::Rescan {
            folder_id,
            folder_label,
        } = action
        {
            match key.code {
                KeyCode::Char('y') => {
                    // Normal rescan
                    app.model.ui.confirm_action = None;
                    let _ = app.rescan_selected_folder();
                    app.model
                        .ui
                        .show_info(format!("Rescanning {}...", folder_label));
                }
                KeyCode::Char('f') => {
                    // Force refresh
                    app.model.ui.confirm_action = None;
                    let _ = app.force_refresh_folder(&folder_id);
                    app.model
                        .ui
                        .show_info(format!("Force refreshing {}...", folder_label));
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    // Cancel
                    app.model.ui.confirm_action = None;
                }
                _ => {} // Ignore other keys while dialog is open
            }
            return Ok(());
        }

        // Handle other confirmation dialogs (y/n only)
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                // User confirmed - execute the action
                app.model.ui.confirm_action = None;

                match action {
                    ConfirmAction::Revert {
                        folder_id,
                        changed_files,
                    } => {
                        if let Err(error) =
                            app.revert_folder_changes(&folder_id, &changed_files).await
                        {
                            let label = app
                                .model
                                .syncthing
                                .get_folder(&folder_id)
                                .and_then(|f| f.label.clone())
                                .unwrap_or_else(|| folder_id.clone());
                            app.model
                                .ui
                                .show_error(format!("Failed to revert {}: {}", label, error));
                        }
                        app.refresh_folder_statuses_nonblocking();
                    }
                    ConfirmAction::Delete {
                        path, is_dir, name, ..
                    } => {
                        // Delete file or directory
                        let delete_result = if is_dir {
                            std::fs::remove_dir_all(&path)
                        } else {
                            std::fs::remove_file(&path)
                        };

                        if let Err(error) = &delete_result {
                            app.model
                                .ui
                                .show_error(format!("Failed to delete {}: {}", name, error));
                        } else {
                            let mut deleted: Option<(String, String)> = None;
                            // Get current folder info for cache invalidation
                            if app.model.navigation.focus_level > 0
                                && !app.model.navigation.breadcrumb_trail.is_empty()
                            {
                                let level_idx = app.model.navigation.focus_level - 1;

                                // Extract all needed data first (immutable borrow)
                                let deletion_info = if let Some(level) =
                                    app.model.navigation.breadcrumb_trail.get(level_idx)
                                {
                                    let selected_idx = level.selected_index;
                                    selected_idx.and_then(|idx| {
                                        level.display_items().get(idx).map(|item| {
                                            (
                                                level.folder_id.clone(),
                                                item.name.clone(),
                                                level.prefix.clone(),
                                                idx,
                                            )
                                        })
                                    })
                                } else {
                                    None
                                };

                                // Now do the mutations
                                if let Some((folder_id, item_name, prefix, idx)) = deletion_info {
                                    // Build file path for cache invalidation
                                    let file_path = if let Some(ref prefix) = prefix {
                                        format!("{}{}", prefix, item_name)
                                    } else {
                                        item_name.clone()
                                    };

                                    deleted = Some((folder_id.clone(), file_path.clone()));

                                    // Invalidate cache for this file/directory
                                    if is_dir {
                                        let _ =
                                            app.cache.invalidate_directory(&folder_id, &file_path);
                                    } else {
                                        let _ = app
                                            .cache
                                            .invalidate_single_file(&folder_id, &file_path);
                                    }

                                    let receive_only =
                                        app.model.syncthing.folders.iter().any(|f| {
                                            f.id == folder_id && f.folder_type == "receiveonly"
                                        });
                                    if receive_only {
                                        // The file stays on the other devices, so the row stays,
                                        // shown as deleted locally
                                        app.record_pending(
                                            &folder_id,
                                            &file_path,
                                            PendingKind::DeletedLocally,
                                        );
                                        app.refresh_derived_states(&folder_id);
                                    } else if let Some(level) =
                                        app.model.navigation.breadcrumb_trail.get_mut(level_idx)
                                    {
                                        // Remove from items by name (not by index, which is relative to filtered list)
                                        level.items.retain(|item| item.name != item_name);

                                        // Remove from filtered_items by name (if filter is active)
                                        if let Some(ref mut filtered) = level.filtered_items {
                                            filtered.retain(|item| item.name != item_name);
                                        }

                                        // Remove from sync states
                                        level.file_sync_states.remove(&item_name);
                                        level.direct_states.remove(&item_name);

                                        // Adjust selection based on display_items() (respects filter)
                                        let display_len = level.display_items().len();
                                        let new_selection = if display_len == 0 {
                                            None
                                        } else if idx >= display_len {
                                            Some(display_len - 1)
                                        } else {
                                            Some(idx)
                                        };
                                        level.selected_index = new_selection;
                                        app.record_pending(
                                            &folder_id,
                                            &file_path,
                                            PendingKind::Removed,
                                        );
                                    }

                                    // Invalidate browse cache for this directory
                                    let browse_key = format!(
                                        "{}:{}",
                                        folder_id,
                                        prefix.as_deref().unwrap_or("")
                                    );
                                    app.model.performance.loading_browse.remove(&browse_key);
                                }
                            }

                            // Scan the deleted path so Syncthing records the deletion
                            match deleted {
                                Some((folder_id, path)) => {
                                    app.rescan_paths(&folder_id, vec![path]);
                                }
                                None => {
                                    let _ = app.rescan_selected_folder();
                                }
                            }
                        }
                    }
                    ConfirmAction::IgnoreDelete { .. } => {
                        // Not implemented yet - this variant is never set
                    }
                    ConfirmAction::PauseResume {
                        folder_id,
                        is_paused,
                        ..
                    } => {
                        // Toggle pause state
                        let new_paused_state = !is_paused;
                        match app
                            .client
                            .set_folder_paused(&folder_id, new_paused_state)
                            .await
                        {
                            Ok(_) => {
                                let action = if new_paused_state {
                                    "paused"
                                } else {
                                    "resumed"
                                };
                                app.model.ui.show_success(format!("Folder {}", action));
                                app.model.set_folder_paused(&folder_id, new_paused_state);

                                // Clears the pane of a now-paused folder, or loads a resumed one
                                if app.model.navigation.focus_level == 0
                                    && app
                                        .model
                                        .selected_folder()
                                        .is_some_and(|f| f.id == folder_id)
                                {
                                    let _ = app.load_root_level(true).await;
                                }

                                // Immediately reload folder list to update paused state
                                match app.client.get_folders().await {
                                    Ok(folders) => {
                                        app.model.set_folders(folders);
                                    }
                                    Err(e) => {
                                        crate::log_debug(&format!(
                                            "Failed to reload folders after pause/resume: {}",
                                            e
                                        ));
                                    }
                                }
                            }
                            Err(e) => {
                                app.model
                                    .ui
                                    .show_error(format!("Failed to pause/resume folder: {}", e));
                            }
                        }
                    }
                    action @ ConfirmAction::RestoreVersion { .. } => {
                        app.start_restore(&action);
                    }
                    ConfirmAction::UndeleteFolder { target, .. } => {
                        app.start_undelete(&target);
                        app.model
                            .ui
                            .show_success(crate::logic::versions::restoring_files_message(
                                target.paths.len(),
                                &target.label,
                            ));
                    }
                    ConfirmAction::Rescan { .. } => {
                        // Handled above (needs y/f/n instead of just y/n)
                        unreachable!("Rescan should be handled earlier")
                    }
                }

                return Ok(());
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                // User cancelled
                app.model.ui.confirm_action = None;
                return Ok(());
            }
            _ => {
                // Ignore other keys while prompt is showing
                return Ok(());
            }
        }
    }

    if app.model.ui.system_log.is_some() {
        handle_system_log_key(app, key);
        return Ok(());
    }

    // ========================================
    // FOLDER HISTORY MODAL HANDLERS
    // ========================================

    // Handle folder history modal (process before other keys)
    if let Some(ref mut modal_state) = app.model.ui.folder_history_modal {
        match key.code {
            KeyCode::Enter => {
                // Get selected file path and folder ID before closing modal
                if let Some(entry) = modal_state.entries.get(modal_state.selected_index) {
                    let file_path = entry.file_path.clone();
                    let folder_id = modal_state.folder_id.clone();

                    // Close modal first for cleaner UX
                    app.close_folder_history_modal();

                    // Navigate back to folder view if we're in breadcrumbs
                    while app.model.navigation.focus_level > 0 {
                        app.go_back();
                    }

                    // Enter the folder to establish breadcrumb level 1
                    match app.enter_folder(&folder_id).await {
                        Ok(()) => {
                            // Now jump to the file within the folder
                            if let Err(e) = app.jump_to_file(&file_path).await {
                                app.model
                                    .ui
                                    .show_error(format!("Failed to navigate: {}", e));
                            }
                        }
                        Err(e) => {
                            app.model
                                .ui
                                .show_error(format!("Failed to enter folder: {}", e));
                        }
                    }
                }
                return Ok(());
            }
            KeyCode::Esc => {
                app.close_folder_history_modal();
                return Ok(());
            }
            KeyCode::Char('u')
                if key.modifiers.contains(KeyModifiers::CONTROL) && app.model.ui.vim_mode =>
            {
                // Half page up (Ctrl-u in vim mode) - must be before plain 'u'
                modal_state.selected_index = modal_state.selected_index.saturating_sub(5);
                return Ok(());
            }
            KeyCode::Char('u') => {
                // Toggle - close modal with same key
                app.close_folder_history_modal();
                return Ok(());
            }
            KeyCode::Up | KeyCode::Char('k') if app.model.ui.vim_mode => {
                // Navigate up in history list
                if modal_state.selected_index > 0 {
                    modal_state.selected_index -= 1;
                }
                return Ok(());
            }
            KeyCode::Down | KeyCode::Char('j') if app.model.ui.vim_mode => {
                // Navigate down in history list
                if modal_state.selected_index + 1 < modal_state.entries.len() {
                    modal_state.selected_index += 1;
                }

                // Auto-load more if near bottom
                if should_load_more_history(modal_state) {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::Up if !app.model.ui.vim_mode => {
                // Navigate up (non-vim mode)
                if modal_state.selected_index > 0 {
                    modal_state.selected_index -= 1;
                }
                return Ok(());
            }
            KeyCode::Down if !app.model.ui.vim_mode => {
                // Navigate down (non-vim mode)
                if modal_state.selected_index + 1 < modal_state.entries.len() {
                    modal_state.selected_index += 1;
                }

                // Auto-load more if near bottom
                if should_load_more_history(modal_state) {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::PageUp => {
                // Page up (10 items)
                modal_state.selected_index = modal_state.selected_index.saturating_sub(10);
                return Ok(());
            }
            KeyCode::PageDown => {
                // Page down (10 items)
                modal_state.selected_index = (modal_state.selected_index + 10)
                    .min(modal_state.entries.len().saturating_sub(1));

                // Auto-load more if near bottom
                if should_load_more_history(modal_state) {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::Home => {
                modal_state.selected_index = 0;
                app.model.ui.vim_command_state = crate::model::VimCommandState::None;
                return Ok(());
            }
            KeyCode::Char('g')
                if app.model.ui.vim_mode
                    && app.model.ui.vim_command_state
                        == crate::model::VimCommandState::WaitingForSecondG =>
            {
                // Jump to first (gg in vim mode)
                modal_state.selected_index = 0;
                app.model.ui.vim_command_state = crate::model::VimCommandState::None;
                return Ok(());
            }
            KeyCode::End | KeyCode::Char('G') if app.model.ui.vim_mode => {
                // Jump to last (G in vim mode)
                if !modal_state.entries.is_empty() {
                    modal_state.selected_index = modal_state.entries.len() - 1;
                }

                // Immediate load if at end and more available (fast jump)
                if modal_state.has_more && !modal_state.loading {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::End if !app.model.ui.vim_mode => {
                // Jump to last (non-vim mode)
                if !modal_state.entries.is_empty() {
                    modal_state.selected_index = modal_state.entries.len() - 1;
                }

                // Immediate load if at end and more available (fast jump)
                if modal_state.has_more && !modal_state.loading {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::Char('d')
                if key.modifiers.contains(KeyModifiers::CONTROL) && app.model.ui.vim_mode =>
            {
                // Half page down (Ctrl-d in vim mode)
                modal_state.selected_index = (modal_state.selected_index + 5)
                    .min(modal_state.entries.len().saturating_sub(1));

                // Auto-load more if near bottom
                if should_load_more_history(modal_state) {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::Char('f')
                if key.modifiers.contains(KeyModifiers::CONTROL) && app.model.ui.vim_mode =>
            {
                // Full page down (Ctrl-f in vim mode)
                modal_state.selected_index = (modal_state.selected_index + 10)
                    .min(modal_state.entries.len().saturating_sub(1));

                // Auto-load more if near bottom
                if should_load_more_history(modal_state) {
                    let _ = app.load_next_history_batch().await;
                }

                return Ok(());
            }
            KeyCode::Char('b')
                if key.modifiers.contains(KeyModifiers::CONTROL) && app.model.ui.vim_mode =>
            {
                // Full page up (Ctrl-b in vim mode)
                modal_state.selected_index = modal_state.selected_index.saturating_sub(10);
                return Ok(());
            }
            KeyCode::Char('g') if app.model.ui.vim_mode => {
                // First g in gg sequence
                app.model.ui.vim_command_state = crate::model::VimCommandState::WaitingForSecondG;
                return Ok(());
            }
            _ => {
                // Ignore other keys while modal is open
                return Ok(());
            }
        }
    }

    // Handle pattern selection menu
    if let Some(pattern_state) = &mut app.model.ui.pattern_selection {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let selected = pattern_state.selected_index.unwrap_or(0);
                if selected > 0 {
                    pattern_state.selected_index = Some(selected - 1);
                }
                return Ok(());
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let selected = pattern_state.selected_index.unwrap_or(0);
                if selected < pattern_state.patterns.len() - 1 {
                    pattern_state.selected_index = Some(selected + 1);
                }
                return Ok(());
            }
            KeyCode::Enter => {
                // Remove the selected pattern
                let selected = pattern_state.selected_index.unwrap_or(0);
                if selected < pattern_state.patterns.len() {
                    let pattern_to_remove = pattern_state.patterns[selected].clone();
                    let folder_id = pattern_state.folder_id.clone();
                    let item_name = pattern_state.item_name.clone();
                    app.model.ui.pattern_selection = None;

                    let item_path = (app.model.navigation.focus_level > 0
                        && app.model.navigation.focus_level
                            <= app.model.navigation.breadcrumb_trail.len())
                    .then(|| {
                        crate::logic::sync_states::breadcrumb_item_path(
                            app.model.navigation.breadcrumb_trail
                                [app.model.navigation.focus_level - 1]
                                .prefix
                                .as_deref(),
                            &item_name,
                        )
                    });
                    if let Some(path) = &item_path
                        && app.model.pending.blocks_unignore(&folder_id, path)
                    {
                        app.model
                            .ui
                            .show_warning(unignore_blocked_toast(std::path::Path::new(path)));
                        return Ok(());
                    }

                    // Get all patterns and remove the selected one
                    let all_patterns = app.client.get_ignore_patterns(&folder_id).await?;
                    let updated_patterns: Vec<String> = all_patterns
                        .into_iter()
                        .filter(|p| p != &pattern_to_remove)
                        .collect();

                    app.client
                        .set_ignore_patterns(&folder_id, updated_patterns)
                        .await?;

                    if let Some(file_path) = item_path {
                        let scope = crate::logic::ignore::scan_scope_for_pattern(
                            &pattern_to_remove,
                            &file_path,
                        );
                        app.record_pending(&folder_id, &file_path, PendingKind::Unignored);
                        app.finish_unignore(&folder_id, file_path, scope);
                        app.model.ui.show_success(unignore_toast(&item_name));
                    }
                }
                return Ok(());
            }
            KeyCode::Esc => {
                // Cancel
                app.model.ui.pattern_selection = None;
                return Ok(());
            }
            _ => {
                // Ignore other keys while menu is showing
                return Ok(());
            }
        }
    }

    // Handle versioning form (before the menu it was opened from)
    if let Some(form) = &mut app.model.ui.versioning_form {
        let count = form.fields.len();
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Char('j') => {
                form.focused = (form.focused + 1) % count.max(1)
            }
            KeyCode::BackTab | KeyCode::Up | KeyCode::Char('k') => {
                form.focused = (form.focused + count.max(1) - 1) % count.max(1)
            }
            KeyCode::Backspace => {
                if let Some(field) = form.fields.get_mut(form.focused) {
                    field.text.pop();
                }
            }
            KeyCode::Char(c)
                if c.is_ascii_digit() && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                if let Some(field) = form.fields.get_mut(form.focused) {
                    field.text.push(c);
                }
                form.invalid = None;
            }
            KeyCode::Esc => {
                let menu = form.menu.clone();
                app.model.ui.versioning_form = None;
                app.model.ui.versioning_menu = Some(menu);
            }
            KeyCode::Enter => {
                match crate::logic::versioning::build_params(
                    &form.kind,
                    &form.fields,
                    &form.menu.current,
                ) {
                    Err(i) => {
                        form.invalid = Some(i);
                        form.focused = i;
                    }
                    Ok(params) => {
                        let menu = form.menu.clone();
                        let versioning = crate::api::Versioning {
                            versioning_type: form.kind.type_str().to_string(),
                            params,
                            fs_path: menu.current.fs_path.clone(),
                        };
                        if apply_versioning(app, &menu, versioning).await {
                            app.model.ui.versioning_form = None;
                        }
                    }
                }
            }
            _ => {}
        }
        return Ok(());
    }

    // Handle versioning type menu
    if let Some(menu) = &mut app.model.ui.versioning_menu {
        use crate::logic::versioning::VersioningKind;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                menu.selected_index = menu.selected_index.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if menu.selected_index + 1 < menu.rows.len() {
                    menu.selected_index += 1;
                }
            }
            KeyCode::Esc => app.model.ui.versioning_menu = None,
            KeyCode::Enter => {
                let menu = menu.clone();
                let current = VersioningKind::from_type(&menu.current.versioning_type);
                match menu.rows.get(menu.selected_index).cloned() {
                    Some(VersioningKind::Off) => {
                        if current == VersioningKind::Off {
                            app.model.ui.versioning_menu = None;
                        } else {
                            let off = crate::api::Versioning {
                                fs_path: menu.current.fs_path.clone(),
                                ..Default::default()
                            };
                            if apply_versioning(app, &menu, off).await {
                                app.model.ui.versioning_menu = None;
                            }
                        }
                    }
                    Some(VersioningKind::External) => {
                        app.model.ui.versioning_menu = None;
                        app.model
                            .ui
                            .show_info("Change External versioning in the web UI");
                    }
                    Some(kind) => {
                        app.model.ui.versioning_menu = None;
                        let fields = crate::logic::versioning::form_fields(&kind, &menu.current);
                        app.model.ui.versioning_form =
                            Some(crate::model::types::VersioningFormState {
                                menu,
                                kind,
                                fields,
                                focused: 0,
                                invalid: None,
                            });
                    }
                    None => {}
                }
            }
            _ => {}
        }
        return Ok(());
    }

    // Handle new group name input (before the menu it was opened from)
    if let Some(input) = &mut app.model.ui.group_name_input {
        match key.code {
            KeyCode::Esc => {
                let menu = input.menu.clone();
                app.model.ui.group_name_input = None;
                app.model.ui.folder_group_menu = Some(menu);
            }
            KeyCode::Enter => {
                let existing =
                    crate::logic::folder_groups::group_names(&app.model.syncthing.folders);
                match crate::logic::folder_groups::resolve_group_name(&input.text, &existing) {
                    Some(name) => {
                        let menu = input.menu.clone();
                        app.model.ui.group_name_input = None;
                        apply_folder_group(app, &menu, name).await;
                    }
                    None => input.show_empty_hint = true,
                }
            }
            KeyCode::Backspace => {
                input.text.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.text.push(c);
                input.show_empty_hint = false;
            }
            _ => {}
        }
        return Ok(());
    }

    // Handle folder group menu
    if let Some(menu) = &mut app.model.ui.folder_group_menu {
        use crate::model::types::GroupMenuOption;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                menu.selected_index = menu.selected_index.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if menu.selected_index + 1 < menu.options.len() {
                    menu.selected_index += 1;
                }
            }
            KeyCode::Esc => app.model.ui.folder_group_menu = None,
            KeyCode::Enter => {
                let menu = menu.clone();
                app.model.ui.folder_group_menu = None;
                match menu.options.get(menu.selected_index) {
                    Some(GroupMenuOption::NewGroup) => {
                        app.model.ui.group_name_input =
                            Some(crate::model::types::GroupNameInputState {
                                menu,
                                text: String::new(),
                                show_empty_hint: false,
                            });
                    }
                    Some(GroupMenuOption::Group(name)) => {
                        let name = name.clone();
                        apply_folder_group(app, &menu, name).await;
                    }
                    Some(GroupMenuOption::NoGroup) => {
                        apply_folder_group(app, &menu, String::new()).await
                    }
                    None => {}
                }
            }
            _ => {}
        }
        return Ok(());
    }

    // Handle folder type selection menu
    if let Some(type_state) = &mut app.model.ui.folder_type_selection {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if type_state.selected_index > 0 {
                    type_state.selected_index -= 1;
                }
                return Ok(());
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if type_state.selected_index < 2 {
                    // 3 options: 0, 1, 2
                    type_state.selected_index += 1;
                }
                return Ok(());
            }
            KeyCode::Enter => {
                // Apply the selected folder type
                let selected_idx = type_state.selected_index;
                let folder_id = type_state.folder_id.clone();
                app.model.ui.folder_type_selection = None;

                let new_type = match selected_idx {
                    0 => "sendonly",
                    1 => "sendreceive",
                    2 => "receiveonly",
                    _ => "sendreceive", // Fallback
                };

                // Call API to change folder type
                match app.client.set_folder_type(&folder_id, new_type).await {
                    Ok(_) => {
                        let type_display = match new_type {
                            "sendonly" => "Send Only",
                            "sendreceive" => "Send & Receive",
                            "receiveonly" => "Receive Only",
                            _ => new_type,
                        };
                        app.model
                            .ui
                            .show_success(format!("Folder type changed to {}", type_display));

                        // Immediately reload folder list to update folder type
                        match app.client.get_folders().await {
                            Ok(folders) => {
                                app.model.set_folders(folders);
                            }
                            Err(e) => {
                                crate::log_debug(&format!(
                                    "Failed to reload folders after type change: {}",
                                    e
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        app.model
                            .ui
                            .show_error(format!("Failed to change folder type: {}", e));
                    }
                }

                return Ok(());
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                // Cancel
                app.model.ui.folder_type_selection = None;
                return Ok(());
            }
            _ => {
                // Ignore other keys while menu is showing
                return Ok(());
            }
        }
    }

    // Handle file info popup
    if app.model.ui.file_info_popup.is_some() && key.code == KeyCode::Char('o') {
        if let Some(warning) = app
            .model
            .ui
            .file_info_popup
            .as_ref()
            .and_then(version_open_warning)
        {
            app.model.ui.show_warning(warning);
            return Ok(());
        }
        let outcome = app.open_previewed_file();
        toast_open_outcome(app, outcome, |path| format!("Opened: {}", path));
        return Ok(());
    }
    if let Some(popup_state) = &mut app.model.ui.file_info_popup {
        match key.code {
            KeyCode::Esc
            | KeyCode::Char('?')
            | KeyCode::Left
            | KeyCode::Backspace
            | KeyCode::Char('h')
                if key.code != KeyCode::Char('h') || app.model.ui.vim_mode =>
            {
                // Close popup and trigger sixel cleanup if it was an image (terminal.clear once)
                if popup_state.is_image {
                    app.model.ui.sixel_cleanup_frames = 1;
                }
                app.model.ui.file_info_popup = None;
                return Ok(());
            }
            KeyCode::Char('J') | KeyCode::Char('K') | KeyCode::Down | KeyCode::Up
                if match key.code {
                    KeyCode::Char(_) => app.model.ui.vim_mode,
                    _ => key.modifiers.contains(KeyModifiers::SHIFT),
                } =>
            {
                let forward = matches!(key.code, KeyCode::Char('J') | KeyCode::Down);
                let was_image = popup_state.is_image;
                app.model.ui.vim_command_state = model::VimCommandState::None;
                if app.preview_adjacent_file(forward).await && was_image {
                    app.model.ui.sixel_cleanup_frames = 1;
                }
                return Ok(());
            }
            KeyCode::Down | KeyCode::Char('j') => {
                // Scroll down
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_add(1);
                return Ok(());
            }
            KeyCode::Up | KeyCode::Char('k') => {
                // Scroll up
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_sub(1);
                return Ok(());
            }
            KeyCode::PageDown => {
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_add(PREVIEW_PAGE);
                return Ok(());
            }
            KeyCode::PageUp => {
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_sub(PREVIEW_PAGE);
                return Ok(());
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                popup_state.scroll_offset =
                    popup_state.scroll_offset.saturating_add(PREVIEW_PAGE / 2);
                return Ok(());
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                popup_state.scroll_offset =
                    popup_state.scroll_offset.saturating_sub(PREVIEW_PAGE / 2);
                return Ok(());
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_add(PREVIEW_PAGE);
                return Ok(());
            }
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                popup_state.scroll_offset = popup_state.scroll_offset.saturating_sub(PREVIEW_PAGE);
                return Ok(());
            }
            KeyCode::Char('g') => {
                // First 'g' in 'gg' sequence - need to track this
                if app.model.ui.vim_command_state == model::VimCommandState::WaitingForSecondG {
                    // This is the second 'g' - go to top
                    popup_state.scroll_offset = 0;
                    app.model.ui.vim_command_state = model::VimCommandState::None;
                } else {
                    // First 'g' - wait for second one
                    app.model.ui.vim_command_state = model::VimCommandState::WaitingForSecondG;
                }
                return Ok(());
            }
            KeyCode::Char('d') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.model.ui.vim_command_state = model::VimCommandState::None;
                match &popup_state.diff {
                    None => app
                        .model
                        .ui
                        .show_warning(crate::logic::versions::select_version_to_diff_message()),
                    Some(model::VersionDiff::NotText | model::VersionDiff::TooLarge) => app
                        .model
                        .ui
                        .show_info(crate::logic::versions::cannot_diff_message()),
                    Some(model::VersionDiff::NoTarget) => app
                        .model
                        .ui
                        .show_info(crate::logic::versions::no_diff_target_message()),
                    Some(model::VersionDiff::Rows(_)) => {
                        popup_state.show_diff = !popup_state.show_diff;
                        popup_state.rendered_rows = None;
                        popup_state.scroll_offset = 0;
                    }
                }
                return Ok(());
            }
            KeyCode::Char('r') => {
                let diff_shown = popup_state.show_diff
                    && matches!(popup_state.diff, Some(model::VersionDiff::Rows(_)));
                if !diff_shown && crate::logic::file::has_rendered_view(popup_state.view_path()) {
                    popup_state.raw_view = !popup_state.raw_view;
                    popup_state.scroll_offset = 0;
                }
                app.model.ui.vim_command_state = model::VimCommandState::None;
                return Ok(());
            }
            KeyCode::Home => {
                popup_state.scroll_offset = 0;
                app.model.ui.vim_command_state = model::VimCommandState::None;
                return Ok(());
            }
            KeyCode::Char('G') | KeyCode::End => {
                // Go to bottom (set to a very large number, will be clamped by rendering)
                popup_state.scroll_offset = u16::MAX;
                app.model.ui.vim_command_state = model::VimCommandState::None;
                return Ok(());
            }
            KeyCode::Char('u') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.model.ui.vim_command_state = model::VimCommandState::None;
                let undeleting = app
                    .model
                    .pending
                    .undeleting_at_or_below(&popup_state.folder_id, &popup_state.file_path);
                let target = popup_state.versions.as_ref().map(|v| {
                    (
                        popup_state.folder_id.clone(),
                        popup_state.file_path.clone(),
                        v.selected_version().map(|e| e.version_time.clone()),
                        !v.has_current,
                        v.trash_can && v.has_current,
                    )
                });
                if app.model.ui.restore_in_flight.is_some() || undeleting {
                    app.model
                        .ui
                        .show_info(crate::logic::versions::restore_running_message());
                } else if let Some((folder_id, path, Some(version_time), deleted, trash)) = target {
                    let receive_only = app
                        .model
                        .syncthing
                        .folders
                        .iter()
                        .any(|f| f.id == folder_id && f.folder_type == "receiveonly");
                    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                    let saved = crate::logic::versions::list_time(
                        &version_time,
                        &jiff::ZonedDateTime::now(),
                    );
                    app.model.ui.confirm_action = Some(ConfirmAction::RestoreVersion {
                        trash_can_nested: trash && path.contains('/'),
                        folder_id,
                        path,
                        name,
                        version_time,
                        saved,
                        deleted,
                        receive_only,
                    });
                } else {
                    app.model
                        .ui
                        .show_warning(crate::logic::versions::select_version_to_restore_message());
                }
                return Ok(());
            }
            KeyCode::Char('[') | KeyCode::Char(']') => {
                let was_image = popup_state.is_image;
                app.model.ui.vim_command_state = model::VimCommandState::None;
                if app
                    .step_preview_version(key.code == KeyCode::Char(']'))
                    .await
                    && was_image
                {
                    app.model.ui.sixel_cleanup_frames = 1;
                }
                return Ok(());
            }
            _ => {
                // Reset 'gg' sequence on any other key
                app.model.ui.vim_command_state = model::VimCommandState::None;
                // Ignore other keys while popup is showing
                return Ok(());
            }
        }
    }

    // Handle search input mode (process before other keys)
    // Only process these keys if actively typing (search_mode = true)
    if app.model.ui.search_mode {
        match key.code {
            KeyCode::Esc => {
                // Exit search mode and clear query
                app.clear_search(None); // No toast, user explicitly pressed Esc
                // Reload all breadcrumb levels without filter (for fresh data)
                app.refresh_all_breadcrumbs().await?;
                return Ok(());
            }
            KeyCode::Enter => {
                // Accept search and exit input mode (keep filtering active)
                crate::log_debug(&format!(
                    "DEBUG [keyboard]: Enter pressed in search mode, query='{}', keeping filter active",
                    app.model.ui.search_query
                ));
                app.model.ui.search_mode = false;
                return Ok(());
            }
            KeyCode::Backspace => {
                // Remove last character
                app.model.ui.search_query.pop();

                // If query is now empty, exit search mode
                if app.model.ui.search_query.is_empty() {
                    app.model.ui.search_mode = false;
                    app.model.ui.search_origin_level = None;
                    // Immediately clear filtered_items for current breadcrumb
                    if app.model.navigation.focus_level > 0 {
                        let level_idx = app.model.navigation.focus_level - 1;
                        if let Some(level) =
                            app.model.navigation.breadcrumb_trail.get_mut(level_idx)
                        {
                            level.filtered_items = None;
                        }
                    }
                    app.refresh_current_breadcrumb().await?;
                } else {
                    // Re-filter current breadcrumb
                    app.apply_search_filter();
                }
                return Ok(());
            }
            KeyCode::Char(c) => {
                // Add character to query
                app.model.ui.search_query.push(c);

                // When query reaches 2 characters, trigger recursive prefetch
                if app.model.ui.search_query.chars().count()
                    == crate::logic::search::MIN_QUERY_CHARS
                    && let Some(level) = app
                        .model
                        .navigation
                        .breadcrumb_trail
                        .get(app.model.navigation.focus_level.saturating_sub(1))
                {
                    let folder_id = level.folder_id.clone();
                    let prefix = level.prefix.clone();

                    crate::log_debug(&format!(
                        "DEBUG [keyboard]: Search query reached 2 chars, starting prefetch for folder '{}' prefix '{:?}'",
                        folder_id, prefix
                    ));

                    // Clear previous prefetch tracking for new search
                    app.model.performance.discovered_dirs.clear();

                    // Start prefetch from current location
                    app.prefetch_subdirectories_for_search(&folder_id, prefix.as_deref());
                }

                // Re-filter current breadcrumb in real-time (only applies filter if >= 2 chars)
                app.apply_search_filter();
                return Ok(());
            }
            _ => {
                // Ignore other keys in search mode
                return Ok(());
            }
        }
    }

    // Handle Esc in breadcrumbs - clear search if active (even when not in search_mode)
    if key.code == KeyCode::Esc {
        crate::log_debug(&format!(
            "DEBUG [keyboard]: Esc pressed - focus_level={}, search_query='{}', search_mode={}",
            app.model.navigation.focus_level, app.model.ui.search_query, app.model.ui.search_mode
        ));

        if app.model.navigation.focus_level > 0 && !app.model.ui.search_query.is_empty() {
            crate::log_debug("DEBUG [keyboard]: Clearing search...");
            app.clear_search(None); // No toast, user explicitly pressed Esc
            // Reload all breadcrumb levels without filter (for fresh data)
            app.refresh_all_breadcrumbs().await?;
            return Ok(());
        }
    }

    match key.code {
        KeyCode::Char('q') => app.model.ui.should_quit = true,
        KeyCode::Char('r') => {
            // Show rescan confirmation dialog
            if let Some((folder_id, folder_label)) = app.get_rescan_folder_info() {
                app.model.ui.confirm_action = Some(ConfirmAction::Rescan {
                    folder_id,
                    folder_label,
                });
            }
        }
        KeyCode::Char('u')
            if app.model.navigation.focus_level > 0
                && !key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            if let Some(target) = app.undelete_target() {
                if app.restore_running_at_or_below(&target.folder_id, &target.path) {
                    app.model
                        .ui
                        .show_info(crate::logic::versions::already_restoring_message(
                            &target.label,
                        ));
                } else if target.is_dir {
                    let receive_only = app
                        .model
                        .syncthing
                        .folders
                        .iter()
                        .any(|f| f.id == target.folder_id && f.folder_type == "receiveonly");
                    app.model.ui.confirm_action = Some(ConfirmAction::UndeleteFolder {
                        target,
                        receive_only,
                    });
                } else {
                    app.start_undelete(&target);
                    let saved = target.saved.as_deref().unwrap_or_default();
                    app.model
                        .ui
                        .show_success(crate::logic::versions::restoring_version_message(
                            &target.label,
                            saved,
                        ));
                }
                return Ok(());
            }
            let selection = app.model.current_level().and_then(|level| {
                level.selected_item().map(|item| {
                    (
                        level.folder_id.clone(),
                        crate::logic::sync_states::breadcrumb_item_path(
                            level.prefix.as_deref(),
                            &item.name,
                        ),
                        item.name.clone(),
                        crate::logic::display::level_item_display(
                            &app.model.syncthing,
                            level,
                            item,
                            &app.model.pending,
                        ),
                    )
                })
            });
            match selection {
                Some((
                    folder_id,
                    path,
                    name,
                    Some(crate::logic::display::ItemDisplay::LocallyDeleted),
                )) => {
                    app.queue_undelete(&folder_id, path);
                    let busy = app
                        .model
                        .syncthing
                        .folder_statuses
                        .get(&folder_id)
                        .is_some_and(|s| s.state != "idle");
                    let label = app
                        .model
                        .syncthing
                        .folders
                        .iter()
                        .find(|f| f.id == folder_id)
                        .map(|f| f.label.clone().unwrap_or_else(|| f.id.clone()))
                        .unwrap_or(folder_id);
                    if busy {
                        app.model.ui.show_success(format!(
                            "Restoring {} once {} finishes syncing…",
                            name, label
                        ));
                    } else {
                        app.model.ui.show_success(format!("Restoring {}…", name));
                    }
                }
                _ => app
                    .model
                    .ui
                    .show_warning("Only files deleted on this device can be undeleted"),
            }
        }
        KeyCode::Char('R') => {
            // Restore selected file (if remote-only/deleted locally)
            let _ = app.restore_selected_file().await;
        }
        // Vim keybindings with Ctrl modifiers (check before 'd' and other letters)
        KeyCode::Char('d')
            if app.model.ui.vim_mode && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.half_page_down(20).await; // Use reasonable default, will be more precise with frame height
        }
        KeyCode::Char('u')
            if app.model.ui.vim_mode && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.half_page_up(20).await;
        }
        KeyCode::Char('f')
            if !app.model.ui.vim_mode && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            // Ctrl-F: Enter search mode (normal mode only - vim uses / instead)
            app.enter_search_mode();
        }
        KeyCode::Char('f')
            if app.model.ui.vim_mode && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.page_down(40).await;
        }
        KeyCode::Char('b')
            if app.model.ui.vim_mode && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.page_up(40).await;
        }
        KeyCode::Char('d') => {
            if warn_on_deleted_row(app) {
                return Ok(());
            }
            // Flush pending writes before destructive operation
            app.flush_pending_db_writes();
            // Delete file from disk (with confirmation)
            let _ = app.delete_file().await;
        }
        KeyCode::Char('i') => {
            // Toggle ignore state (add or remove from .stignore)
            if warn_on_deleted_row(app) {
                return Ok(());
            }
            match app.toggle_ignore().await {
                Ok(crate::app::ignore::IgnoreToggle::Unignored(item_name)) => {
                    app.model.ui.show_success(unignore_toast(&item_name));
                }
                Ok(crate::app::ignore::IgnoreToggle::BlockedByPendingDelete(path)) => {
                    app.model.ui.show_warning(unignore_blocked_toast(&path));
                }
                _ => {}
            }
        }
        KeyCode::Char('I') => {
            if warn_on_deleted_row(app) {
                return Ok(());
            }
            // Flush pending writes before destructive operation
            app.flush_pending_db_writes();
            // Ignore file AND delete from disk
            let _ = app.ignore_and_delete().await;
        }
        KeyCode::Char('o') if app.model.navigation.focus_level == 0 => {
            use crate::app::file_ops::WebUiOutcome;
            match app.open_web_ui() {
                WebUiOutcome::Opened(url) => app
                    .model
                    .ui
                    .show_info(format!("Opening Syncthing: {}", url)),
                WebUiOutcome::Failed { command, .. } => app
                    .model
                    .ui
                    .show_error(format!("Failed to open with '{}'", command)),
                WebUiOutcome::Invalid(message) => app.model.ui.show_error(message),
                WebUiOutcome::NotConfigured => {
                    app.model.ui.show_warning("open_command not configured")
                }
            }
        }
        KeyCode::Char('o') if app.model.navigation.focus_level > 0 => {
            if warn_on_deleted_row(app) {
                return Ok(());
            }
            let outcome = app.open_selected_item();
            toast_open_outcome(app, outcome, |path| format!("Opened: {}", path));
        }
        KeyCode::Char('c') if app.model.navigation.focus_level == 0 => {
            // Change folder type (only in folder view)
            if let Some(folder) = app.model.selected_folder() {
                let label = folder.label.clone().unwrap_or_else(|| folder.id.clone());
                // Determine initial selection index based on current type
                let selected_index = match folder.folder_type.as_str() {
                    "sendonly" => 0,
                    "sendreceive" => 1,
                    "receiveonly" => 2,
                    _ => 1, // Default to Send & Receive
                };
                app.model.ui.folder_type_selection =
                    Some(crate::model::types::FolderTypeSelectionState {
                        folder_id: folder.id.clone(),
                        folder_label: label,
                        current_type: folder.folder_type.clone(),
                        selected_index,
                    });
            }
        }
        KeyCode::Char('v') if app.model.navigation.focus_level == 0 => {
            app.model.ui.versioning_menu = app.versioning_menu_for_selected();
        }
        KeyCode::Char('e') if app.model.navigation.focus_level == 0 => {
            if let Some(folder) = app.model.selected_folder() {
                if crate::logic::folder_groups::groups_supported(&app.model.syncthing.folders) {
                    let current_group = folder.group.clone().unwrap_or_default();
                    let options = crate::logic::folder_groups::group_menu_options(
                        &app.model.syncthing.folders,
                    );
                    let current_option = if current_group.is_empty() {
                        crate::model::types::GroupMenuOption::NoGroup
                    } else {
                        crate::model::types::GroupMenuOption::Group(current_group.clone())
                    };
                    let selected_index = options
                        .iter()
                        .position(|o| *o == current_option)
                        .unwrap_or(0);
                    app.model.ui.folder_group_menu =
                        Some(crate::model::types::FolderGroupMenuState {
                            folder_id: folder.id.clone(),
                            folder_label: folder.label.clone().unwrap_or_else(|| folder.id.clone()),
                            current_group,
                            options,
                            selected_index,
                        });
                } else {
                    let message = crate::logic::folder_groups::groups_unsupported_message(
                        app.model.syncthing.version.as_deref(),
                    );
                    app.model.ui.show_warning(message);
                }
            }
        }
        KeyCode::Char('c') if app.model.navigation.focus_level > 0 => {
            if app.selected_deleted_row().is_some() && app.deleted_row_host_path().is_none() {
                app.model
                    .ui
                    .show_warning(crate::logic::versions::versions_unmapped_message());
                return Ok(());
            }
            let outcome = app.copy_to_clipboard();
            toast_copy_outcome(app, outcome);
        }
        KeyCode::Char('f') if app.model.navigation.focus_level > 0 => {
            // Toggle out-of-sync filter (only in breadcrumb view)
            app.activate_out_of_sync_filter();
        }
        KeyCode::Char('v') if app.model.navigation.focus_level > 0 => {
            use crate::app::versions::VersionsToggle;
            use crate::logic::versions;
            let label = app
                .model
                .navigation
                .breadcrumb_trail
                .first()
                .map(|level| versions::folder_label(&app.model.syncthing.folders, &level.folder_id))
                .unwrap_or_default();
            match app.toggle_versions_filter() {
                VersionsToggle::VersioningOff => app
                    .model
                    .ui
                    .show_warning(versions::versioning_off_message(&label)),
                VersionsToggle::External => app
                    .model
                    .ui
                    .show_warning(versions::external_message(&label)),
                VersionsToggle::Paused => {
                    app.model.ui.show_warning(versions::paused_message(&label))
                }
                VersionsToggle::NoVersions => app
                    .model
                    .ui
                    .show_info(versions::no_versions_message(&label)),
                VersionsToggle::On
                | VersionsToggle::Off
                | VersionsToggle::Loading
                | VersionsToggle::Cancelled => {}
            }
        }
        KeyCode::Char('u') if app.model.navigation.focus_level == 0 => {
            // Open folder update history modal (folder view only)
            if let Some(folder) = app.model.selected_folder() {
                let folder_id = folder.id.clone();
                let label = folder.label.clone().unwrap_or_else(|| folder.id.clone());
                app.open_folder_history_modal(&folder_id, &label).await;
            }
        }
        KeyCode::Char('L') if app.model.navigation.focus_level == 0 => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            if let Err(message) = app.open_system_log() {
                app.model.ui.show_warning(message);
            }
        }
        KeyCode::Char('p') if app.model.navigation.focus_level == 0 => {
            // Pause/resume folder (only in folder view)
            if let Some(folder) = app.model.selected_folder() {
                let label = folder.label.clone().unwrap_or_else(|| folder.id.clone());
                app.model.ui.confirm_action = Some(crate::model::ConfirmAction::PauseResume {
                    folder_id: folder.id.clone(),
                    label,
                    is_paused: folder.paused,
                });
            }
        }
        KeyCode::Char('s') => {
            // Cycle through sort modes
            app.cycle_sort_mode();
            // Show toast with new sort mode
            app.model
                .ui
                .show_info(format!("Sort: {}", app.model.ui.sort_mode.as_str()));
        }
        KeyCode::Char('S') => {
            // Toggle reverse sort order
            app.toggle_sort_reverse();
            // Show toast with new sort direction
            let direction = if app.model.ui.sort_reverse {
                "descending"
            } else {
                "ascending"
            };
            app.model.ui.show_info(format!(
                "Sort: {} ({})",
                app.model.ui.sort_mode.as_str(),
                direction
            ));
        }
        KeyCode::Char('t') => {
            // Cycle through display modes: Off -> TimestampOnly -> TimestampAndSize -> Off
            app.model.ui.display_mode =
                crate::logic::ui::cycle_display_mode(app.model.ui.display_mode);
        }
        KeyCode::Char('/') if app.model.ui.vim_mode => {
            // /: Enter search mode (vim mode only)
            app.enter_search_mode();
        }
        KeyCode::Char('?') if app.model.navigation.focus_level > 0 => {
            // Toggle file information popup
            if let Some(popup_state) = &app.model.ui.file_info_popup {
                // Close popup and trigger sixel cleanup if it was an image (terminal.clear once)
                if popup_state.is_image {
                    app.model.ui.sixel_cleanup_frames = 1;
                }
                app.model.ui.file_info_popup = None;
            } else if let Some((name, true)) = app.selected_deleted_row() {
                app.model
                    .ui
                    .show_warning(crate::logic::versions::deleted_message(&name));
            } else {
                // Open popup for selected item
                if let Some(level) = app
                    .model
                    .navigation
                    .breadcrumb_trail
                    .get(app.model.navigation.focus_level - 1)
                    && let Some(selected_idx) = level.selected_index
                    && let Some(item) = level.display_items().get(selected_idx)
                {
                    // Construct full path
                    let file_path = if let Some(prefix) = &level.prefix {
                        format!("{}{}", prefix, item.name)
                    } else {
                        item.name.clone()
                    };

                    // Fetch file info and content (await since it's async)
                    app.fetch_file_info_and_content(
                        level.folder_id.clone(),
                        file_path,
                        item.clone(),
                    )
                    .await;
                }
            }
        }
        // Vim keybindings
        KeyCode::Char('h') if app.model.ui.vim_mode => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.go_back();
        }
        KeyCode::Char('j') if app.model.ui.vim_mode => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.next_item().await;
        }
        KeyCode::Char('k') if app.model.ui.vim_mode => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.previous_item().await;
        }
        KeyCode::Char('l') if app.model.ui.vim_mode => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            open_selected(app).await?;
        }
        KeyCode::Char('g') if app.model.ui.vim_mode => {
            let (new_state, should_jump) = crate::logic::ui::next_vim_command_state(
                app.model.ui.vim_command_state,
                true, // 'g' key pressed
            );
            app.model.ui.vim_command_state = new_state;
            if should_jump {
                app.jump_to_first().await;
            }
        }
        KeyCode::Char('G') if app.model.ui.vim_mode => {
            app.model.ui.vim_command_state = model::VimCommandState::None;
            app.jump_to_last().await;
        }
        // Standard navigation keys (not advertised)
        KeyCode::PageDown => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.page_down(40).await;
        }
        KeyCode::PageUp => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.page_up(40).await;
        }
        KeyCode::Home => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.jump_to_first().await;
        }
        KeyCode::End => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.jump_to_last().await;
        }
        KeyCode::Left | KeyCode::Backspace => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            // Flush before navigation to save state
            app.flush_pending_db_writes();
            app.go_back();
        }
        KeyCode::Right | KeyCode::Enter => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            open_selected(app).await?;
        }
        KeyCode::Up => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.previous_item().await;
        }
        KeyCode::Down => {
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
            app.next_item().await;
        }
        _ => {
            // Reset last_key_was_g on any other key
            if app.model.ui.vim_mode {
                app.model.ui.vim_command_state = model::VimCommandState::None;
            }
        }
    }
    Ok(())
}

/// Right, Enter and vim `l`: enter the selected folder or directory, or preview the selected
/// file
async fn open_selected(app: &mut App) -> Result<()> {
    // Flush before navigation to save state
    app.flush_pending_db_writes();
    if app.model.navigation.focus_level == 0 {
        // Enter the folder, not just preview it
        return app.load_root_level(false).await;
    }
    let Some(level) = app
        .model
        .navigation
        .breadcrumb_trail
        .get(app.model.navigation.focus_level - 1)
    else {
        return Ok(());
    };
    let Some(item) = level.selected_item() else {
        return Ok(());
    };
    if item.item_type == "FILE_INFO_TYPE_DIRECTORY" {
        return app.enter_directory().await;
    }
    let file_path = match &level.prefix {
        Some(prefix) => format!("{}{}", prefix, item.name),
        None => item.name.clone(),
    };
    app.fetch_file_info_and_content(level.folder_id.clone(), file_path, item.clone())
        .await;
    Ok(())
}

/// Toast for the result of `c`
fn toast_copy_outcome(app: &mut App, outcome: crate::app::file_ops::CopyOutcome) {
    use crate::app::file_ops::CopyOutcome;
    match outcome {
        CopyOutcome::Copied(text) => app
            .model
            .ui
            .show_success(format!("Copied to clipboard: {}", text)),
        CopyOutcome::Failed { command, .. } => app
            .model
            .ui
            .show_error(format!("Failed to copy with '{}'", command)),
        CopyOutcome::Invalid(message) => app.model.ui.show_error(message),
        CopyOutcome::SentToTerminal(text) => app
            .model
            .ui
            .show_success(format!("Sent to the terminal clipboard: {}", text)),
        CopyOutcome::NothingToCopy => {}
    }
}

/// Warns that the selected row exists only as saved versions; true when it did
fn warn_on_deleted_row(app: &mut App) -> bool {
    let Some((name, is_dir)) = app.selected_deleted_row() else {
        return false;
    };
    let message = if is_dir {
        crate::logic::versions::deleted_message(&name)
    } else {
        crate::logic::versions::deleted_file_message(&name)
    };
    app.model.ui.show_warning(message);
    true
}

/// Why `o` in the preview opens nothing: a saved version is shown, or the file exists only
/// as saved versions
fn version_open_warning(popup: &model::FileInfoPopupState) -> Option<String> {
    let versions = popup.versions.as_ref()?;
    if !versions.has_current {
        let name = popup.file_path.rsplit('/').next().unwrap_or_default();
        return Some(crate::logic::versions::deleted_message(name));
    }
    versions
        .selected
        .map(|_| crate::logic::versions::open_version_message().to_string())
}

/// Toast for the result of `o`; `opened` words the success message
fn toast_open_outcome(
    app: &mut App,
    outcome: crate::app::file_ops::OpenOutcome,
    opened: impl Fn(&str) -> String,
) {
    use crate::app::file_ops::OpenOutcome;
    match outcome {
        OpenOutcome::Opened(target) => app.model.ui.show_success(opened(&target)),
        OpenOutcome::Failed { command, .. } => app
            .model
            .ui
            .show_error(format!("Failed to open with '{}'", command)),
        OpenOutcome::Invalid(message) => app.model.ui.show_error(message),
        OpenOutcome::NotConfigured => app.model.ui.show_warning("open_command not configured"),
        OpenOutcome::BinaryNeedsDesktop => app
            .model
            .ui
            .show_warning("Binary files only open on a desktop"),
        OpenOutcome::NoEditor => app
            .model
            .ui
            .show_warning("Set $EDITOR or editor in your config to open files in stui"),
        OpenOutcome::NothingToOpen | OpenOutcome::QueuedInTerminal => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::App;
    use crate::DisplayMode;
    use crate::test_support::{create_test_app, dir_item, file_item, view_folder_root};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    async fn press_with(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        super::handle_key(app, KeyEvent::new(code, modifiers))
            .await
            .unwrap();
    }

    async fn press(app: &mut App, code: KeyCode) {
        press_with(app, code, KeyModifiers::NONE).await;
    }

    // ========================================
    // DISPLAY MODE
    // ========================================

    #[tokio::test]
    async fn test_t_cycles_what_rows_show() {
        let mut app = create_test_app();
        view_folder_root(&mut app, "media", vec![file_item("a.txt")]);
        app.model.ui.display_mode = DisplayMode::Off;

        let mut seen = Vec::new();
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('t')).await;
            seen.push(app.model.ui.display_mode);
        }

        assert_eq!(
            seen,
            vec![
                DisplayMode::TimestampOnly,
                DisplayMode::TimestampAndSize,
                DisplayMode::Off
            ]
        );
    }

    // ========================================
    // NAVIGATION KEYS
    // ========================================

    /// Folder list with `media` selected; its root (movies/, a.txt) and movies/ (b.txt) are
    /// cached
    fn folder_list(vim: bool) -> App {
        let mut app = create_test_app();
        let folder: crate::api::Folder = serde_json::from_value(serde_json::json!({
            "id": "media", "label": "media", "path": "/data/media", "paused": false,
            "type": "sendreceive"
        }))
        .unwrap();
        app.model.set_folders(vec![folder]);
        app.model.navigation.folders_state_selection = Some(0);
        app.cache
            .save_browse_items("media", None, &[dir_item("movies"), file_item("a.txt")], 0)
            .unwrap();
        app.cache
            .save_browse_items("media", Some("movies/"), &[file_item("b.txt")], 0)
            .unwrap();
        app.model.ui.vim_mode = vim;
        app
    }

    fn select(app: &mut App, name: &str) {
        let level = &mut app.model.navigation.breadcrumb_trail[0];
        level.selected_index = level.display_items().iter().position(|i| i.name == name);
    }

    #[tokio::test]
    async fn test_right_in_the_folder_list_enters_the_folder() {
        let mut app = folder_list(false);

        press(&mut app, KeyCode::Right).await;

        assert_eq!(app.model.navigation.focus_level, 1);
        assert_eq!(app.model.navigation.breadcrumb_trail[0].folder_id, "media");
    }

    #[tokio::test]
    async fn test_vim_l_in_the_folder_list_enters_the_folder() {
        let mut app = folder_list(true);

        press(&mut app, KeyCode::Char('l')).await;

        assert_eq!(app.model.navigation.focus_level, 1);
        assert_eq!(app.model.navigation.breadcrumb_trail[0].folder_id, "media");
    }

    #[tokio::test]
    async fn test_vim_l_on_a_directory_enters_it() {
        let mut app = folder_list(true);
        press(&mut app, KeyCode::Char('l')).await;
        select(&mut app, "movies");

        press(&mut app, KeyCode::Char('l')).await;

        assert_eq!(app.model.navigation.focus_level, 2);
        assert_eq!(
            app.model.navigation.breadcrumb_trail[1].prefix.as_deref(),
            Some("movies/")
        );
    }

    /// The file shown in the preview after pressing `key` on a.txt
    async fn previewed_after(key: KeyCode) -> Option<String> {
        let mut app = folder_list(true);
        press(&mut app, KeyCode::Char('l')).await;
        select(&mut app, "a.txt");

        press(&mut app, key).await;

        assert_eq!(app.model.navigation.focus_level, 1);
        app.model.ui.file_info_popup.map(|popup| popup.file_path)
    }

    #[tokio::test]
    async fn test_vim_l_on_a_file_previews_it_like_right() {
        assert_eq!(
            previewed_after(KeyCode::Right).await.as_deref(),
            Some("a.txt")
        );
        assert_eq!(
            previewed_after(KeyCode::Char('l')).await.as_deref(),
            Some("a.txt")
        );
    }

    #[tokio::test]
    async fn test_vim_h_goes_back() {
        let mut app = folder_list(true);
        press(&mut app, KeyCode::Char('l')).await;

        press(&mut app, KeyCode::Char('h')).await;

        assert_eq!(app.model.navigation.focus_level, 0);
    }

    #[tokio::test]
    async fn test_h_and_l_navigate_only_in_vim_mode() {
        let mut app = folder_list(false);

        press(&mut app, KeyCode::Char('l')).await;
        assert_eq!(app.model.navigation.focus_level, 0);

        press(&mut app, KeyCode::Right).await;
        press(&mut app, KeyCode::Char('h')).await;
        assert_eq!(app.model.navigation.focus_level, 1);
    }

    #[tokio::test]
    async fn test_vim_ctrl_f_and_ctrl_b_page_through_the_list() {
        let mut app = create_test_app();
        app.model.ui.vim_mode = true;
        let items = (0..60).map(|n| file_item(&format!("f{n:02}"))).collect();
        view_folder_root(&mut app, "media", items);

        press_with(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
        assert_eq!(
            app.model.navigation.breadcrumb_trail[0].selected_index,
            Some(40)
        );

        press_with(&mut app, KeyCode::Char('b'), KeyModifiers::CONTROL).await;
        assert_eq!(
            app.model.navigation.breadcrumb_trail[0].selected_index,
            Some(0)
        );
    }

    #[tokio::test]
    async fn test_slash_starts_a_search_only_in_vim_mode() {
        let mut app = create_test_app();
        view_folder_root(&mut app, "media", vec![file_item("a.txt")]);

        press(&mut app, KeyCode::Char('/')).await;
        assert!(!app.model.ui.search_mode);

        app.model.ui.vim_mode = true;
        press(&mut app, KeyCode::Char('/')).await;
        assert!(app.model.ui.search_mode);
    }

    // ========================================
    // SETUP HELP
    // ========================================

    fn showing_setup_help() -> App {
        let mut app = create_test_app();
        app.model.ui.show_setup_help = true;
        app.model.ui.config_path = "/home/u/.config/stui/config.yaml".to_string();
        app
    }

    #[tokio::test]
    async fn test_setup_help_capital_c_copies_the_config_path() {
        let mut app = showing_setup_help();

        press(&mut app, KeyCode::Char('C')).await;

        assert_eq!(
            app.model.ui.terminal_requests,
            vec![crate::model::TerminalRequest::Copy(
                "/home/u/.config/stui/config.yaml".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn test_setup_help_capital_q_quits() {
        let mut app = showing_setup_help();

        press(&mut app, KeyCode::Char('Q')).await;

        assert!(app.model.ui.should_quit);
    }

    #[tokio::test]
    async fn test_setup_help_ignores_other_keys() {
        let mut app = showing_setup_help();
        let mode = app.model.ui.display_mode;

        press(&mut app, KeyCode::Char('t')).await;
        press(&mut app, KeyCode::Char('p')).await;

        assert_eq!(app.model.ui.display_mode, mode);
        assert!(app.model.ui.show_setup_help);
        assert!(!app.model.ui.should_quit);
        assert!(app.model.ui.terminal_requests.is_empty());
    }

    // ========================================
    // CONFIRMATIONS
    // ========================================

    #[tokio::test]
    async fn test_capital_y_confirms() {
        let dir = std::env::temp_dir().join(format!("stui-capital-y-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut app = create_test_app();
        app.model.ui.confirm_action = Some(crate::model::ConfirmAction::Delete {
            path: file.display().to_string(),
            name: "a.txt".to_string(),
            is_dir: false,
        });

        press(&mut app, KeyCode::Char('Y')).await;
        let deleted = !file.exists();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(deleted);
        assert_eq!(app.model.ui.confirm_action, None);
    }

    // ========================================
    // VIM KEYS MATCH THEIR ARROW KEYS
    // ========================================

    /// Vim mode, previewing a.txt in the root of media
    async fn previewing(vim: bool) -> App {
        let mut app = folder_list(true);
        press(&mut app, KeyCode::Char('l')).await;
        select(&mut app, "a.txt");
        press(&mut app, KeyCode::Right).await;
        assert!(app.model.ui.file_info_popup.is_some());
        app.model.ui.vim_mode = vim;
        app
    }

    /// The preview's scroll offset after `key`, starting from `from`
    async fn preview_scroll_after(from: u16, key: KeyCode, modifiers: KeyModifiers) -> u16 {
        let mut app = previewing(true).await;
        app.model.ui.file_info_popup.as_mut().unwrap().scroll_offset = from;
        press_with(&mut app, key, modifiers).await;
        app.model.ui.file_info_popup.as_ref().unwrap().scroll_offset
    }

    #[tokio::test]
    async fn test_vim_h_closes_the_preview_like_left() {
        let mut app = previewing(true).await;
        press(&mut app, KeyCode::Char('h')).await;
        assert!(app.model.ui.file_info_popup.is_none());

        let mut app = previewing(true).await;
        press(&mut app, KeyCode::Left).await;
        assert!(app.model.ui.file_info_popup.is_none());
    }

    #[tokio::test]
    async fn test_h_keeps_the_preview_open_without_vim_mode() {
        let mut app = previewing(false).await;

        press(&mut app, KeyCode::Char('h')).await;

        assert!(app.model.ui.file_info_popup.is_some());
    }

    #[tokio::test]
    async fn test_preview_home_and_end_jump_like_gg_and_g() {
        let none = KeyModifiers::NONE;
        let shift = KeyModifiers::SHIFT;
        assert_eq!(preview_scroll_after(50, KeyCode::Home, none).await, 0);
        assert_eq!(
            preview_scroll_after(50, KeyCode::End, none).await,
            preview_scroll_after(50, KeyCode::Char('G'), shift).await
        );
    }

    #[tokio::test]
    async fn test_preview_page_keys_scroll_like_ctrl_f_and_ctrl_b() {
        let none = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(
            preview_scroll_after(50, KeyCode::PageDown, none).await,
            preview_scroll_after(50, KeyCode::Char('f'), ctrl).await
        );
        assert_eq!(
            preview_scroll_after(50, KeyCode::PageUp, none).await,
            preview_scroll_after(50, KeyCode::Char('b'), ctrl).await
        );
        assert_ne!(
            preview_scroll_after(50, KeyCode::PageDown, none).await,
            preview_scroll_after(50, KeyCode::Char('d'), ctrl).await,
            "a page is a full page, not half"
        );
    }

    /// Folder list with `media` (Send & Receive) and its type menu open on it
    async fn folder_type_menu() -> App {
        let mut app = folder_list(true);
        press(&mut app, KeyCode::Char('c')).await;
        assert!(app.model.ui.folder_type_selection.is_some());
        app
    }

    fn folder_type_index(app: &App) -> usize {
        app.model
            .ui
            .folder_type_selection
            .as_ref()
            .unwrap()
            .selected_index
    }

    #[tokio::test]
    async fn test_folder_type_menu_moves_with_j_and_k_like_arrows() {
        let mut arrows = folder_type_menu().await;
        let mut vim = folder_type_menu().await;
        let start = folder_type_index(&arrows);

        press(&mut arrows, KeyCode::Down).await;
        press(&mut vim, KeyCode::Char('j')).await;
        assert_eq!(folder_type_index(&vim), folder_type_index(&arrows));
        assert_ne!(folder_type_index(&vim), start);

        press(&mut arrows, KeyCode::Up).await;
        press(&mut vim, KeyCode::Char('k')).await;
        assert_eq!(folder_type_index(&vim), start);
        assert_eq!(folder_type_index(&arrows), start);
    }

    fn pattern_menu() -> App {
        let mut app = create_test_app();
        view_folder_root(&mut app, "media", vec![file_item("a.mkv")]);
        app.model.ui.pattern_selection = Some(crate::model::PatternSelectionState {
            folder_id: "media".to_string(),
            item_name: "a.mkv".to_string(),
            patterns: vec!["/a.mkv".to_string(), "*.mkv".to_string()],
            selected_index: Some(0),
        });
        app
    }

    fn pattern_index(app: &App) -> Option<usize> {
        app.model
            .ui
            .pattern_selection
            .as_ref()
            .unwrap()
            .selected_index
    }

    #[tokio::test]
    async fn test_pattern_menu_moves_with_j_and_k_like_arrows() {
        let mut arrows = pattern_menu();
        let mut vim = pattern_menu();

        press(&mut arrows, KeyCode::Down).await;
        press(&mut vim, KeyCode::Char('j')).await;
        assert_eq!(pattern_index(&vim), Some(1));
        assert_eq!(pattern_index(&arrows), Some(1));

        press(&mut arrows, KeyCode::Up).await;
        press(&mut vim, KeyCode::Char('k')).await;
        assert_eq!(pattern_index(&vim), Some(0));
        assert_eq!(pattern_index(&arrows), Some(0));
    }

    fn history_popup(vim: bool) -> App {
        let mut app = create_test_app();
        app.model.ui.vim_mode = vim;
        let entries = (0..20)
            .map(|n| crate::model::types::FolderHistoryEntry {
                timestamp: std::time::SystemTime::UNIX_EPOCH,
                event_type: "Modified".to_string(),
                file_path: format!("f{n}"),
                file_size: None,
            })
            .collect();
        app.model.ui.folder_history_modal = Some(crate::model::types::FolderHistoryModal {
            folder_id: "media".to_string(),
            folder_label: "media".to_string(),
            entries,
            selected_index: 10,
            total_files_scanned: 20,
            loading: false,
            has_more: false,
            current_offset: 20,
            all_files_sorted: None,
        });
        app
    }

    fn history_index(app: &App) -> usize {
        app.model
            .ui
            .folder_history_modal
            .as_ref()
            .unwrap()
            .selected_index
    }

    #[tokio::test]
    async fn test_history_home_jumps_to_the_first_entry_in_both_modes() {
        for vim in [false, true] {
            let mut app = history_popup(vim);
            press(&mut app, KeyCode::Home).await;
            assert_eq!(history_index(&app), 0, "vim mode {vim}");
        }
    }

    #[tokio::test]
    async fn test_history_gg_still_jumps_to_the_first_entry() {
        let mut app = history_popup(true);

        press(&mut app, KeyCode::Char('g')).await;
        press(&mut app, KeyCode::Char('g')).await;

        assert_eq!(history_index(&app), 0);
    }
}
