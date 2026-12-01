use crate::App;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use stui::DisplayMode;

use super::{
    breadcrumb, dialogs, folder_list, layout, legend, search, status_bar, system_bar, toast,
};

/// Main render function - orchestrates all UI rendering
/// This replaces the large terminal.draw() closure in main.rs
pub fn render(f: &mut Frame, app: &mut App) {
    let size = f.area();

    // Calculate layout (with legend parameters for dynamic height)
    let has_breadcrumbs = !app.model.navigation.breadcrumb_trail.is_empty();

    // Check if restore is available (needed for legend height calculation)
    let can_restore = if !app.model.navigation.breadcrumb_trail.is_empty() {
        let folder_id = &app.model.navigation.breadcrumb_trail[0].folder_id;
        let folder_status = app.model.syncthing.folder_statuses.get(folder_id);
        crate::logic::folder::should_show_restore_button(
            app.model.navigation.focus_level,
            folder_status,
        )
    } else {
        false
    };

    // Calculate status bar data (needed for status height calculation)
    // Clone strings to avoid borrowing issues
    let (
        breadcrumb_folder_label,
        breadcrumb_folder_id,
        breadcrumb_item_count,
        breadcrumb_selected_item,
    ) = if app.model.navigation.focus_level > 0 {
        let level_idx = app.model.navigation.focus_level - 1;
        if let Some(level) = app.model.navigation.breadcrumb_trail.get(level_idx) {
            let folder_label = Some(level.folder_label.clone());
            let folder_id = Some(level.folder_id.clone());
            // Use filtered_items if active, otherwise use all items (same as breadcrumb rendering)
            let display_items = level.filtered_items.as_ref().unwrap_or(&level.items);
            let item_count = Some(display_items.len());
            let selected_item = level.selected_index.and_then(|sel| {
                display_items.get(sel).map(|item| {
                    let display = crate::logic::display::level_item_display(
                        &app.model.syncthing,
                        level,
                        item,
                        &app.model.pending,
                    );
                    (item.name.clone(), item.item_type.clone(), display)
                })
            });
            (folder_label, folder_id, item_count, selected_item)
        } else {
            (None, None, None, None)
        }
    } else {
        (None, None, None, None)
    };

    let pending_operations_count: usize = app.model.pending.ignore_delete_count();

    // Calculate dynamic status bar height
    let out_of_sync_filter_active = app.model.ui.out_of_sync_filter.is_some();
    let out_of_sync_filter_progress = breadcrumb_folder_id
        .as_ref()
        .filter(|_| out_of_sync_filter_active)
        .and_then(|id| app.model.syncthing.need_paging.get(id))
        .and_then(crate::logic::need_paging::need_paging_progress);
    let versions_filter = app.model.ui.versions_filter.as_ref().map(|f| f.loading);
    let status_height = status_bar::calculate_status_height(
        size.width,
        &app.icon_renderer,
        app.model.navigation.focus_level,
        &app.model.syncthing.folders,
        &app.model.syncthing.folder_statuses,
        app.model.navigation.folders_state_selection,
        breadcrumb_folder_label.clone(),
        breadcrumb_folder_id.clone(),
        breadcrumb_item_count,
        breadcrumb_selected_item.clone(),
        app.model.ui.sort_mode.as_str(),
        app.model.ui.sort_reverse,
        app.model.performance.last_load_time_ms,
        app.model.performance.cache_hit,
        pending_operations_count,
        out_of_sync_filter_active,
        out_of_sync_filter_progress,
        versions_filter,
        &app.model.ui.folder_activity,
        &app.model.syncthing.last_folder_updates,
        app.model.syncthing.connected_device_count,
    );

    // Determine if search should be visible
    let search_visible = app.model.ui.search_mode || !app.model.ui.search_query.is_empty();
    let undelete = if matches!(
        &breadcrumb_selected_item,
        Some((
            _,
            _,
            Some(crate::logic::display::ItemDisplay::LocallyDeleted)
        ))
    ) {
        Some(legend::UndeleteHint::Undelete)
    } else {
        app.undelete_target().map(|target| {
            if target.is_dir {
                legend::UndeleteHint::RestoreFiles(target.paths.len())
            } else {
                legend::UndeleteHint::RestoreVersion
            }
        })
    };

    let active_filter = if app.model.ui.versions_filter.is_some() {
        legend::ActiveFilter::Versions
    } else if app.model.ui.out_of_sync_filter.is_some() {
        legend::ActiveFilter::OutOfSync
    } else {
        legend::ActiveFilter::None
    };

    let layout_info = layout::calculate_layout(
        size,
        app.model.navigation.breadcrumb_trail.len(),
        has_breadcrumbs,
        app.model.ui.vim_mode,
        app.model.navigation.focus_level,
        can_restore,
        status_height,
        search_visible,
        undelete,
        active_filter,
    );

    // Render system info bar at the top
    let (total_files, total_dirs, total_bytes) = app.get_local_state_summary();
    system_bar::render_system_bar(
        f,
        layout_info.system_area,
        &app.model.syncthing.connection_state,
        app.model.syncthing.system_status.as_ref(),
        app.model.syncthing.device_name.as_deref(),
        (total_files, total_dirs, total_bytes),
        app.model.syncthing.last_transfer_rates,
        app.model.syncthing.version.as_deref(),
        &app.icon_renderer,
    );

    // Render folders pane if visible
    if layout_info.folders_visible
        && let Some(folders_area) = layout_info.folders_area
    {
        // Create temporary ListState for rendering
        let mut temp_state = ratatui::widgets::ListState::default();
        temp_state.select(app.model.navigation.folders_state_selection);
        folder_list::render_folder_list(
            f,
            folders_area,
            &app.model.syncthing.folders,
            &app.model.syncthing.folder_statuses,
            app.model.syncthing.statuses_loaded,
            &mut temp_state,
            app.model.navigation.focus_level == 0,
            &app.icon_renderer,
            &app.model.syncthing.last_folder_updates,
        );
    }

    // Render breadcrumb levels
    let mut breadcrumb_idx = 0;
    for (idx, level) in app.model.navigation.breadcrumb_trail.iter_mut().enumerate() {
        if idx + 1 < layout_info.start_pane {
            continue; // Skip panes that are off-screen to the left
        }

        if breadcrumb_idx >= layout_info.breadcrumb_areas.len() {
            break; // No more areas to render into
        }

        let area = layout_info.breadcrumb_areas[breadcrumb_idx];

        // Determine title
        let title = if let Some(ref prefix) = level.prefix {
            // Show last part of path
            let parts: Vec<&str> = prefix.trim_end_matches('/').split('/').collect();
            parts
                .last()
                .map(|s| s.to_string())
                .unwrap_or_else(|| level.folder_label.clone())
        } else {
            level.folder_label.clone()
        };

        let is_focused = app.model.navigation.focus_level == idx + 1;
        // All ancestor breadcrumbs should remain highlighted when drilling deeper
        let is_parent_selected = app.model.navigation.focus_level > idx + 1;

        // Convert DisplayMode from main.rs to ui::breadcrumb::DisplayMode
        let display_mode = match app.model.ui.display_mode {
            crate::DisplayMode::Off => DisplayMode::Off,
            crate::DisplayMode::TimestampOnly => DisplayMode::TimestampOnly,
            crate::DisplayMode::TimestampAndSize => DisplayMode::TimestampAndSize,
        };

        let displays: std::collections::HashMap<String, crate::logic::display::ItemDisplay> = level
            .display_items()
            .iter()
            .filter_map(|item| {
                crate::logic::display::level_item_display(
                    &app.model.syncthing,
                    level,
                    item,
                    &app.model.pending,
                )
                .map(|display| (item.name.clone(), display))
            })
            .collect();

        let counts: std::collections::HashMap<String, String> = app
            .model
            .syncthing
            .versions
            .get(&level.folder_id)
            .and_then(|v| v.by_path.as_ref())
            .map(|map| {
                let prefix = level.prefix.as_deref().unwrap_or("");
                level
                    .display_items()
                    .iter()
                    .filter(|item| item.item_type != "FILE_INFO_TYPE_DIRECTORY")
                    .filter_map(|item| {
                        let n =
                            crate::logic::versions::count(map, &format!("{prefix}{}", item.name));
                        (n > 0).then(|| (item.name.clone(), app.icon_renderer.version_count(n)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Create temporary ListState for rendering
        let mut temp_state = ratatui::widgets::ListState::default();
        temp_state.select(level.selected_index);
        breadcrumb::render_breadcrumb_panel(
            f,
            area,
            &level.items,                  // Unfiltered source
            level.filtered_items.as_ref(), // Filtered view (if active)
            &displays,
            &counts,
            &mut temp_state,
            &title,
            is_focused,
            is_parent_selected,
            display_mode,
            &app.icon_renderer,
            &level.translated_base_path,
            level.prefix.as_deref(),
        );
        // Sync back the selection
        level.selected_index = temp_state.selected();

        breadcrumb_idx += 1;
    }

    // Render search input if visible
    if let Some(search_area) = layout_info.search_area {
        let match_count = if app.model.navigation.focus_level > 0 {
            let level_idx = app.model.navigation.focus_level - 1;
            app.model
                .navigation
                .breadcrumb_trail
                .get(level_idx)
                .map(|level| level.display_items().len()) // Use display_items to respect filtering
        } else {
            None
        };

        search::render_search_input(
            f,
            search_area,
            &app.model.ui.search_query,
            app.model.ui.search_mode,
            match_count,
            app.model.ui.vim_mode,
        );
    }

    // Render hotkey legend if there's space
    if let Some(legend_area) = layout_info.legend_area {
        legend::render_legend(
            f,
            legend_area,
            app.model.ui.vim_mode,
            app.model.navigation.focus_level,
            can_restore,
            app.model.ui.search_mode,
            !app.model.ui.search_query.is_empty(),
            undelete,
            active_filter,
        );
    }

    // Render status bar at the bottom (using data calculated earlier for height)
    status_bar::render_status_bar(
        f,
        layout_info.status_area,
        &app.icon_renderer,
        app.model.navigation.focus_level,
        &app.model.syncthing.folders,
        &app.model.syncthing.folder_statuses,
        app.model.navigation.folders_state_selection,
        breadcrumb_folder_label,
        breadcrumb_folder_id,
        breadcrumb_item_count,
        breadcrumb_selected_item,
        app.model.ui.sort_mode.as_str(),
        app.model.ui.sort_reverse,
        app.model.performance.last_load_time_ms,
        app.model.performance.cache_hit,
        pending_operations_count,
        out_of_sync_filter_active,
        out_of_sync_filter_progress,
        versions_filter,
        &app.model.ui.folder_activity,
        &app.model.syncthing.last_folder_updates,
        app.model.syncthing.connected_device_count,
    );

    // Everything drawn from here on is an overlay; recede what is behind it
    maybe_dim_background(f.buffer_mut(), size, &app.model);

    // Render setup help dialog if active
    if app.model.ui.show_setup_help {
        // Get error message from connection state
        let error_message = match &app.model.syncthing.connection_state {
            crate::model::syncthing::ConnectionState::Disconnected { message, .. } => {
                message.as_str()
            }
            _ => "Unknown error",
        };
        dialogs::render_setup_help(f, error_message, &app.model.ui.config_path);
    }

    if let Some(pattern_state) = &mut app.model.ui.pattern_selection {
        // Create temporary ListState for rendering
        let mut temp_state = ratatui::widgets::ListState::default();
        temp_state.select(pattern_state.selected_index);
        dialogs::render_pattern_selection(f, &pattern_state.patterns, &mut temp_state);
        // Sync back the selection
        pattern_state.selected_index = temp_state.selected();
    }

    if let Some(type_state) = &mut app.model.ui.folder_type_selection {
        // Create temporary ListState for rendering
        let mut temp_state = ratatui::widgets::ListState::default();
        temp_state.select(Some(type_state.selected_index));
        dialogs::render_folder_type_selection(
            f,
            &type_state.folder_label,
            &type_state.current_type,
            &mut temp_state,
        );
        // Sync back the selection (though it's managed by our own index)
        if let Some(selected) = temp_state.selected() {
            type_state.selected_index = selected;
        }
    }

    if let Some(menu) = &app.model.ui.folder_group_menu {
        dialogs::render_folder_group_menu(f, menu);
    }
    if let Some(input) = &app.model.ui.group_name_input {
        dialogs::render_group_name_input(f, input);
    }
    if let Some(menu) = &app.model.ui.versioning_menu {
        super::versioning::render_versioning_menu(f, menu);
    }
    if let Some(form) = &app.model.ui.versioning_form {
        super::versioning::render_versioning_form(f, form);
    }

    // Render file info popup if active
    if let Some(state) = &mut app.model.ui.file_info_popup {
        let my_device_id = app
            .model
            .syncthing
            .system_status
            .as_ref()
            .map(|s| s.my_id.as_str());
        let status = dialogs::PreviewStatus::of(
            state,
            app.model.ui.preview_details_refetch.as_ref(),
            app.model.ui.restore_in_flight.is_some(),
        );
        dialogs::render_file_info(
            f,
            state,
            &app.model.syncthing.devices,
            my_device_id,
            &app.icon_renderer,
            app.model.ui.image_font_size,
            &mut app.image_state_map,
            app.model.ui.vim_mode,
            status,
        );
    }

    // Render confirmation dialogs if active; after the file info popup, which they can be opened from
    if let Some(action) = &app.model.ui.confirm_action {
        match action {
            crate::model::ConfirmAction::Revert { changed_files, .. } => {
                dialogs::render_revert_confirmation(f, changed_files);
            }
            crate::model::ConfirmAction::Delete { name, is_dir, .. } => {
                dialogs::render_delete_confirmation(f, name, *is_dir);
            }
            crate::model::ConfirmAction::IgnoreDelete { name, is_dir, .. } => {
                // Not implemented - would render ignore+delete confirmation
                dialogs::render_delete_confirmation(f, name, *is_dir);
            }
            crate::model::ConfirmAction::PauseResume {
                label, is_paused, ..
            } => {
                dialogs::render_pause_resume_confirmation(f, label, *is_paused);
            }
            crate::model::ConfirmAction::Rescan { folder_label, .. } => {
                dialogs::render_rescan_confirmation(f, folder_label);
            }
            crate::model::ConfirmAction::RestoreVersion {
                name,
                saved,
                deleted,
                receive_only,
                ..
            } => {
                dialogs::render_restore_confirmation(f, name, saved, *deleted, *receive_only);
            }
            crate::model::ConfirmAction::UndeleteFolder {
                target,
                receive_only,
            } => {
                dialogs::render_undelete_confirmation(
                    f,
                    &target.label,
                    target.paths.len(),
                    *receive_only,
                );
            }
        }
    }

    // Render folder history modal (if active)
    if let Some(ref modal_state) = app.model.ui.folder_history_modal {
        crate::ui::folder_history::render_folder_history_modal(
            f,
            size,
            modal_state,
            &app.icon_renderer,
        );
    }

    if let Some(state) = &mut app.model.ui.system_log {
        crate::ui::system_log::render_system_log(f, size, state);
    }

    // Render toast notification if active
    if let Some(t) = &app.model.ui.toast {
        toast::render_toast(f, size, t);
    }
}

/// Style applied to everything behind an open modal.
/// Resets bg and strips every modifier except DIM so selection bars and bold/reversed
/// text recede along with the rest.
fn dim_style() -> Style {
    Style::default()
        .fg(Color::DarkGray)
        .bg(Color::Reset)
        .add_modifier(Modifier::DIM)
        .remove_modifier(Modifier::all() - Modifier::DIM)
}

/// Dim the background when a modal is open; no-op otherwise.
fn maybe_dim_background(buf: &mut Buffer, area: Rect, model: &crate::model::Model) {
    if crate::logic::ui::modal_open(model) {
        dim_background(buf, area);
    }
}

/// Dim every cell in `area`. Overlays drawn afterwards keep their own styling.
fn dim_background(buf: &mut Buffer, area: Rect) {
    buf.set_style(area, dim_style());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};

    // ========================================
    // DIM BACKGROUND
    // ========================================

    fn is_dimmed(buf: &Buffer, x: u16, y: u16) -> bool {
        let cell = &buf[(x, y)];
        cell.fg == Color::DarkGray
            && cell.bg == Color::Reset
            && cell.modifier.contains(Modifier::DIM)
    }

    #[test]
    fn test_dim_background_dims_every_cell_and_keeps_text() {
        let area = Rect::new(0, 0, 10, 3);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, "hello", Style::default().fg(Color::Green));
        dim_background(&mut buf, area);
        for y in 0..3 {
            for x in 0..10 {
                assert!(is_dimmed(&buf, x, y), "cell ({x},{y}) not dimmed");
            }
        }
        assert_eq!(buf[(0, 0)].symbol(), "h");
    }

    #[test]
    fn test_dim_background_overrides_highlight_bg_and_modifiers() {
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(
            0,
            0,
            "selected",
            Style::default()
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED),
        );
        dim_background(&mut buf, area);
        assert_eq!(buf[(0, 0)].bg, Color::Reset);
        assert!(!buf[(0, 0)].modifier.contains(Modifier::BOLD));
        assert!(!buf[(0, 0)].modifier.contains(Modifier::REVERSED));
        assert!(buf[(0, 0)].modifier.contains(Modifier::DIM));
    }

    #[test]
    fn test_popup_drawn_after_dim_keeps_normal_style() {
        let backend = TestBackend::new(30, 9);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let full = f.area();
                f.render_widget(
                    Paragraph::new("background text everywhere")
                        .style(Style::default().fg(Color::Cyan)),
                    full,
                );
                dim_background(f.buffer_mut(), full);
                let popup = Rect::new(10, 3, 10, 3);
                f.render_widget(Clear, popup);
                f.render_widget(
                    Block::default()
                        .borders(Borders::ALL)
                        .style(Style::default().fg(Color::Yellow)),
                    popup,
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        assert!(is_dimmed(buf, 0, 0));
        assert!(is_dimmed(buf, 29, 8));
        assert!(!is_dimmed(buf, 10, 3));
        assert_eq!(buf[(10, 3)].fg, Color::Yellow);
        assert!(!buf[(10, 3)].modifier.contains(Modifier::DIM));
    }

    #[test]
    fn test_no_modal_leaves_buffer_untouched() {
        let model = crate::model::Model::new(false);
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, "text", Style::default().fg(Color::Green));
        maybe_dim_background(&mut buf, area, &model);
        assert_eq!(buf[(0, 0)].fg, Color::Green);
        assert!(!buf[(0, 0)].modifier.contains(Modifier::DIM));
    }

    #[test]
    fn test_modal_open_dims_buffer_via_maybe_dim() {
        let mut model = crate::model::Model::new(false);
        model.ui.show_setup_help = true;
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, "text", Style::default().fg(Color::Green));
        maybe_dim_background(&mut buf, area, &model);
        assert!(is_dimmed(&buf, 0, 0));
    }

    #[test]
    fn test_toast_only_does_not_dim_via_maybe_dim() {
        let mut model = crate::model::Model::new(false);
        model.ui.show_info("hi");
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, "text", Style::default().fg(Color::Green));
        maybe_dim_background(&mut buf, area, &model);
        assert_eq!(buf[(0, 0)].fg, Color::Green);
    }

    #[test]
    fn test_deleted_row_is_not_drawn_as_loading() {
        use crate::test_support::{create_test_app, file_item, view_folder_root};
        let mut app = create_test_app();
        view_folder_root(&mut app, "f", vec![file_item("a.txt")]);
        let level = &mut app.model.navigation.breadcrumb_trail[0];
        level.filtered_items = Some(vec![file_item("gone.txt")]);
        level.deleted_rows.insert("gone.txt".to_string());
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("gone.txt"));
        assert!(text.contains("👻"), "no deleted icon drawn");
    }
}
