use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, Borders, List, ListItem, ListState, Padding, Paragraph, Scrollbar,
        ScrollbarOrientation, ScrollbarState, Wrap,
    },
};

/// Columns a preview popup pane spends on its borders and horizontal padding
const PANE_CHROME: u16 = 4;

use super::icons::IconRenderer;
use crate::api::LocalChangedFile;
use crate::model::FileInfoPopupState;
use crate::utils;
use crate::{ImagePreviewState, api::Device};

/// Create a centered rectangle within the given area
fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: (area.width.saturating_sub(width)) / 2,
        y: (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}

/// Render the revert confirmation dialog (for restoring deleted files in receive-only folders)
pub fn render_revert_confirmation(f: &mut Frame, changed_files: &[LocalChangedFile]) {
    let file_list = changed_files
        .iter()
        .take(5)
        .map(|file| format!("  - {}", file.name))
        .collect::<Vec<_>>()
        .join("\n");

    let more_text = if changed_files.len() > 5 {
        format!("\n  ... and {} more", changed_files.len() - 5)
    } else {
        String::new()
    };

    let prompt_text = format!(
        "Revert folder to restore deleted files?\n\n\
        WARNING: This will remove {} local change(s):\n{}{}\n\n\
        Continue? (y/n)",
        changed_files.len(),
        file_list,
        more_text
    );

    // Center the prompt - adjust height based on number of files shown
    let area = f.area();
    let prompt_width = 60;
    let base_height = 10;
    let file_lines = changed_files.len().min(5);
    let prompt_height = base_height + file_lines as u16;
    let prompt_area = centered_rect(area, prompt_width, prompt_height);

    let prompt = Paragraph::new(prompt_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Confirm Revert")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(ratatui::widgets::Wrap { trim: false });

    f.render_widget(ratatui::widgets::Clear, prompt_area);
    f.render_widget(prompt, prompt_area);
}

/// Render the delete confirmation dialog
pub fn render_delete_confirmation(f: &mut Frame, display_name: &str, is_dir: bool) {
    let item_type = if is_dir { "directory" } else { "file" };

    let prompt_text = format!(
        "Delete {} from disk?\n\n\
        {}: {}\n\n\
        WARNING: This action cannot be undone!\n\n\
        Continue? (y/n)",
        item_type,
        if is_dir { "Directory" } else { "File" },
        display_name
    );

    // Center the prompt
    let area = f.area();
    let prompt_width = 50;
    let prompt_height = 11;
    let prompt_area = centered_rect(area, prompt_width, prompt_height);

    let prompt = Paragraph::new(prompt_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Confirm Delete")
                .border_style(Style::default().fg(Color::Red)),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(ratatui::widgets::Wrap { trim: false });

    f.render_widget(ratatui::widgets::Clear, prompt_area);
    f.render_widget(prompt, prompt_area);
}

/// Render pause/resume folder confirmation dialog
pub fn render_pause_resume_confirmation(f: &mut Frame, folder_label: &str, is_paused: bool) {
    let action = if is_paused { "Resume" } else { "Pause" };
    let action_lower = if is_paused { "resume" } else { "pause" };

    let prompt_text = format!(
        "{} folder?\n\n\
        Folder: {}\n\n\
        This will {} syncing for this folder.\n\n\
        Continue? (y/n)",
        action, folder_label, action_lower
    );

    // Center the prompt
    let area = f.area();
    let prompt_width = 50;
    let prompt_height = 10;
    let prompt_area = centered_rect(area, prompt_width, prompt_height);

    let border_color = if is_paused {
        Color::Green
    } else {
        Color::Yellow
    };

    let prompt = Paragraph::new(prompt_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Confirm {}", action))
                .border_style(Style::default().fg(border_color)),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(ratatui::widgets::Wrap { trim: false });

    f.render_widget(ratatui::widgets::Clear, prompt_area);
    f.render_widget(prompt, prompt_area);
}

/// Render the pattern selection menu (for removing ignore patterns)
pub fn render_pattern_selection(f: &mut Frame, patterns: &[String], state: &mut ListState) {
    let menu_items: Vec<ListItem> = patterns
        .iter()
        .map(|pattern| {
            ListItem::new(Span::raw(pattern.clone())).style(Style::default().fg(Color::White))
        })
        .collect();

    // Center the menu
    let area = f.area();
    let menu_width = 60;
    let menu_height = (patterns.len() as u16 + 6).min(20); // +6 for borders and instructions
    let menu_area = Rect {
        x: (area.width.saturating_sub(menu_width)) / 2,
        y: (area.height.saturating_sub(menu_height)) / 2,
        width: menu_width,
        height: menu_height,
    };

    let menu = List::new(menu_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Select Pattern to Remove (↑↓ to navigate, Enter to remove, Esc to cancel)")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("► ");

    f.render_widget(ratatui::widgets::Clear, menu_area);
    f.render_stateful_widget(menu, menu_area, state);
}

/// Render the folder type selection menu
pub fn render_folder_type_selection(
    f: &mut Frame,
    folder_label: &str,
    current_type: &str,
    state: &mut ListState,
) {
    let types = [
        ("Send Only", "sendonly"),
        ("Send & Receive", "sendreceive"),
        ("Receive Only", "receiveonly"),
    ];

    let menu_items: Vec<ListItem> = types
        .iter()
        .map(|(display_name, api_name)| {
            let mut style = Style::default().fg(Color::White);
            // Highlight current type
            if *api_name == current_type {
                style = style.add_modifier(Modifier::ITALIC).fg(Color::Cyan);
            }
            ListItem::new(Span::styled(*display_name, style))
        })
        .collect();

    // Center the menu
    let area = f.area();
    let menu_width = 50;
    let menu_height = 11; // 3 items + borders + title + instructions
    let menu_area = Rect {
        x: (area.width.saturating_sub(menu_width)) / 2,
        y: (area.height.saturating_sub(menu_height)) / 2,
        width: menu_width,
        height: menu_height,
    };

    let title = format!("Change Folder Type: {}", folder_label);
    let menu = List::new(menu_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .title_bottom("↑↓ to navigate, Enter to select, Esc to cancel")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("► ");

    f.render_widget(ratatui::widgets::Clear, menu_area);
    f.render_stateful_widget(menu, menu_area, state);
}

fn centered_menu_area(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height: height.min(area.height),
    }
}

/// Folder group menu: existing groups, "No group" and "New group…"
pub fn render_folder_group_menu(f: &mut Frame, menu: &crate::model::types::FolderGroupMenuState) {
    use crate::model::types::GroupMenuOption;
    let items: Vec<ListItem> = menu
        .options
        .iter()
        .map(|option| {
            let (label, is_current) = match option {
                GroupMenuOption::Group(name) => (name.clone(), *name == menu.current_group),
                GroupMenuOption::NoGroup => ("No group".to_string(), menu.current_group.is_empty()),
                GroupMenuOption::NewGroup => ("New group…".to_string(), false),
            };
            if is_current {
                ListItem::new(Span::styled(
                    format!("{}  (current)", label),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::ITALIC),
                ))
            } else {
                ListItem::new(Span::styled(label, Style::default().fg(Color::White)))
            }
        })
        .collect();

    let height = (menu.options.len() as u16).saturating_add(2).max(5);
    let area = centered_menu_area(f.area(), 50, height);
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Folder group: {}", menu.folder_label))
                .title_bottom("↑↓ select, Enter apply, Esc cancel")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("► ");
    let mut state = ListState::default();
    state.select(Some(menu.selected_index));
    f.render_widget(ratatui::widgets::Clear, area);
    f.render_stateful_widget(list, area, &mut state);
}

/// One-line input for a new group name
pub fn render_group_name_input(f: &mut Frame, input: &crate::model::types::GroupNameInputState) {
    let area = centered_menu_area(f.area(), 50, 4);
    let mut lines = vec![Line::from(format!("{}█", input.text))];
    if input.show_empty_hint {
        lines.push(Line::from(Span::styled(
            "Name can't be empty",
            Style::default().fg(Color::Yellow),
        )));
    }
    let paragraph = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("New group for {}", input.menu.folder_label))
            .title_bottom("Enter save, Esc back")
            .border_style(Style::default().fg(Color::Yellow)),
    );
    f.render_widget(ratatui::widgets::Clear, area);
    f.render_widget(paragraph, area);
}

/// Text shown in place of file content. The locally deleted explanation is guidance, not an
/// error, so it has no "Error:" prefix.
fn preview_message_text(msg: &str) -> String {
    if msg == crate::logic::sync_states::locally_deleted_message() {
        msg.to_string()
    } else {
        format!("Error: {}", msg)
    }
}

/// What the popup shows while a restore settles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreviewStatus {
    /// Sync details are being fetched again for this file
    pub loading_details: bool,
    /// A restore is running
    pub restoring: bool,
}

impl PreviewStatus {
    pub fn of(
        state: &FileInfoPopupState,
        refetch: Option<&crate::model::types::PreviewDetailsRefetch>,
        restoring: bool,
    ) -> Self {
        Self {
            loading_details: refetch
                .is_some_and(|r| r.folder_id == state.folder_id && r.path == state.file_path),
            restoring,
        }
    }
}

/// Render the file information popup with metadata and preview
#[allow(clippy::too_many_arguments)]
pub fn render_file_info(
    f: &mut Frame,
    state: &mut FileInfoPopupState,
    devices: &[Device],
    my_device_id: Option<&str>,
    icon_renderer: &IconRenderer,
    image_font_size: Option<(u16, u16)>,
    image_state_map: &mut std::collections::HashMap<String, crate::ImagePreviewState>,
    vim_mode: bool,
    status: PreviewStatus,
) {
    // Calculate centered area (90% width, 90% height)
    let area = f.area();
    let popup_width = (area.width as f32 * 0.9) as u16;
    let popup_height = (area.height as f32 * 0.9) as u16;
    let popup_x = (area.width.saturating_sub(popup_width)) / 2;
    let popup_y = (area.height.saturating_sub(popup_height)) / 2;

    let popup_area = Rect {
        x: popup_x,
        y: popup_y,
        width: popup_width,
        height: popup_height,
    };

    // Clear background
    f.render_widget(ratatui::widgets::Clear, popup_area);

    // Split into two columns - metadata gets reasonable fixed width, preview gets the rest
    // Use 35 chars for metadata (should fit most filenames without wrapping)
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(35),
            Constraint::Min(50), // Preview gets at least 50 chars
        ])
        .split(popup_area);

    // Render metadata column, with the version list below it when the file has versions
    let mut metadata_area = columns[0];
    let mut versions_area = None;
    if let Some(versions) = &state.versions {
        let rows = versions.entries.len() + usize::from(versions.has_current);
        let wanted = (rows + 3).min(metadata_area.height as usize / 2) as u16;
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(wanted)])
            .split(metadata_area);
        metadata_area = split[0];
        versions_area = Some(split[1]);
    }
    if let Some(area) = versions_area {
        render_versions_block(f, area, state);
    }
    render_metadata_column(
        f,
        metadata_area,
        state,
        devices,
        my_device_id,
        icon_renderer,
        image_state_map,
        status.loading_details,
    );

    // Render preview column
    render_preview_column(
        f,
        columns[1],
        state,
        image_font_size,
        image_state_map,
        vim_mode,
        status.restoring,
    );
}

/// The preview title prefix of the selected saved version; empty on Current.
fn version_prefix(state: &FileInfoPopupState) -> String {
    let Some(versions) = &state.versions else {
        return String::new();
    };
    match (versions.selected, versions.selected_version()) {
        (Some(index), Some(version)) => crate::logic::versions::version_title(
            index,
            versions.entries.len(),
            version,
            versions.trash_can,
            &jiff::ZonedDateTime::now(),
        ),
        _ => String::new(),
    }
}

/// The `Versions (N)` block: `Current` (when the file exists) and the saved versions, windowed
/// so the selected row stays visible.
fn render_versions_block(f: &mut Frame, area: Rect, state: &FileInfoPopupState) {
    let Some(versions) = &state.versions else {
        return;
    };
    let now = jiff::ZonedDateTime::now();
    let marker = |selected: bool| if selected { "▸ " } else { "  " };
    let mut rows: Vec<Line> = Vec::new();
    if versions.has_current {
        rows.push(Line::from(format!(
            "{}{:<16}{:>8}",
            marker(versions.selected.is_none()),
            "Current",
            utils::format_bytes(state.browse_item.size)
        )));
    }
    for (i, version) in versions.entries.iter().enumerate() {
        rows.push(Line::from(format!(
            "{}{:<16}{:>8}",
            marker(versions.selected == Some(i)),
            crate::logic::versions::list_time(&version.version_time, &now),
            utils::format_bytes(version.size)
        )));
    }
    let selected_row = match versions.selected {
        Some(i) => i + usize::from(versions.has_current),
        None => 0,
    };
    let inner_height = area.height.saturating_sub(2).max(1) as usize;
    let offset = (selected_row + 1).saturating_sub(inner_height);
    let visible: Vec<Line> = rows.into_iter().skip(offset).take(inner_height).collect();

    let paragraph = Paragraph::new(visible)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1))
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!("Versions ({})", versions.entries.len())),
        )
        .style(Style::default().fg(Color::White));
    f.render_widget(paragraph, area);
}

#[allow(clippy::too_many_arguments)]
fn render_metadata_column(
    f: &mut Frame,
    area: Rect,
    state: &mut FileInfoPopupState,
    devices: &[Device],
    my_device_id: Option<&str>,
    icon_renderer: &IconRenderer,
    image_state_map: &mut std::collections::HashMap<String, crate::ImagePreviewState>,
    loading_details: bool,
) {
    let mut lines = vec![];
    let deleted = state.versions.as_ref().is_some_and(|v| !v.has_current);

    // Name
    lines.push(Line::from(vec![
        Span::styled("Name: ", Style::default().fg(Color::Yellow)),
        Span::raw(&state.browse_item.name),
    ]));

    // Type
    let item_type = if state.browse_item.item_type == "directory" {
        "Directory"
    } else {
        "File"
    };
    lines.push(Line::from(vec![
        Span::styled("Type: ", Style::default().fg(Color::Yellow)),
        Span::raw(item_type),
    ]));

    // Size
    lines.push(Line::from(vec![
        Span::styled("Size: ", Style::default().fg(Color::Yellow)),
        Span::raw(utils::format_bytes(state.browse_item.size)),
    ]));

    // Modified time
    lines.push(Line::from(vec![
        Span::styled("Modified: ", Style::default().fg(Color::Yellow)),
        Span::raw(crate::logic::formatting::format_datetime(
            &state.browse_item.mod_time,
        )),
    ]));

    // Image resolution (if this is an image with loaded metadata)
    if state.is_image
        && let Some(
            crate::ImagePreviewState::Ready { metadata, .. }
            | crate::ImagePreviewState::Failed { metadata },
        ) = image_state_map.get(&state.image_key())
        && let Some((width, height)) = metadata.dimensions
    {
        lines.push(Line::from(vec![
            Span::styled("Resolution: ", Style::default().fg(Color::Yellow)),
            Span::raw(format!("{}x{}", width, height)),
        ]));
    }

    lines.push(Line::from(""));

    // File details from API
    if let Some(details) = &state.file_details {
        // Local state
        if let Some(local) = &details.local {
            lines.push(Line::from(vec![
                Span::styled("State (Local): ", Style::default().fg(Color::Yellow)),
                Span::raw(if local.deleted { "Deleted" } else { "Present" }),
            ]));

            lines.push(Line::from(vec![
                Span::styled("Ignored: ", Style::default().fg(Color::Yellow)),
                Span::raw(if local.ignored { "Yes" } else { "No" }),
            ]));

            if !local.permissions.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled("Permissions: ", Style::default().fg(Color::Yellow)),
                    Span::raw(&local.permissions),
                ]));
            }

            if !local.modified_by.is_empty() {
                // Try to find the device name
                let device_name =
                    crate::logic::formatting::device_name_by_short_id(devices, &local.modified_by)
                        .unwrap_or_else(|| {
                            &local.modified_by[..std::cmp::min(12, local.modified_by.len())]
                        });

                lines.push(Line::from(vec![
                    Span::styled("Modified By: ", Style::default().fg(Color::Yellow)),
                    Span::raw(device_name),
                ]));
            }
        }

        lines.push(Line::from(""));

        // Sync status comparison (more user-friendly than sequence numbers)
        if let Some(local) = &details.local
            && let Some(global) = &details.global
        {
            let (status_text, sync_state) = if local.sequence == global.sequence {
                ("In Sync", crate::api::SyncState::Synced)
            } else if local.sequence < global.sequence {
                ("Behind (needs update)", crate::api::SyncState::OutOfSync)
            } else {
                ("Ahead (local changes)", crate::api::SyncState::OutOfSync)
            };

            // Get icon span from icon_renderer (returns [file_icon, status_icon])
            let icon_spans = icon_renderer.item_with_sync_state(false, sync_state);

            let mut status_spans = vec![Span::styled(
                "Sync Status: ",
                Style::default().fg(Color::Yellow),
            )];
            // Add just the status icon (second element, skip the file icon)
            if icon_spans.len() > 1 {
                status_spans.push(icon_spans[1].clone());
            }
            status_spans.push(Span::raw(status_text));

            lines.push(Line::from(status_spans));
        }

        lines.push(Line::from(""));

        // Device availability (only shows connected/online devices)
        let other_devices: Vec<_> = details
            .availability
            .iter()
            .filter(|d| Some(d.id.as_str()) != my_device_id) // Filter out current device
            .collect();

        if !other_devices.is_empty() {
            lines.push(Line::from(Span::styled(
                "Available on (connected):",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));

            for device_avail in other_devices {
                // Try to find the device name
                let device_name = devices
                    .iter()
                    .find(|d| d.id == device_avail.id)
                    .map(|d| d.name.as_str())
                    .unwrap_or_else(|| {
                        &device_avail.id[..std::cmp::min(12, device_avail.id.len())]
                    });

                lines.push(Line::from(format!("  • {}", device_name)));
            }
        } else {
            lines.push(Line::from(Span::styled(
                "Available on: Only this device",
                Style::default().fg(crate::logic::ui::MUTED),
            )));
        }
    } else {
        lines.push(Line::from(Span::styled(
            if deleted {
                "Deleted; only saved versions remain"
            } else if loading_details {
                "Loading sync details…"
            } else {
                "API details not available"
            },
            Style::default().fg(Color::Gray),
        )));
    }

    lines.push(Line::from(""));

    // Disk status
    lines.push(Line::from(vec![
        Span::styled("Exists on Disk: ", Style::default().fg(Color::Yellow)),
        Span::styled(
            if state.exists_on_disk { "Yes" } else { "No" },
            if state.exists_on_disk {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::Red)
            },
        ),
    ]));

    if state.is_binary {
        lines.push(Line::from(Span::styled(
            format!("{} Binary file", icon_renderer.render_warning()),
            Style::default().fg(Color::Magenta),
        )));
    }

    let paragraph = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1))
                .border_style(Style::default().fg(Color::Cyan))
                .title("Metadata"),
        )
        .style(Style::default().fg(Color::White))
        .wrap(Wrap { trim: false });

    f.render_widget(paragraph, area);
}

fn render_preview_column(
    f: &mut Frame,
    area: Rect,
    state: &mut FileInfoPopupState,
    image_font_size: Option<(u16, u16)>,
    image_state_map: &mut std::collections::HashMap<String, crate::ImagePreviewState>,
    vim_mode: bool,
    restoring: bool,
) {
    let prefix = version_prefix(state);
    let actions = preview_actions(state, vim_mode, restoring);
    let bottom = |width: u16| {
        crate::logic::formatting::join_fitting(&actions, " · ", (width as usize).saturating_sub(2))
    };
    // Check if this is an image with an image state
    if state.is_image {
        if let Some(image_state) = image_state_map.get(&state.image_key()) {
            match image_state {
                ImagePreviewState::Loading => {
                    // Show loading message
                    let paragraph = Paragraph::new("Loading image...")
                        .block(
                            Block::default()
                                .borders(Borders::ALL)
                                .padding(Padding::horizontal(1))
                                .border_style(Style::default().fg(Color::Cyan))
                                .title(format!("{prefix}Preview"))
                                .title_bottom(bottom(area.width)),
                        )
                        .style(Style::default().fg(Color::Yellow));
                    f.render_widget(paragraph, area);
                }
                ImagePreviewState::Ready { .. } => {
                    // Get mutable reference to protocol for rendering
                    if let Some(&mut ImagePreviewState::Ready {
                        ref mut protocol,
                        ref metadata,
                    }) = image_state_map.get_mut(&state.image_key())
                    {
                        // Create bordered block with dimensions in title
                        let title = if let Some((w, h)) = metadata.dimensions {
                            format!("{prefix}Preview (Image | {}x{})", w, h)
                        } else {
                            format!("{prefix}Preview (Image)")
                        };

                        let block = Block::default()
                            .borders(Borders::ALL)
                            .border_style(Style::default().fg(Color::Cyan))
                            .title(title)
                            .title_bottom(bottom(area.width));

                        // Render block first
                        f.render_widget(block, area);

                        // Render image with proper centering using font_size
                        let inner_area = area.inner(Margin {
                            horizontal: 1,
                            vertical: 1,
                        });

                        let render_rect = crate::logic::layout::fit_image_rect(
                            inner_area,
                            metadata.dimensions,
                            image_font_size,
                        );

                        // Adaptive filter for protocol's final resize
                        // Pre-downscale already handled most of the work, so we can use faster filters
                        let filter = if let Some((img_w, img_h)) = metadata.dimensions {
                            // Calculate if this is still a large downscale
                            let width_ratio = img_w as f32 / render_rect.width as f32;
                            let height_ratio = img_h as f32 / render_rect.height as f32;
                            let max_ratio = width_ratio.max(height_ratio);

                            if max_ratio > 3.0 {
                                // Still large downscale: use Triangle for speed
                                image::imageops::FilterType::Triangle
                            } else {
                                // Moderate/small: use Lanczos3 for quality
                                image::imageops::FilterType::Lanczos3
                            }
                        } else {
                            // No dimensions: use CatmullRom as balanced default
                            image::imageops::FilterType::CatmullRom
                        };

                        let image = ratatui_image::StatefulImage::new()
                            .resize(ratatui_image::Resize::Fit(Some(filter)));
                        f.render_stateful_widget(image, render_rect, protocol.as_mut());
                    }
                }
                ImagePreviewState::Failed { metadata } => {
                    // Show image &metadata as fallback
                    render_image_metadata(f, area, metadata, &prefix, &bottom(area.width));
                }
            }
        } else {
            // Image but no state yet - show loading
            let paragraph = Paragraph::new("Loading image...")
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .padding(Padding::horizontal(1))
                        .border_style(Style::default().fg(Color::Cyan))
                        .title(format!("{prefix}Preview"))
                        .title_bottom(bottom(area.width)),
                )
                .style(Style::default().fg(Color::Yellow));
            f.render_widget(paragraph, area);
        }
    } else {
        // Original text preview logic
        let art = state.art.filter(|_| state.file_content.is_ok());
        let is_ansi_art = art.is_some();
        let canvas_width: u16 = art.map_or(crate::logic::file::DEFAULT_ART_WIDTH, |a| a.width);

        // Art gets a box as wide as its canvas
        use ratatui::layout::{Constraint, Direction, Layout};

        let preview_area = if is_ansi_art {
            let fixed_width = canvas_width + PANE_CHROME;
            if area.width > fixed_width {
                // Center the container horizontally
                let horizontal_chunks = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Min(0),              // Left padding
                        Constraint::Length(fixed_width), // Fixed width for ANSI art
                        Constraint::Min(0),              // Right padding
                    ])
                    .split(area);
                horizontal_chunks[1]
            } else {
                // Terminal too narrow, use full width
                area
            }
        } else {
            // Not ANSI art - use full width
            area
        };

        let inner_width = preview_area.width.saturating_sub(PANE_CHROME);
        let archive = state
            .archive
            .as_ref()
            .filter(|_| state.file_content.is_ok());
        let view = crate::logic::file::rendered_view(state.view_path())
            .filter(|_| state.file_content.is_ok() && archive.is_none());
        let stale = state
            .rendered_rows
            .as_ref()
            .is_none_or(|r| r.width != inner_width || r.raw_view != state.raw_view);
        if stale {
            let rows = preview_rows(state, art, inner_width, canvas_width);
            state.rendered_rows = Some(crate::model::types::RenderedRows {
                width: inner_width,
                raw_view: state.raw_view,
                rows: std::sync::Arc::new(rows),
            });
        }
        let rows = state
            .rendered_rows
            .as_ref()
            .map(|r| r.rows.clone())
            .unwrap_or_default();
        let total_lines = rows.len();
        let viewport_height = area.height.saturating_sub(2) as usize; // -2 for borders
        let max_scroll = total_lines.saturating_sub(viewport_height);
        let clamped_scroll = (state.scroll_offset as usize).min(max_scroll) as u16;
        // Write the clamped value back to state to prevent offset drift
        state.scroll_offset = clamped_scroll;

        let gzip = state
            .gzip
            .as_ref()
            .filter(|_| state.file_content.is_ok())
            .map(|g| g.label());
        let source = |kind: String| match &gzip {
            Some(g) => format!("{g} · {kind}"),
            None => kind,
        };
        let kind = if shown_diff(state).is_some() {
            None
        } else if archive.is_some() {
            Some("Archive".to_string())
        } else {
            match (view, state.raw_view) {
                (Some(v), false) => Some(source(v.label().to_string())),
                (Some(_), true) => Some(source("Raw".to_string())),
                (None, _) => gzip.clone(),
            }
        };
        let too_large = matches!(state.diff, Some(crate::model::VersionDiff::TooLarge))
            && state
                .versions
                .as_ref()
                .is_some_and(|v| v.selected.is_some());
        let title = preview_title(
            state,
            &prefix,
            kind.as_deref(),
            too_large && shown_diff(state).is_none(),
            preview_area.width as usize,
        );

        // Spans patch over this base style, so the art's own colors still win
        let base_style = if is_ansi_art {
            Style::default()
                .fg(crate::logic::file::ANSI_ART_FG)
                .bg(crate::logic::file::ANSI_ART_BG)
        } else {
            Style::default()
        };
        let first = clamped_scroll as usize;
        let last = (first + viewport_height).min(total_lines);
        let visible = rows.get(first..last).unwrap_or_default().to_vec();
        let paragraph = Paragraph::new(ratatui::text::Text::from(visible))
            .style(base_style)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .padding(Padding::horizontal(1))
                    .border_style(Style::default().fg(Color::Cyan).bg(Color::Reset))
                    .title(title)
                    .title_bottom(bottom(preview_area.width)),
            );

        f.render_widget(paragraph, preview_area);

        // Render scrollbar if content is longer than viewport
        if total_lines > viewport_height {
            let mut scrollbar_state =
                ScrollbarState::new(max_scroll).position(clamped_scroll as usize);

            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(Some("↑"))
                .end_symbol(Some("↓"))
                .track_symbol(Some("│"))
                .thumb_symbol("█");

            f.render_stateful_widget(
                scrollbar,
                preview_area.inner(Margin {
                    horizontal: 0,
                    vertical: 1,
                }), // Keep scrollbar inside borders
                &mut scrollbar_state,
            );
        }
    }
}

fn render_image_metadata(
    f: &mut Frame,
    area: Rect,
    metadata: &crate::ImageMetadata,
    prefix: &str,
    bottom: &str,
) {
    let mut lines = vec![
        Line::from(Span::styled(
            "Image preview unavailable",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];

    // Format
    if let Some(format) = &metadata.format {
        lines.push(Line::from(vec![
            Span::styled("Format: ", Style::default().fg(Color::Cyan)),
            Span::raw(format),
        ]));
    }

    // Dimensions
    if let Some((width, height)) = metadata.dimensions {
        lines.push(Line::from(vec![
            Span::styled("Dimensions: ", Style::default().fg(Color::Cyan)),
            Span::raw(format!("{}x{}", width, height)),
        ]));
    }

    // File size
    if metadata.file_size > 0 {
        lines.push(Line::from(vec![
            Span::styled("File Size: ", Style::default().fg(Color::Cyan)),
            Span::raw(utils::format_bytes(metadata.file_size)),
        ]));
    }

    let paragraph = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1))
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!("{prefix}Preview (Metadata Only)"))
                .title_bottom(bottom.to_string()),
        )
        .style(Style::default().fg(Color::White));

    f.render_widget(paragraph, area);
}

/// Render the setup help dialog (shown when no cache and connection fails)
pub fn render_setup_help(f: &mut Frame, error_message: &str, config_path: &str) {
    let lines = vec![
        Line::from(Span::styled(
            "Cannot connect to Syncthing API",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!("Error: {}", error_message),
            Style::default().fg(Color::Red),
        )),
        Line::from(""),
        Line::from("Please check:"),
        Line::from("  • Is Syncthing running?"),
        Line::from("  • Is the API URL correct?"),
        Line::from("  • Is the API key valid?"),
        Line::from(""),
        Line::from(vec![
            Span::styled("Config: ", Style::default().fg(Color::Cyan)),
            Span::raw(config_path),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("[r] ", Style::default().fg(Color::Green)),
            Span::raw("Retry    "),
            Span::styled("[c] ", Style::default().fg(Color::Green)),
            Span::raw("Copy config path    "),
            Span::styled("[q] ", Style::default().fg(Color::Green)),
            Span::raw("Quit"),
        ]),
    ];

    // Center the dialog
    let area = f.area();
    let prompt_width = 70;
    let prompt_height = 18;
    let prompt_area = Rect {
        x: (area.width.saturating_sub(prompt_width)) / 2,
        y: (area.height.saturating_sub(prompt_height)) / 2,
        width: prompt_width,
        height: prompt_height,
    };

    let paragraph = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Connection Failed - Setup Help")
                .border_style(Style::default().fg(Color::Red)),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(Wrap { trim: false });

    f.render_widget(ratatui::widgets::Clear, prompt_area);
    f.render_widget(paragraph, prompt_area);
}

/// Render the confirmation for restoring a saved version
pub fn render_restore_confirmation(
    f: &mut Frame,
    name: &str,
    saved: &str,
    deleted: bool,
    receive_only: bool,
) {
    use ratatui::widgets::Clear;

    let mut text = vec![Line::from(if deleted {
        format!("Restore {name} from {saved}?")
    } else {
        format!("Restore {name} to the version from {saved}?")
    })];
    text.push(Line::from(""));
    if !deleted {
        text.push(Line::from("The current file is kept as a version."));
    }
    if receive_only {
        text.push(Line::from(
            "Receive Only: other devices won't get this file.",
        ));
    }
    text.push(Line::from(""));
    text.push(Line::from("y: restore \u{b7} n/Esc: cancel"));

    let area = f.area();
    let width = 88.min(area.width);
    let inner = width.saturating_sub(2).max(1) as usize;
    let rows: usize = text.iter().map(|l| l.width().div_ceil(inner).max(1)).sum();
    let dialog_area = centered_rect(area, width, (rows as u16 + 2).min(area.height));

    let paragraph = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title("Restore version"),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(ratatui::widgets::Wrap { trim: false });

    f.render_widget(Clear, dialog_area);
    f.render_widget(paragraph, dialog_area);
}

/// Render the confirmation for restoring every deleted file below a folder row
pub fn render_undelete_confirmation(f: &mut Frame, dir: &str, count: usize, receive_only: bool) {
    use ratatui::widgets::Clear;

    let mut text = vec![Line::from(format!(
        "Restore {} in {dir} from their newest versions?",
        crate::logic::versions::files(count)
    ))];
    if receive_only {
        text.push(Line::from(""));
        text.push(Line::from(
            "Receive Only: other devices won't get these files.",
        ));
    }
    text.push(Line::from(""));
    text.push(Line::from("y: restore \u{b7} n/Esc: cancel"));

    let area = f.area();
    let width = 88.min(area.width);
    let inner = width.saturating_sub(2).max(1) as usize;
    let rows: usize = text.iter().map(|l| l.width().div_ceil(inner).max(1)).sum();
    let dialog_area = centered_rect(area, width, (rows as u16 + 2).min(area.height));

    let paragraph = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title("Restore folder"),
        )
        .style(Style::default().fg(Color::White).bg(Color::Black))
        .wrap(ratatui::widgets::Wrap { trim: false });

    f.render_widget(Clear, dialog_area);
    f.render_widget(paragraph, dialog_area);
}

/// Render the rescan confirmation dialog
pub fn render_rescan_confirmation(f: &mut Frame, folder_label: &str) {
    use ratatui::widgets::Clear;

    let text = vec![
        Line::from(format!("Rescan folder \"{}\"?", folder_label)),
        Line::from(""),
        Line::from("(y) Rescan - Ask Syncthing to scan for changes"),
        Line::from("(f) Force Refresh - Clear cache + rescan"),
        Line::from("(n) Cancel"),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Rescan Folder ");

    let paragraph = Paragraph::new(text).block(block);

    // Center the dialog
    let area = f.area();
    let dialog_width = 52;
    let dialog_height = 9;
    let dialog_area = centered_rect(area, dialog_width, dialog_height);

    f.render_widget(Clear, dialog_area);
    f.render_widget(paragraph, dialog_area);
}

const SCROLL_KEY_GROUPS: [&str; 5] = ["↑↓/j/k", "^d/^u", "^f/^b", "gg/G", "PgUp/PgDn"];

/// The text preview's top title: the view and as many scroll-key groups as fit `pane_width`.
fn preview_title(
    state: &FileInfoPopupState,
    prefix: &str,
    kind: Option<&str>,
    too_large: bool,
    pane_width: usize,
) -> String {
    use unicode_width::UnicodeWidthStr;
    let name = if shown_diff(state).is_some() {
        if state.versions.as_ref().is_some_and(|v| v.has_current) {
            "Diff to current"
        } else {
            "Diff to newest version"
        }
    } else {
        "Preview"
    };
    let suffix = if too_large {
        " · too large to diff"
    } else {
        ""
    };
    let room = pane_width.saturating_sub(2);
    // A kind that doesn't fit would be cut off mid-word by the border
    let plain = format!("{prefix}{name}{suffix}");
    if kind.is_some_and(|k| format!("{prefix}{name} ({k}){suffix}").width() > room)
        || format!("{prefix}{name} (){suffix}").width() > room
    {
        return plain;
    }
    let kind_part = kind.map(|k| format!("{k} | ")).unwrap_or_default();
    let fixed = format!("{prefix}{name} ({kind_part}){suffix}").width();
    let groups: Vec<String> = SCROLL_KEY_GROUPS.iter().map(|g| g.to_string()).collect();
    let scroll = crate::logic::formatting::join_fitting(&groups, ", ", room.saturating_sub(fixed));
    let parts = match (kind, scroll.is_empty()) {
        (Some(k), false) => format!("{k} | {scroll}"),
        (Some(k), true) => k.to_string(),
        (None, false) => scroll,
        (None, true) => String::new(),
    };
    if parts.is_empty() {
        format!("{prefix}{name}{suffix}")
    } else {
        format!("{prefix}{name} ({parts}){suffix}")
    }
}

/// The keys that act on the previewed file now, in the order the bottom border lists them.
fn preview_actions(state: &FileInfoPopupState, vim_mode: bool, restoring: bool) -> Vec<String> {
    let mut actions = Vec::new();
    if let Some(versions) = &state.versions
        && versions.entries.len() + usize::from(versions.has_current) >= 2
    {
        actions.push("[/]: newer/older".to_string());
    }
    if shown_diff(state).is_some() {
        actions.push("d: contents".to_string());
    } else if offers_diff(state) {
        actions.push("d: diff".to_string());
    }
    if !state.is_image
        && state.file_content.is_ok()
        && state.archive.is_none()
        && shown_diff(state).is_none()
        && let Some(view) = crate::logic::file::rendered_view(state.view_path())
    {
        actions.push(if state.raw_view {
            format!("r: {}", view.rendered_word())
        } else {
            "r: raw".to_string()
        });
    }
    if !restoring
        && state
            .versions
            .as_ref()
            .is_some_and(|v| v.selected.is_some())
    {
        actions.push("u: restore".to_string());
    }
    if state
        .versions
        .as_ref()
        .is_none_or(|v| v.has_current && v.selected.is_none())
    {
        actions.push("o: open".to_string());
    }
    actions.push(
        if vim_mode {
            "J/K: next/prev file"
        } else {
            "Shift+↑↓: next/prev file"
        }
        .to_string(),
    );
    actions
}

/// The diff rows drawn in place of the contents: a version is selected, `d` has not switched
/// to the contents and the diff is text.
fn shown_diff(state: &FileInfoPopupState) -> Option<&[crate::logic::diff::DiffRow]> {
    let selected = state.versions.as_ref()?.selected.is_some();
    match &state.diff {
        Some(crate::model::VersionDiff::Rows(rows)) if selected && state.show_diff => Some(rows),
        _ => None,
    }
}

/// The contents are shown and `d` can switch to a diff.
fn offers_diff(state: &FileInfoPopupState) -> bool {
    let selected = state
        .versions
        .as_ref()
        .is_some_and(|v| v.selected.is_some());
    selected && !state.show_diff && matches!(state.diff, Some(crate::model::VersionDiff::Rows(_)))
}

/// The text preview's screen rows: the file parsed or formatted, then word-wrapped to
/// `inner_width` unless it is art or a table, whose rows are cut off at the pane edge.
fn preview_rows(
    state: &FileInfoPopupState,
    art: Option<crate::logic::file::ArtStyle>,
    inner_width: u16,
    canvas_width: u16,
) -> Vec<ratatui::text::Line<'static>> {
    if let Some(rows) = shown_diff(state) {
        if rows.is_empty() {
            let target = if state.versions.as_ref().is_some_and(|v| v.has_current) {
                "the current file"
            } else {
                "the newest version"
            };
            return vec![ratatui::text::Line::from(format!(
                "No differences from {target}"
            ))];
        }
        return crate::logic::diff::screen_rows(rows, inner_width);
    }
    let error_text;
    let content_str: &str = match &state.file_content {
        Ok(text) => text,
        Err(msg) => {
            error_text = format!("Error: {}", msg);
            &error_text
        }
    };
    let archive = state
        .archive
        .as_ref()
        .filter(|_| state.file_content.is_ok());
    let view = crate::logic::file::rendered_view(state.view_path())
        .filter(|_| state.file_content.is_ok() && archive.is_none());
    let parsed_text = if let Err(msg) = &state.file_content {
        // Plain text so the paragraph word-wraps it
        ratatui::text::Text::from(preview_message_text(msg))
    } else if let Some(listing) = archive {
        crate::logic::archive::listing_text(listing)
    } else if let (Some(view), false) = (view, state.raw_view) {
        crate::logic::formatted::render(view, content_str, inner_width)
    } else {
        crate::logic::file::parse_ansi_to_text(content_str, canvas_width)
    };

    // Art and tables are not wrapped, so each parsed row is one screen row
    let wrap = art.is_none()
        && view.is_none_or(|v| {
            state.raw_view
                || state.file_content.is_err()
                || crate::logic::formatted::wraps(v, content_str)
        });
    if wrap {
        return crate::logic::preview_rows::wrap_rows(&parsed_text, inner_width);
    }
    let text_style = parsed_text.style;
    parsed_text
        .lines
        .into_iter()
        .map(|mut line| {
            line.style = text_style.patch(line.style);
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn art_style(width: u16) -> crate::logic::file::ArtStyle {
        crate::logic::file::ArtStyle { width }
    }

    fn popup(path: &str, content: &str, raw_view: bool) -> FileInfoPopupState {
        FileInfoPopupState {
            folder_id: "f".to_string(),
            file_path: path.to_string(),
            browse_item: crate::api::BrowseItem {
                name: path.to_string(),
                item_type: "FILE_INFO_TYPE_FILE".to_string(),
                mod_time: String::new(),
                size: 0,
            },
            file_details: None,
            file_content: Ok(content.to_string()),
            exists_on_disk: true,
            is_binary: false,
            is_image: false,
            art: None,
            archive: None,
            gzip: None,
            rendered_rows: None,
            scroll_offset: 0,
            raw_view,
            versions: None,
            diff: None,
            show_diff: true,
        }
    }

    fn render_rows(state: &mut FileInfoPopupState, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut images = std::collections::HashMap::new();
        terminal
            .draw(|f| render_preview_column(f, f.area(), state, None, &mut images, false, false))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    // ========================================
    // ARCHIVE PREVIEW
    // ========================================

    fn listing() -> crate::logic::archive::ArchiveListing {
        use crate::logic::archive::*;
        ArchiveListing {
            kind: ArchiveKind::TarGz,
            total_files: 1,
            total_size: 12,
            packed_size: None,
            stopped_early: None,
            entries: vec![ArchiveEntry {
                path: "notes.txt".into(),
                size: 12,
                modified: Some("2026-10-02 12:01".into()),
                is_dir: false,
            }],
        }
    }

    // ========================================
    // RENDERED ROW CACHE
    // ========================================

    fn numbered_lines(n: usize) -> String {
        (0..n).map(|i| format!("line {i}\n")).collect()
    }

    fn cached_rows(
        state: &FileInfoPopupState,
    ) -> std::sync::Arc<Vec<ratatui::text::Line<'static>>> {
        state
            .rendered_rows
            .as_ref()
            .expect("rows cached after a draw")
            .rows
            .clone()
    }

    #[test]
    fn test_rows_are_built_once_across_frames() {
        let mut state = popup("notes.txt", &numbered_lines(200), false);
        render_rows(&mut state, 60, 12);
        let first = cached_rows(&state);
        state.scroll_offset = 40;
        render_rows(&mut state, 60, 12);
        assert!(std::sync::Arc::ptr_eq(&first, &cached_rows(&state)));
    }

    #[test]
    fn test_rows_rebuild_for_raw_toggle_and_width() {
        let mut state = popup("data.json", r#"{"a":1}"#, false);
        render_rows(&mut state, 60, 12);
        let formatted = cached_rows(&state);
        state.raw_view = true;
        render_rows(&mut state, 60, 12);
        let raw = cached_rows(&state);
        assert!(!std::sync::Arc::ptr_eq(&formatted, &raw));
        render_rows(&mut state, 50, 12);
        assert!(!std::sync::Arc::ptr_eq(&raw, &cached_rows(&state)));
    }

    #[test]
    fn test_scrolled_preview_shows_rows_at_offset() {
        let mut state = popup("notes.txt", &numbered_lines(200), false);
        state.scroll_offset = 150;
        let rows = render_rows(&mut state, 60, 12);
        assert!(rows[1].contains("line 150"), "{:#?}", rows);
        assert!(rows[10].contains("line 159"), "{:#?}", rows);
    }

    #[test]
    fn test_scroll_clamps_to_last_screen() {
        let mut state = popup("notes.txt", &numbered_lines(200), false);
        state.scroll_offset = u16::MAX;
        let rows = render_rows(&mut state, 60, 12);
        assert_eq!(state.scroll_offset, 190);
        assert!(rows[10].contains("line 199"), "{:#?}", rows);
    }

    #[test]
    fn test_long_line_scrolls_by_wrapped_row() {
        let words: String = (0..300).map(|i| format!("w{i:03} ")).collect();
        let mut state = popup("notes.txt", &words, false);
        state.scroll_offset = 5;
        let rows = render_rows(&mut state, 44, 6);
        // 40 columns: eight 5-column words per row, so row 5 starts at word 40.
        assert!(
            rows[1]
                .trim_start_matches('│')
                .trim_start()
                .starts_with("w040"),
            "{:#?}",
            rows
        );
    }

    // ========================================
    // GZIP PREVIEW
    // ========================================

    fn gzipped(path: &str, content: &str, truncated: bool, incomplete: bool) -> FileInfoPopupState {
        let mut state = popup(path, content, false);
        state.gzip = Some(crate::logic::gzip::GzipNote {
            inner_name: crate::logic::gzip::inner_name(path).to_string(),
            truncated,
            incomplete,
        });
        state
    }

    #[test]
    fn test_gzip_json_preview_is_formatted() {
        let mut state = gzipped("config.json.gz", r#"{"a":1}"#, false, false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (gzip · JSON |"), "{}", rows[0]);
        assert!(rows[7].contains("r: raw"), "{}", rows[7]);
        assert!(rows.iter().any(|r| r.contains(r#""a": 1"#)), "{:#?}", rows);
    }

    #[test]
    fn test_gzip_raw_view_title() {
        let mut state = gzipped("config.json.gz", r#"{"a":1}"#, false, false);
        state.raw_view = true;
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (gzip · Raw |"), "{}", rows[0]);
        assert!(rows[7].contains("r: formatted"), "{}", rows[7]);
    }

    #[test]
    fn test_gzip_text_preview_title() {
        let mut state = gzipped("syslog.1.gz", "boot ok", false, false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (gzip | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[1].contains("boot ok"), "{:#?}", rows);
    }

    #[test]
    fn test_gzip_title_marks_truncated_and_incomplete() {
        let mut state = gzipped("syslog.1.gz", "boot ok", true, true);
        let rows = render_rows(&mut state, 140, 8);
        assert!(
            rows[0].contains("Preview (gzip, first 20 MB, incomplete |"),
            "{}",
            rows[0]
        );
    }

    #[test]
    fn test_archive_preview_shows_listing() {
        let mut state = popup("snap.tar.gz", "", false);
        state.archive = Some(listing());
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (Archive | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[1].contains("tar.gz · 1 file · 12 B"), "{:#?}", rows);
        assert!(
            rows[3].contains("2026-10-02 12:01") && rows[3].contains("notes.txt"),
            "{:#?}",
            rows
        );
    }

    #[test]
    fn test_archive_named_like_a_rendered_format_shows_listing() {
        let mut state = popup("data.csv", "", false);
        let mut long = listing();
        long.entries[0].path = format!("{}END", "d/".repeat(30));
        state.archive = Some(long);
        let rows = render_rows(&mut state, 50, 12);
        assert!(rows[0].contains("Preview (Archive | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[1].contains("tar.gz · 1 file · 12 B"), "{:#?}", rows);
        assert!(rows.iter().any(|r| r.contains("END")), "{:#?}", rows);
    }

    #[test]
    fn test_archive_error_shows_message() {
        let mut state = popup("bad.zip", "", false);
        state.file_content = Err("Couldn't read archive: invalid Zip archive".into());
        state.archive = None;
        let rows = render_rows(&mut state, 120, 8);
        assert!(
            rows.iter().any(|r| r.contains("Couldn't read archive")),
            "{:#?}",
            rows
        );
    }

    // ========================================
    // TEXT PREVIEW
    // ========================================

    #[test]
    fn test_markdown_preview_renders_markup() {
        let mut state = popup("README.md", "*em* text", false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[1].contains("em text"), "{:?}", rows[1]);
        assert!(!rows[1].contains("*em*"));
    }

    #[test]
    fn test_markdown_preview_raw_view_shows_source() {
        let mut state = popup("README.md", "*em* text", true);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[1].contains("*em* text"), "{:?}", rows[1]);
    }

    #[test]
    fn test_markdown_preview_bottom_border_names_raw_toggle() {
        let mut rendered = popup("README.md", "text", false);
        let rows = render_rows(&mut rendered, 120, 8);
        assert!(rows[7].contains("r: raw"), "{}", rows[7]);
        assert!(!rows[0].contains("r: "), "{}", rows[0]);
        let mut raw = popup("README.md", "text", true);
        let rows = render_rows(&mut raw, 120, 8);
        assert!(rows[7].contains("r: rendered"), "{}", rows[7]);
        assert!(rows[0].contains("Preview (Raw |"), "{}", rows[0]);
    }

    #[test]
    fn test_plain_preview_has_no_raw_toggle() {
        let mut state = popup("notes.txt", "text", false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(!rows[0].contains("r: "), "{}", rows[0]);
        assert!(!rows[7].contains("r: "), "{}", rows[7]);
        assert!(
            rows[0].contains("Preview (↑↓/j/k, ^d/^u, ^f/^b, gg/G, PgUp/PgDn)"),
            "{}",
            rows[0]
        );
    }

    #[test]
    fn test_preview_scroll_limit_counts_wrapped_lines() {
        let content = format!("{}END", "word ".repeat(400));
        let mut state = popup("notes.txt", &content, false);
        state.scroll_offset = u16::MAX;
        let rows = render_rows(&mut state, 40, 10);
        assert!(
            rows.iter().any(|r| r.contains("END")),
            "scrolling to the bottom must reach the last wrapped line: {:?}",
            rows
        );
    }

    // ========================================
    // FILE STEPPING HINT
    // ========================================

    fn render_popup_rows(
        state: &mut FileInfoPopupState,
        vim_mode: bool,
        width: u16,
        height: u16,
    ) -> Vec<String> {
        render_popup_rows_with(state, PreviewStatus::default(), vim_mode, width, height)
    }

    fn render_popup_rows_with(
        state: &mut FileInfoPopupState,
        status: PreviewStatus,
        vim_mode: bool,
        width: u16,
        height: u16,
    ) -> Vec<String> {
        use crate::ui::icons::{IconMode, IconTheme};
        let icons = IconRenderer::new(IconMode::Emoji, IconTheme::default());
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut images = std::collections::HashMap::new();
        terminal
            .draw(|f| {
                render_file_info(
                    f,
                    state,
                    &[],
                    None,
                    &icons,
                    None,
                    &mut images,
                    vim_mode,
                    status,
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    fn shows(rows: &[String], text: &str) -> bool {
        rows.iter().any(|r| r.contains(text))
    }

    #[test]
    fn test_file_info_names_shift_arrows_without_vim_mode() {
        let mut text = popup("notes.txt", "text", false);
        let rows = render_popup_rows(&mut text, false, 120, 30);
        assert!(
            shows(&rows, "o: open · Shift+↑↓: next/prev file"),
            "{:?}",
            rows
        );
        assert!(!shows(&rows, "J/K"));

        let mut image = popup("cat.jpg", "", false);
        image.is_image = true;
        let rows = render_popup_rows(&mut image, false, 120, 30);
        assert!(
            shows(&rows, "o: open · Shift+↑↓: next/prev file"),
            "{:?}",
            rows
        );
    }

    #[test]
    fn test_file_info_names_jk_in_vim_mode() {
        let mut text = popup("notes.txt", "text", false);
        let rows = render_popup_rows(&mut text, true, 120, 30);
        assert!(shows(&rows, "o: open · J/K: next/prev file"), "{:?}", rows);
    }

    // ========================================
    // MODIFIED BY
    // ========================================

    #[test]
    fn test_modified_by_short_id_shows_device_name() {
        use crate::ui::icons::{IconMode, IconTheme};
        let mut state = popup("notes.txt", "text", false);
        state.file_details = Some(crate::api::FileDetails {
            local: Some(
                serde_json::from_value(serde_json::json!({"modifiedBy": "3QFSJG3"})).unwrap(),
            ),
            global: None,
            availability: vec![],
        });
        let devices = vec![crate::api::Device {
            id: "3QFSJG3-7K2LR5B-DRDC4JV-OTJNFIQ-3BJ7XBI-ZUIIZXR-WGBITZK-2DLWAQJ".to_string(),
            name: "nas".to_string(),
        }];
        let icons = IconRenderer::new(IconMode::Emoji, IconTheme::default());
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut images = std::collections::HashMap::new();
        terminal
            .draw(|f| {
                render_file_info(
                    f,
                    &mut state,
                    &devices,
                    None,
                    &icons,
                    None,
                    &mut images,
                    false,
                    PreviewStatus::default(),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        assert!(shows(&rows, "Modified By: nas"), "{:?}", rows);
    }

    // ========================================
    // FOLDER GROUP MENU
    // ========================================

    #[test]
    fn test_group_menu_renders_title_options_and_current() {
        use crate::model::types::{FolderGroupMenuState, GroupMenuOption as O};
        let menu = FolderGroupMenuState {
            folder_id: "projects".to_string(),
            folder_label: "Projects".to_string(),
            current_group: "Work".to_string(),
            options: vec![
                O::Group("Personal".into()),
                O::Group("Work".into()),
                O::NoGroup,
                O::NewGroup,
            ],
            selected_index: 1,
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|f| render_folder_group_menu(f, &menu))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        for text in [
            "Folder group: Projects",
            "Work  (current)",
            "No group",
            "New group…",
        ] {
            assert!(shows(&rows, text), "{:?} missing in {:?}", text, rows);
        }
    }

    // ========================================
    // PREVIEW MESSAGES
    // ========================================

    fn message_rows(message: &str) -> Vec<String> {
        let mut state = popup("manuals/router-setup.txt", "", false);
        state.file_content = Err(message.to_string());
        render_rows(&mut state, 60, 12)
            .into_iter()
            .map(|r| {
                r.trim_matches(|c: char| c == '│' || c.is_whitespace())
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn test_locally_deleted_message_is_word_wrapped_without_error_prefix() {
        let message = crate::logic::sync_states::locally_deleted_message();
        let rows = message_rows(message);
        assert!(!rows.iter().any(|r| r.contains("Error:")), "{:#?}", rows);
        let body: Vec<&str> = rows[1..]
            .iter()
            .map(String::as_str)
            .filter(|r| !r.is_empty() && !r.starts_with('└'))
            .collect();
        assert_eq!(body.join(" "), message.replace('\n', " "), "{:#?}", rows);
    }

    #[test]
    fn test_other_preview_errors_keep_prefix() {
        let rows = message_rows("File not found on disk");
        assert!(
            rows.iter()
                .any(|r| r.contains("Error: File not found on disk")),
            "{:#?}",
            rows
        );
    }

    // ========================================
    // PADDING
    // ========================================

    #[test]
    fn test_preview_text_is_padded_one_column_from_each_border() {
        // 20 columns: 2 borders + 2 padding leave 16 for text
        let mut state = popup("notes.txt", "abcdefghijklmnopq", false);
        let rows = render_rows(&mut state, 20, 6);
        assert_eq!(rows[1], "│ abcdefghijklmnop │", "{:#?}", rows);
        assert!(rows[2].starts_with("│ q"), "{:#?}", rows);
    }

    #[test]
    fn test_metadata_is_padded_one_column_from_the_border() {
        let mut state = popup("notes.txt", "text", false);
        let icons = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut images = std::collections::HashMap::new();
        terminal
            .draw(|f| {
                render_file_info(
                    f,
                    &mut state,
                    &[],
                    None,
                    &icons,
                    None,
                    &mut images,
                    false,
                    PreviewStatus::default(),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        assert!(
            rows.iter().any(|r| r.contains("│ Name: notes.txt")),
            "{:#?}",
            rows
        );
    }

    fn render_cell_style(state: &mut FileInfoPopupState, x: u16, y: u16) -> Style {
        let mut terminal = Terminal::new(TestBackend::new(40, 6)).unwrap();
        let mut images = std::collections::HashMap::new();
        terminal
            .draw(|f| render_preview_column(f, f.area(), state, None, &mut images, false, false))
            .unwrap();
        terminal.backend().buffer()[(x, y)].style()
    }

    #[test]
    fn test_ansi_art_defaults_to_light_grey_on_black() {
        use crate::logic::file::{ANSI_ART_BG, ANSI_ART_FG};
        let mut state = popup("art.ans", "plain\x1b[31mred", false);
        state.art = Some(art_style(80));
        let text_cell = render_cell_style(&mut state, 2, 1);
        assert_eq!(text_cell.fg, Some(ANSI_ART_FG));
        assert_eq!(text_cell.bg, Some(ANSI_ART_BG));
        let empty_cell = render_cell_style(&mut state, 20, 3);
        assert_eq!(empty_cell.bg, Some(ANSI_ART_BG));
    }

    #[test]
    fn test_ansi_art_border_keeps_terminal_background() {
        let mut state = popup("art.ans", "plain", false);
        state.art = Some(art_style(80));
        for (x, y) in [(0, 0), (0, 2), (39, 2), (20, 5), (3, 0)] {
            let cell = render_cell_style(&mut state, x, y);
            assert_eq!(cell.bg, Some(Color::Reset), "cell ({}, {})", x, y);
        }
    }

    #[test]
    fn test_ansi_art_keeps_its_own_colors() {
        let mut state = popup("art.ans", "\x1b[31mred", false);
        state.art = Some(art_style(80));
        let cell = render_cell_style(&mut state, 2, 1);
        assert_eq!(cell.fg, Some(crate::logic::file::cga_color(1)));
    }

    #[test]
    fn test_art_style_decides_art_rendering() {
        use crate::logic::file::ANSI_ART_BG;
        let mut named_ans = popup("art.ans", "plain", false);
        assert_ne!(
            render_cell_style(&mut named_ans, 2, 1).bg,
            Some(ANSI_ART_BG)
        );
        let mut nfo_text = popup("notes.txt", "plain", false);
        nfo_text.art = Some(art_style(80));
        assert_eq!(render_cell_style(&mut nfo_text, 2, 1).bg, Some(ANSI_ART_BG));
    }

    #[test]
    fn test_error_text_is_never_drawn_as_art() {
        use crate::logic::file::ANSI_ART_BG;
        let mut state = popup("art.ans", "", false);
        state.file_content = Err("File not found on disk".to_string());
        state.art = Some(art_style(80));
        assert_ne!(render_cell_style(&mut state, 2, 1).bg, Some(ANSI_ART_BG));
    }

    #[test]
    fn test_plain_text_preview_keeps_terminal_colors() {
        let mut state = popup("notes.txt", "plain", false);
        let cell = render_cell_style(&mut state, 2, 1);
        assert_eq!(cell.fg, Some(Color::Reset));
        assert_eq!(cell.bg, Some(Color::Reset));
    }

    #[test]
    fn test_preview_hint_mentions_open() {
        let mut state = popup("notes.txt", "text", false);
        let icons = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        for vim_mode in [false, true] {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            let mut images = std::collections::HashMap::new();
            terminal
                .draw(|f| {
                    render_file_info(
                        f,
                        &mut state,
                        &[],
                        None,
                        &icons,
                        None,
                        &mut images,
                        vim_mode,
                        PreviewStatus::default(),
                    )
                })
                .unwrap();
            let buf = terminal.backend().buffer().clone();
            let screen: String = (0..buf.area.height)
                .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
                .map(|(x, y)| buf[(x, y)].symbol().to_string())
                .collect();
            assert!(
                screen.contains("o: open"),
                "vim_mode {}: {}",
                vim_mode,
                screen
            );
        }
    }

    #[test]
    fn test_art_rows_are_cut_off_not_wrapped() {
        let line1 = format!("A{}", "a".repeat(60));
        let line2 = format!("B{}", "b".repeat(60));
        let mut state = popup("art.nfo", &format!("{}\n{}", line1, line2), false);
        state.art = Some(art_style(80));
        let rows = render_rows(&mut state, 40, 8); // inner width 36
        assert!(
            rows[1].starts_with(&format!("│ A{}", "a".repeat(35))),
            "{:#?}",
            rows
        );
        assert!(rows[2].starts_with("│ B"), "{:#?}", rows);
    }

    #[test]
    fn test_art_scroll_counts_rows() {
        let text = (0..3)
            .map(|i| format!("{}{}", i, "z".repeat(99)))
            .collect::<Vec<_>>()
            .join("\n");
        let mut state = popup("art.nfo", &text, false);
        state.art = Some(art_style(100));
        let rows = render_rows(&mut state, 40, 8); // 6 visible rows, 3 art rows
        assert!(
            !rows[1..rows.len() - 1].iter().any(|r| r.contains('↓')),
            "no scrollbar: {:#?}",
            rows
        );
    }

    #[test]
    fn test_art_box_uses_canvas_width() {
        let mut state = popup("wide.ans", "x", false);
        state.art = Some(art_style(132));
        let rows = render_rows(&mut state, 200, 6);
        let top: Vec<char> = rows[0].chars().collect();
        let left = top.iter().position(|c| *c == '┌').unwrap();
        let right = top.iter().position(|c| *c == '┐').unwrap();
        assert_eq!(right - left + 1, 132 + 4);
    }

    #[test]
    fn test_plain_text_still_wraps() {
        let mut state = popup("notes.txt", &"w".repeat(50), false);
        let rows = render_rows(&mut state, 40, 8);
        assert!(rows[2].starts_with("│ w"), "{:#?}", rows);
    }

    #[test]
    fn test_json_preview_is_formatted_with_title() {
        let mut state = popup("config.json", r#"{"a":1}"#, false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (JSON | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[7].contains("r: raw"), "{}", rows[7]);
        assert!(rows[2].contains("\"a\": 1"), "{:#?}", rows);
    }

    #[test]
    fn test_json_raw_view_shows_source() {
        let mut state = popup("config.json", r#"{"a":1}"#, true);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (Raw | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[7].contains("r: formatted"), "{}", rows[7]);
        assert!(rows[1].contains(r#"{"a":1}"#), "{:#?}", rows);
    }

    #[test]
    fn test_csv_preview_is_a_table() {
        let mut state = popup("people.csv", "name,age\nAda,36\n", false);
        let rows = render_rows(&mut state, 120, 8);
        assert!(rows[0].contains("Preview (CSV | ↑↓/j/k"), "{}", rows[0]);
        assert!(rows[7].contains("r: raw"), "{}", rows[7]);
        assert!(rows[1].contains("name │ age"), "{:#?}", rows);
    }

    #[test]
    fn test_wide_csv_is_cut_off_not_wrapped() {
        let header = (0..20).map(|i| format!("col{:02}", i)).collect::<Vec<_>>();
        let row = (0..20).map(|i| format!("v{:02}", i)).collect::<Vec<_>>();
        let csv = format!(
            "{}\n{}\n{}\n",
            header.join(","),
            row.join(","),
            row.join(",")
        );
        let mut state = popup("wide.csv", &csv, false);
        let rows = render_rows(&mut state, 60, 10);
        assert!(rows[1].contains("co"), "{:#?}", rows);
        assert!(rows[2].starts_with("│ ─"), "{:#?}", rows);
        assert!(rows[3].contains('v'), "{:#?}", rows);
        assert!(rows[4].contains('v'), "{:#?}", rows);
        assert!(
            rows[5].trim_matches(|c| c == '│' || c == ' ').is_empty(),
            "{:#?}",
            rows
        );
    }

    #[test]
    fn test_error_content_has_plain_title() {
        let mut state = popup("a.json", "", false);
        state.file_content = Err("missing".to_string());
        let rows = render_rows(&mut state, 120, 8);
        assert!(!rows[0].contains("r: "), "{}", rows[0]);
        assert!(!rows[7].contains("r: "), "{}", rows[7]);
    }

    // ========================================
    // VERSION LIST
    // ========================================

    fn version(day: u32, size: u64) -> crate::api::FileVersion {
        let time = format!("2026-11-{day:02}T09:12:00+00:00");
        crate::api::FileVersion {
            version_time: time.clone(),
            mod_time: time,
            size,
        }
    }

    fn with_versions(n: usize, selected: Option<usize>, trash_can: bool) -> FileInfoPopupState {
        let mut state = popup("a.txt", "hello", false);
        state.versions = Some(crate::model::types::PreviewVersions {
            entries: (0..n)
                .map(|i| version(28 - (i as u32 % 28), i as u64))
                .collect(),
            has_current: true,
            selected,
            location: crate::logic::versioning::VersionsLocation {
                container: "/c".to_string(),
                host: None,
            },
            trash_can,
        });
        state
    }

    fn listed(raw: &str) -> String {
        crate::logic::versions::list_time(raw, &jiff::ZonedDateTime::now())
    }

    #[test]
    fn test_versions_block_lists_current_and_versions() {
        let mut state = with_versions(2, Some(0), false);
        let text = render_popup_rows(&mut state, false, 120, 40).join("\n");
        assert!(text.contains("Versions (2)"));
        assert!(text.contains("Current"));
        assert!(text.contains("[/]: newer/older"));
        let first = listed(&state.versions.as_ref().unwrap().entries[0].version_time);
        assert!(text.contains(&format!("▸ {first}")), "{text}");
    }

    #[test]
    fn test_versions_block_current_row_shows_size() {
        let mut state = with_versions(2, Some(0), false);
        state.browse_item.size = 2150;
        let text = render_popup_rows(&mut state, false, 120, 40).join("\n");
        let expected = format!("  {:<16}{:>8}", "Current", "2.10 KB");
        assert!(text.contains(&expected), "{text}");
    }

    #[test]
    fn test_loading_sync_details_while_a_refetch_waits() {
        let loading = PreviewStatus {
            loading_details: true,
            restoring: false,
        };
        let mut state = popup("a.txt", "hello", false);
        let shown = render_popup_rows_with(&mut state, loading, false, 120, 40);
        assert!(shows(&shown, "Loading sync details…"), "{shown:?}");
        assert!(!shows(&shown, "API details not available"), "{shown:?}");
        let shown = render_popup_rows(&mut state, false, 120, 40);
        assert!(shows(&shown, "API details not available"), "{shown:?}");
        assert!(!shows(&shown, "Loading sync details…"), "{shown:?}");
    }

    #[test]
    fn test_status_matches_refetch_to_the_popup_file() {
        use crate::model::types::PreviewDetailsRefetch;
        let state = popup("a.txt", "hello", false);
        let refetch = |path: &str| PreviewDetailsRefetch {
            folder_id: state.folder_id.clone(),
            path: path.to_string(),
            rescanned: false,
        };
        assert!(PreviewStatus::of(&state, Some(&refetch(&state.file_path)), false).loading_details);
        assert!(!PreviewStatus::of(&state, Some(&refetch("other.txt")), false).loading_details);
        assert!(!PreviewStatus::of(&state, None, false).loading_details);
        assert!(PreviewStatus::of(&state, None, true).restoring);
    }

    #[test]
    fn test_restore_hint_hidden_while_a_restore_runs() {
        let state = with_versions(2, Some(0), false);
        assert!(preview_actions(&state, false, false).contains(&"u: restore".to_string()));
        assert!(!preview_actions(&state, false, true).contains(&"u: restore".to_string()));
    }

    #[test]
    fn test_deleted_file_preview_text_and_hint() {
        for vim in [false, true] {
            let mut state = with_versions(2, Some(0), false);
            state.versions.as_mut().unwrap().has_current = false;
            let text = render_popup_rows(&mut state, vim, 120, 40).join("\n");
            assert!(text.contains("Deleted; only saved versions"), "{text}");
            assert!(!text.contains("API details not available"), "{text}");
            assert!(!text.contains("o: open"), "{text}");
            assert!(text.contains("next/prev file"), "{text}");
        }
    }

    #[test]
    fn test_live_file_hint_keeps_open_on_current_only() {
        let mut state = with_versions(2, None, false);
        let text = render_popup_rows(&mut state, false, 120, 40).join("\n");
        assert!(text.contains("o: open"), "{text}");
        let mut state = with_versions(2, Some(0), false);
        let text = render_popup_rows(&mut state, false, 120, 40).join("\n");
        assert!(!text.contains("o: open"), "{text}");
    }

    #[test]
    fn test_versions_block_absent_without_versions() {
        let mut state = popup("a.txt", "hello", false);
        let text = render_popup_rows(&mut state, false, 120, 40).join("\n");
        assert!(!text.contains("Versions ("));
        assert!(!text.contains("newer/older"));
    }

    #[test]
    fn test_versions_block_scrolls_to_selection() {
        let mut state = with_versions(40, Some(30), false);
        let text = render_popup_rows(&mut state, false, 120, 20).join("\n");
        let entry = &state.versions.as_ref().unwrap().entries[30];
        let row = format!("▸ {:<16}", listed(&entry.version_time));
        assert!(text.contains(&row), "{text}");
    }

    #[test]
    fn test_title_prefix_on_version() {
        let mut state = with_versions(2, Some(0), false);
        let text = render_popup_rows(&mut state, false, 160, 40).join("\n");
        assert!(text.contains("Version 1 of 2 · saved"), "{text}");
        assert!(text.contains("modified"));
    }

    #[test]
    fn test_no_title_prefix_on_current() {
        let mut state = with_versions(2, None, false);
        let text = render_popup_rows(&mut state, false, 160, 40).join("\n");
        assert!(!text.contains("Version 1 of 2"));
    }

    #[test]
    fn test_trash_can_title_has_no_modified() {
        let mut state = with_versions(2, Some(1), true);
        let text = render_popup_rows(&mut state, false, 160, 40).join("\n");
        assert!(text.contains("Version 2 of 2 · saved"), "{text}");
        assert!(!text.contains("modified"));
    }

    #[test]
    fn test_small_terminal_does_not_panic() {
        let mut state = with_versions(40, Some(39), false);
        render_popup_rows(&mut state, false, 30, 10);
        let mut state = with_versions(40, None, false);
        render_popup_rows(&mut state, false, 30, 10);
    }

    // ========================================
    // VERSION DIFF
    // ========================================

    fn diffed(path: &str, diff: crate::model::VersionDiff, show: bool) -> FileInfoPopupState {
        let mut state = with_versions(2, Some(0), false);
        state.file_path = path.to_string();
        state.diff = Some(diff);
        state.show_diff = show;
        state
    }

    fn some_rows() -> crate::model::VersionDiff {
        crate::model::VersionDiff::Rows(std::sync::Arc::new(crate::logic::diff::diff_rows(
            "old line\n",
            "new line\n",
            "a.txt  saved",
            "a.txt  current",
            crate::logic::diff::DIFF_TIMEOUT,
        )))
    }

    #[test]
    fn test_diff_drawn_with_title() {
        let mut state = diffed("a.txt", some_rows(), true);
        let rows = render_popup_rows(&mut state, false, 200, 30);
        let text = rows.join("\n");
        let prefix = version_prefix(&state);
        let title = format!("{prefix}Diff to current (↑↓/j/k, ^d/^u, ^f/^b, gg/G, PgUp/PgDn)");
        assert!(text.contains(&title), "{text}");
        assert!(
            rows[rows.len() - 3].contains("d: contents · u: restore"),
            "{text}"
        );
        assert!(text.contains("-old line"), "{text}");
        assert!(text.contains("+new line"), "{text}");
        assert!(text.contains("@@ -1,1 +1,1 @@"), "{text}");
    }

    #[test]
    fn test_contents_offers_diff_on_the_bottom_border() {
        let bottom = |state: &mut FileInfoPopupState| {
            let rows = render_popup_rows(state, false, 200, 30);
            rows[rows.len() - 3].clone()
        };
        let mut state = diffed("a.md", some_rows(), false);
        state.file_content = Ok("# Title".to_string());
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(text.contains("Preview (Markdown | "), "{text}");
        assert!(!text.contains("Preview (Markdown, "), "{text}");
        assert!(bottom(&mut state).contains("d: diff · r: raw · u: restore"));

        let mut state = diffed("a.md", some_rows(), false);
        state.file_content = Ok("# Title".to_string());
        state.raw_view = true;
        assert!(bottom(&mut state).contains("d: diff · r: rendered"));

        let mut state = diffed("a.txt", some_rows(), false);
        assert!(bottom(&mut state).contains("d: diff · u: restore"));
    }

    #[test]
    fn test_no_diff_title_without_rows() {
        let mut state = with_versions(2, Some(0), false);
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(!text.contains("d: diff"), "{text}");
        let mut state = diffed("a.txt", crate::model::VersionDiff::NotText, true);
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(!text.contains("d: diff"), "{text}");
        assert!(!text.contains("Diff to"), "{text}");
    }

    #[test]
    fn test_no_differences_message() {
        let empty = crate::model::VersionDiff::Rows(std::sync::Arc::new(Vec::new()));
        let mut state = diffed("a.txt", empty.clone(), true);
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(
            text.contains("No differences from the current file"),
            "{text}"
        );

        let mut state = diffed("a.txt", empty, true);
        state.versions.as_mut().unwrap().has_current = false;
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(
            text.contains("No differences from the newest version"),
            "{text}"
        );
    }

    #[test]
    fn test_deleted_diff_title_says_newest() {
        let mut state = diffed("a.txt", some_rows(), true);
        state.versions.as_mut().unwrap().has_current = false;
        let rows = render_popup_rows(&mut state, false, 200, 30);
        let text = rows.join("\n");
        assert!(text.contains("Diff to newest version (↑↓/j/k"), "{text}");
        assert!(rows[rows.len() - 3].contains("d: contents"), "{text}");
    }

    #[test]
    fn test_too_large_title_suffix() {
        let mut state = diffed("a.txt", crate::model::VersionDiff::TooLarge, true);
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(text.contains("PgUp/PgDn) · too large to diff"), "{text}");
        assert!(text.contains("hello"), "{text}");
    }

    #[test]
    fn test_toggling_show_diff_needs_rows_reset() {
        let mut state = diffed("a.txt", some_rows(), true);
        render_popup_rows(&mut state, false, 200, 30);
        state.show_diff = false;
        state.rendered_rows = None;
        let text = render_popup_rows(&mut state, false, 200, 30).join("\n");
        assert!(text.contains("hello"), "{text}");
        assert!(!text.contains("-old line"), "{text}");
    }

    #[test]
    fn test_diff_small_terminal_does_not_panic() {
        let mut state = diffed("a.txt", some_rows(), true);
        render_popup_rows(&mut state, false, 30, 10);
        let mut state = diffed("a.txt", some_rows(), false);
        render_popup_rows(&mut state, false, 30, 10);
    }

    #[test]
    fn test_title_prefix_on_failed_image_version() {
        let mut state = with_versions(2, Some(0), false);
        state.is_image = true;
        let mut images = std::collections::HashMap::new();
        images.insert(
            state.image_key(),
            crate::ImagePreviewState::Failed {
                metadata: crate::ImageMetadata {
                    dimensions: None,
                    format: None,
                    file_size: 0,
                },
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        let icons = IconRenderer::new(
            crate::ui::icons::IconMode::Emoji,
            crate::ui::icons::IconTheme::default(),
        );
        terminal
            .draw(|f| {
                render_file_info(
                    f,
                    &mut state,
                    &[],
                    None,
                    &icons,
                    None,
                    &mut images,
                    false,
                    PreviewStatus::default(),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("Version 1 of 2 · saved"), "{text}");
        assert!(text.contains("Metadata Only"));
        assert!(text.contains("[/]: newer/older · u: restore"), "{text}");
    }

    // ========================================
    // PREVIEW ACTIONS
    // ========================================

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn versioned(path: &str, entries: usize, selected: Option<usize>) -> FileInfoPopupState {
        let mut state = with_versions(entries, selected, false);
        state.file_path = path.to_string();
        state
    }

    #[test]
    fn test_actions_of_a_plain_file() {
        let state = popup("notes.txt", "text", false);
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&["o: open", "Shift+↑↓: next/prev file"])
        );
        assert_eq!(
            preview_actions(&state, true, false),
            strs(&["o: open", "J/K: next/prev file"])
        );
    }

    #[test]
    fn test_actions_of_a_rendered_file_on_current() {
        let state = versioned("a.md", 1, None);
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&[
                "[/]: newer/older",
                "r: raw",
                "o: open",
                "Shift+↑↓: next/prev file"
            ])
        );
        let mut raw = versioned("a.md", 1, None);
        raw.raw_view = true;
        assert!(preview_actions(&raw, false, false).contains(&"r: rendered".to_string()));
        let mut json = versioned("a.json", 1, None);
        json.raw_view = true;
        assert!(preview_actions(&json, false, false).contains(&"r: formatted".to_string()));
    }

    #[test]
    fn test_actions_with_a_diff_shown() {
        let state = diffed("a.txt", some_rows(), true);
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&[
                "[/]: newer/older",
                "d: contents",
                "u: restore",
                "Shift+↑↓: next/prev file"
            ])
        );
    }

    #[test]
    fn test_actions_of_a_version_showing_contents() {
        let state = diffed("a.md", some_rows(), false);
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&[
                "[/]: newer/older",
                "d: diff",
                "r: raw",
                "u: restore",
                "Shift+↑↓: next/prev file"
            ])
        );
    }

    #[test]
    fn test_actions_of_a_deleted_file() {
        let mut state = diffed("a.txt", crate::model::VersionDiff::NoTarget, true);
        let versions = state.versions.as_mut().unwrap();
        versions.entries.truncate(1);
        versions.has_current = false;
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&["u: restore", "Shift+↑↓: next/prev file"])
        );
    }

    #[test]
    fn test_actions_of_an_archive_have_no_raw_toggle() {
        let mut state = versioned("data.csv", 1, None);
        state.archive = Some(listing());
        assert!(
            !preview_actions(&state, false, false)
                .iter()
                .any(|a| a.starts_with("r:"))
        );
    }

    #[test]
    fn test_actions_of_an_image_on_current() {
        let mut state = versioned("cat.jpg", 1, None);
        state.is_image = true;
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&["[/]: newer/older", "o: open", "Shift+↑↓: next/prev file"])
        );
    }

    // ========================================
    // PREVIEW BORDERS
    // ========================================

    fn border(rows: &[String], y: usize, from: usize, to: usize) -> String {
        rows[y].chars().skip(from).take(to - from).collect()
    }

    #[test]
    fn test_preview_borders_split_view_and_actions() {
        let mut state = versioned("a.md", 1, None);
        let rows = render_popup_rows(&mut state, false, 200, 30);
        let top = border(&rows, 1, 0, 200);
        assert!(
            top.contains("Preview (Markdown | ↑↓/j/k, ^d/^u, ^f/^b, gg/G, PgUp/PgDn)"),
            "{top}"
        );
        assert!(!top.contains("r: raw"), "{top}");
        let bottom = border(&rows, rows.len() - 3, 0, 200);
        assert!(
            bottom.contains("r: raw · o: open · Shift+↑↓: next/prev file"),
            "{bottom}"
        );
        let metadata = border(&rows, rows.len() - 3, 0, 35);
        assert!(!metadata.contains("next/prev"), "{metadata}");
        assert!(!metadata.contains("newer/older"), "{metadata}");
    }

    #[test]
    fn test_narrow_borders_keep_whole_groups_and_items() {
        use unicode_width::UnicodeWidthStr;
        let mut state = diffed("a.md", some_rows(), false);
        state.versions.as_mut().unwrap().trash_can = true;
        state.file_content = Ok("# Title".to_string());
        let actions = preview_actions(&state, false, false);
        let prefix = version_prefix(&state);
        let (mut checked, mut most, mut fewest) = (0, 0, usize::MAX);
        for width in (60..=200).step_by(5) {
            let rows = render_popup_rows(&mut state, false, width, 20);
            let top = rows.iter().find(|r| r.contains(&prefix[..9])).unwrap();
            let start = top.rfind('┌').unwrap();
            let end = top.rfind('┐').unwrap();
            let pane: String = top[start + '┌'.len_utf8()..end].to_string();
            let inner = pane.width();
            let title = pane.trim_end_matches('─');
            if format!("{prefix}Preview").width() <= inner {
                assert!(
                    title.ends_with(')') || title.ends_with("Preview"),
                    "{title:?} at {width}"
                );
            }
            let groups: Vec<&str> = title
                .rsplit_once(" | ")
                .map(|(_, tail)| tail.trim_end_matches(')'))
                .or_else(|| title.split_once("(").map(|(_, t)| t.trim_end_matches(')')))
                .filter(|t| t.contains('/'))
                .map(|t| t.split(", ").collect())
                .unwrap_or_default();
            for group in &groups {
                assert!(SCROLL_KEY_GROUPS.contains(group), "{group:?} in {title:?}");
            }
            checked += groups.len();
            most = most.max(groups.len());
            if !groups.is_empty() {
                fewest = fewest.min(groups.len());
            }

            let bottom = rows.iter().rev().find(|r| r.contains('┘')).unwrap();
            let text = bottom.rsplit_once('└').unwrap().1;
            let text = text.split('┘').next().unwrap().trim_matches('─');
            let whole = (1..=actions.len()).any(|n| actions[..n].join(" · ") == text);
            assert!(whole || text.is_empty(), "{text:?} at {width}");
            if actions[0].width() <= inner - 2 {
                assert!(!text.is_empty(), "no actions at {width}: {bottom}");
            }
        }
        assert!(checked > 0, "no width reached a scroll-key group");
        assert!(
            most == SCROLL_KEY_GROUPS.len(),
            "no width shows every group"
        );
        assert!(fewest < SCROLL_KEY_GROUPS.len(), "no width drops a group");
    }

    #[test]
    fn test_title_without_room_for_the_view_drops_it() {
        let state = diffed("a.md", some_rows(), false);
        let prefix = version_prefix(&state);
        let name_only = format!("{prefix}Preview");
        let width = name_only.chars().count() + 2 + 5;
        let title = preview_title(&state, &prefix, Some("Markdown"), false, width);
        assert_eq!(title, name_only);
        let title = preview_title(&state, &prefix, Some("Markdown"), true, width + 100);
        assert!(title.ends_with(" · too large to diff"), "{title}");
        let title = preview_title(&state, &prefix, Some("Markdown"), false, width + 14);
        assert_eq!(title, format!("{prefix}Preview (Markdown)"));
    }

    #[test]
    fn test_actions_follow_a_gzipped_files_inner_name() {
        let mut state = gzipped("config.json.gz", r#"{"a":1}"#, false, false);
        assert_eq!(
            preview_actions(&state, false, false),
            strs(&["r: raw", "o: open", "Shift+↑↓: next/prev file"])
        );
        state.raw_view = true;
        assert!(preview_actions(&state, false, false).contains(&"r: formatted".to_string()));
    }

    #[test]
    fn test_metadata_border_has_no_actions() {
        let metadata_bottom = |state: &mut FileInfoPopupState| {
            let rows = render_popup_rows(state, false, 160, 40);
            let idx = rows.iter().position(|r| r.contains("Metadata")).unwrap();
            let left = |r: &String| r.chars().take(40).collect::<String>();
            // Metadata block: from its title row to its first bottom border
            let end = (idx..rows.len())
                .find(|&i| left(&rows[i]).contains('└'))
                .unwrap();
            rows[idx..=end]
                .iter()
                .map(left)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut plain = popup("a.txt", "text", false);
        let text = metadata_bottom(&mut plain);
        assert!(
            !text.contains("next/prev") && !text.contains("open"),
            "{text}"
        );
        let mut deleted = diffed("a.txt", crate::model::VersionDiff::NoTarget, true);
        deleted.versions.as_mut().unwrap().has_current = false;
        let text = metadata_bottom(&mut deleted);
        assert!(
            !text.contains("next/prev") && !text.contains("newer"),
            "{text}"
        );
    }

    // ========================================
    // RESTORE CONFIRMATION
    // ========================================

    fn restore_text(deleted: bool, receive_only: bool) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|f| {
                render_restore_confirmation(f, "notes.md", "Nov 27 14:30", deleted, receive_only)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_restore_confirmation_text() {
        let plain = restore_text(false, false);
        assert!(plain.contains("Restore version"));
        assert!(plain.contains("Restore notes.md to the version from Nov 27 14:30?"));
        assert!(plain.contains("The current file is kept as a version."));
        assert!(!plain.contains("Receive Only"));
        assert!(plain.contains("y: restore \u{b7} n/Esc: cancel"));

        let deleted = restore_text(true, false);
        assert!(deleted.contains("Restore notes.md from Nov 27 14:30?"));
        assert!(!deleted.contains("kept as a version"));

        let receive_only = restore_text(false, true);
        assert!(receive_only.contains("Receive Only: other devices won't get this file."));
        assert!(receive_only.contains("y: restore"));
    }

    // ========================================
    // UNDELETE CONFIRMATION
    // ========================================

    fn undelete_text(count: usize, receive_only: bool) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|f| render_undelete_confirmation(f, "old/", count, receive_only))
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_undelete_confirmation_text() {
        let plain = undelete_text(2, false);
        assert!(plain.contains("Restore folder"));
        assert!(plain.contains("Restore 2 files in old/ from their newest versions?"));
        assert!(!plain.contains("Receive Only"));
        assert!(plain.contains("y: restore \u{b7} n/Esc: cancel"));

        let one = undelete_text(1, false);
        assert!(one.contains("Restore 1 file in old/ from their newest versions?"));

        let receive_only = undelete_text(2, true);
        assert!(receive_only.contains("Receive Only: other devices won't get these files."));
    }
}
