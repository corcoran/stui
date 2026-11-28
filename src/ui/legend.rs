use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

/// The breadcrumb filter that is on, drawn as a chip in the legend
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveFilter {
    None,
    OutOfSync,
    Versions,
}

/// Key and label of a legend entry; the active filter's entry is a cyan chip
fn entry_spans(key: &'static str, label: &'static str, active: bool) -> [Span<'static>; 3] {
    let (key_style, label_style) = if active {
        let chip = Style::default().fg(Color::Black).bg(Color::Cyan);
        (chip, chip)
    } else {
        (Style::default().fg(Color::Yellow), Style::default())
    };
    [
        Span::styled(key, key_style),
        Span::styled(label, label_style),
        Span::raw("  "),
    ]
}

/// What `u` does for the selected row
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndeleteHint {
    /// A file deleted locally in a Receive Only folder
    Undelete,
    /// A deleted file row in the versions filter
    RestoreVersion,
    /// A deleted folder row in the versions filter, with the files it would restore
    RestoreFiles(usize),
}

impl UndeleteHint {
    fn label(self) -> String {
        match self {
            UndeleteHint::Undelete => "Undelete".to_string(),
            UndeleteHint::RestoreVersion => "Restore version".to_string(),
            UndeleteHint::RestoreFiles(n) => {
                format!("Restore {}", crate::logic::versions::files(n))
            }
        }
    }
}

/// Build hotkey spans (extracted for testability)
fn build_hotkey_spans(
    vim_mode: bool,
    focus_level: usize,
    can_restore: bool,
    search_mode: bool,
    has_search_query: bool,
    undelete: Option<UndeleteHint>,
    active_filter: ActiveFilter,
) -> Vec<Span<'static>> {
    let mut hotkey_spans = vec![];

    // Navigation keys (different for vim mode)
    if vim_mode {
        hotkey_spans.extend(vec![
            Span::styled("hjkl", Style::default().fg(Color::Yellow)),
            Span::raw(":Nav  "),
            Span::styled("gg/G", Style::default().fg(Color::Yellow)),
            Span::raw(":First/Last  "),
            Span::styled("^d/^u", Style::default().fg(Color::Yellow)),
            Span::raw(":½Page  "),
            Span::styled("^f/^b", Style::default().fg(Color::Yellow)),
            Span::raw(":FullPage  "),
        ]);
    } else {
        hotkey_spans.extend(vec![
            Span::styled("↑/↓", Style::default().fg(Color::Yellow)),
            Span::raw(":Nav  "),
            Span::styled("Enter", Style::default().fg(Color::Yellow)),
            Span::raw(":Open  "),
            Span::styled("←", Style::default().fg(Color::Yellow)),
            Span::raw(":Back  "),
        ]);
    }

    // Folder-specific actions - only in folder view (focus_level == 0)
    if focus_level == 0 {
        hotkey_spans.extend(vec![
            Span::styled("u", Style::default().fg(Color::Yellow)),
            Span::raw(":Updates  "),
            Span::styled("L", Style::default().fg(Color::Yellow)),
            Span::raw(":Log  "),
            Span::styled("v", Style::default().fg(Color::Yellow)),
            Span::raw(":Versioning  "),
            Span::styled("c", Style::default().fg(Color::Yellow)),
            Span::raw(":Change Type  "),
            Span::styled("e", Style::default().fg(Color::Yellow)),
            Span::raw(":Group  "),
            Span::styled("p", Style::default().fg(Color::Yellow)),
            Span::raw(":Pause/Resume  "),
            Span::styled("o", Style::default().fg(Color::Yellow)),
            Span::raw(":Open Syncthing Web UI  "),
        ]);
    }

    // Actions that only apply to breadcrumbs (focus_level > 0), not folders
    if focus_level > 0 {
        hotkey_spans.extend(vec![
            Span::styled("c", Style::default().fg(Color::Yellow)),
            Span::raw(":Copy path  "),
        ]);

        // Search key - contextual based on search state
        if search_mode {
            // Actively typing in search input
            hotkey_spans.extend(vec![
                Span::styled("Esc", Style::default().fg(Color::Yellow)),
                Span::raw(":Exit Search  "),
            ]);
        } else if has_search_query {
            // Search accepted (Enter pressed), showing filtered results
            hotkey_spans.extend(vec![
                Span::styled("Esc", Style::default().fg(Color::Yellow)),
                Span::raw(":Clear Search  "),
            ]);
        } else {
            // No active search, show trigger key
            let search_key = if vim_mode { "/" } else { "^F" };
            hotkey_spans.extend(vec![
                Span::styled(search_key, Style::default().fg(Color::Yellow)),
                Span::raw(":Search  "),
            ]);
        }

        // While typing a search, `f` and `v` go into the query
        if !search_mode {
            hotkey_spans.extend(entry_spans(
                "f",
                ":Filter",
                active_filter == ActiveFilter::OutOfSync,
            ));
            hotkey_spans.extend(entry_spans(
                "v",
                ":Versions",
                active_filter == ActiveFilter::Versions,
            ));
        }

        if let Some(hint) = undelete {
            hotkey_spans.extend(vec![
                Span::styled("u", Style::default().fg(Color::Yellow)),
                Span::raw(format!(":{}  ", hint.label())),
            ]);
        }

        hotkey_spans.extend(vec![
            Span::styled("s", Style::default().fg(Color::Yellow)),
            Span::raw(":Sort  "),
            Span::styled("S", Style::default().fg(Color::Yellow)),
            Span::raw(":Reverse  "),
            Span::styled("t", Style::default().fg(Color::Yellow)),
            Span::raw(":Info  "),
            Span::styled("?", Style::default().fg(Color::Yellow)),
            Span::raw(":File Info  "),
        ]);

        // Shown even unconfigured: pressing it explains what to set
        hotkey_spans.extend(vec![
            Span::styled("o", Style::default().fg(Color::Yellow)),
            Span::raw(":Open  "),
        ]);

        hotkey_spans.extend(vec![
            Span::styled("i", Style::default().fg(Color::Yellow)),
            Span::raw(":Ignore  "),
            Span::styled("I", Style::default().fg(Color::Yellow)),
            Span::raw(":Ign+Del  "),
            Span::styled("d", Style::default().fg(Color::Yellow)),
            Span::raw(":Delete  "),
        ]);
    }

    // Rescan - available in both folder list and breadcrumbs
    hotkey_spans.extend(vec![
        Span::styled("r", Style::default().fg(Color::Yellow)),
        Span::raw(":Rescan  "),
    ]);

    // Restore - only show when there are local changes to restore
    if can_restore {
        hotkey_spans.extend(vec![
            Span::styled("R", Style::default().fg(Color::Yellow)),
            Span::raw(":Restore  "),
        ]);
    }

    // Quit - always available
    hotkey_spans.extend(vec![
        Span::styled("q", Style::default().fg(Color::Yellow)),
        Span::raw(":Quit"),
    ]);

    hotkey_spans
}

/// Build the legend paragraph (reusable for both rendering and height calculation)
pub fn build_legend_paragraph(
    vim_mode: bool,
    focus_level: usize,
    can_restore: bool,
    search_mode: bool,
    has_search_query: bool,
    undelete: Option<UndeleteHint>,
    active_filter: ActiveFilter,
) -> Paragraph<'static> {
    let hotkey_spans = build_hotkey_spans(
        vim_mode,
        focus_level,
        can_restore,
        search_mode,
        has_search_query,
        undelete,
        active_filter,
    );
    let hotkey_line = Line::from(hotkey_spans);

    Paragraph::new(vec![hotkey_line])
        .block(Block::default().borders(Borders::ALL).title("Hotkeys"))
        .style(Style::default().fg(Color::Gray))
        .wrap(ratatui::widgets::Wrap { trim: false })
}

/// Render the hotkey legend (dynamically changes based on vim mode and focus level)
#[allow(clippy::too_many_arguments)]
pub fn render_legend(
    f: &mut Frame,
    area: Rect,
    vim_mode: bool,
    focus_level: usize,
    can_restore: bool,
    search_mode: bool,
    has_search_query: bool,
    undelete: Option<UndeleteHint>,
    active_filter: ActiveFilter,
) {
    let legend = build_legend_paragraph(
        vim_mode,
        focus_level,
        can_restore,
        search_mode,
        has_search_query,
        undelete,
        active_filter,
    );
    f.render_widget(legend, area);
}

/// Calculate required height for legend based on terminal width and content
#[allow(clippy::too_many_arguments)]
pub fn calculate_legend_height(
    terminal_width: u16,
    vim_mode: bool,
    focus_level: usize,
    can_restore: bool,
    search_mode: bool,
    has_search_query: bool,
    undelete: Option<UndeleteHint>,
    active_filter: ActiveFilter,
) -> u16 {
    // Build paragraph WITHOUT block borders for accurate line counting
    // (line_count() doesn't account for borders correctly when block is attached)
    let hotkey_spans = build_hotkey_spans(
        vim_mode,
        focus_level,
        can_restore,
        search_mode,
        has_search_query,
        undelete,
        active_filter,
    );
    let hotkey_line = Line::from(hotkey_spans);

    // Create paragraph WITHOUT block for accurate line counting
    let paragraph_for_counting =
        Paragraph::new(vec![hotkey_line]).wrap(ratatui::widgets::Wrap { trim: false });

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

    #[test]
    fn test_log_key_in_folder_view_only() {
        let text = |focus_level| {
            build_hotkey_spans(
                false,
                focus_level,
                false,
                false,
                false,
                None,
                ActiveFilter::None,
            )
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>()
        };
        assert!(text(0).contains("u:Updates  L:Log  v:Versioning  "));
        assert!(!text(1).contains("L:Log"));
        assert!(!text(1).contains("v:Versioning"));
    }

    /// Helper function to convert spans to plain text for assertions
    fn spans_to_text(spans: &[Span]) -> String {
        spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<Vec<_>>()
            .join("")
    }

    // ========================================
    // UNDELETE KEY
    // ========================================

    #[test]
    fn test_legend_shows_undelete_only_for_locally_deleted_selection() {
        let text = |focus_level, undelete| {
            spans_to_text(&build_hotkey_spans(
                true,
                focus_level,
                false,
                false,
                false,
                undelete,
                ActiveFilter::None,
            ))
        };
        assert!(text(1, Some(UndeleteHint::Undelete)).contains("u:Undelete"));
        assert!(
            !text(1, None)
                .split_whitespace()
                .any(|w| w.starts_with("u:"))
        );
        assert!(!text(0, Some(UndeleteHint::Undelete)).contains("u:Undelete"));
    }

    #[test]
    fn test_legend_names_how_u_restores_a_deleted_row() {
        let text = |hint| {
            spans_to_text(&build_hotkey_spans(
                true,
                1,
                false,
                false,
                false,
                Some(hint),
                ActiveFilter::Versions,
            ))
        };
        assert!(text(UndeleteHint::RestoreVersion).contains("u:Restore version  "));
        assert!(text(UndeleteHint::RestoreFiles(214)).contains("u:Restore 214 files  "));
        assert!(text(UndeleteHint::RestoreFiles(1)).contains("u:Restore 1 file  "));
    }

    // ========================================
    // OUT-OF-SYNC FILTER KEY
    // ========================================

    fn legend_text(focus_level: usize, search_mode: bool, has_search_query: bool) -> String {
        spans_to_text(&build_hotkey_spans(
            true,
            focus_level,
            false,
            search_mode,
            has_search_query,
            None,
            ActiveFilter::None,
        ))
    }

    #[test]
    fn test_legend_shows_filter_in_breadcrumb_view() {
        assert!(legend_text(1, false, false).contains("f:Filter"));
        assert!(legend_text(1, false, true).contains("f:Filter"));
    }

    #[test]
    fn test_legend_hides_filter_in_folder_view() {
        assert!(!legend_text(0, false, false).contains("f:Filter"));
    }

    #[test]
    fn test_legend_hides_filter_while_typing_search() {
        assert!(!legend_text(1, true, false).contains("f:Filter"));
    }

    #[test]
    fn test_versions_key_in_breadcrumbs() {
        assert!(legend_text(1, false, false).contains("f:Filter  v:Versions  "));
        assert!(legend_text(1, false, true).contains("v:Versions"));
        assert!(!legend_text(0, false, false).contains("v:Versions"));
        assert!(!legend_text(1, true, false).contains("v:Versions"));
    }

    #[test]
    fn test_legend_shows_open_web_ui_in_folder_view() {
        // In folder view (focus_level == 0), legend should show "o:Open Syncthing Web UI"
        let spans = build_hotkey_spans(
            false, // vim_mode
            0,     // focus_level (folder view)
            false, // can_restore
            false, // search_mode
            false, // has_search_query
            None,  // undelete
            ActiveFilter::None,
        );

        let text = spans_to_text(&spans);
        assert!(
            text.contains("o") && text.contains("Open Syncthing Web UI"),
            "Legend in folder view should contain 'o:Open Syncthing Web UI', got: {}",
            text
        );
    }

    #[test]
    fn test_legend_shows_open_in_breadcrumb_view_with_command() {
        // In breadcrumb view (focus_level > 0) with open_command, legend should show "o:Open"
        let spans = build_hotkey_spans(
            false, // vim_mode
            1,     // focus_level (breadcrumb view)
            false, // can_restore
            false, // search_mode
            false, // has_search_query
            None,  // undelete
            ActiveFilter::None,
        );

        let text = spans_to_text(&spans);
        assert!(
            text.contains("o") && text.contains("Open"),
            "Legend in breadcrumb view should contain 'o:Open', got: {}",
            text
        );
        // Should NOT contain "Open Syncthing Web UI" - that's folder view only
        assert!(
            !text.contains("Open Syncthing Web UI"),
            "Legend in breadcrumb view should not contain 'Open Syncthing Web UI', got: {}",
            text
        );
    }

    #[test]
    fn test_legend_shows_open_in_breadcrumb_view_without_command() {
        // Shown even unconfigured: pressing it explains what to set
        let spans = build_hotkey_spans(
            false, // vim_mode
            1,     // focus_level (breadcrumb view)
            false, // can_restore
            false, // search_mode
            false, // has_search_query
            None,  // undelete
            ActiveFilter::None,
        );

        let text = spans_to_text(&spans);
        let has_o_key = text.split_whitespace().any(|word| word.starts_with("o:"));
        assert!(has_o_key, "Legend should contain 'o:Open', got: {}", text);
    }

    #[test]
    fn test_legend_always_shows_open_web_ui_in_folder_view_even_without_command() {
        // In folder view, "o:Open Syncthing Web UI" should ALWAYS be shown (for discoverability)
        // even if open_command is not configured (will show error toast when pressed)
        let spans = build_hotkey_spans(
            false, // vim_mode
            0,     // focus_level (folder view)
            false, // can_restore
            false, // search_mode
            false, // has_search_query
            None,  // undelete
            ActiveFilter::None,
        );

        let text = spans_to_text(&spans);
        assert!(
            text.contains("o") && text.contains("Open Syncthing Web UI"),
            "Legend in folder view should ALWAYS show 'o:Open Syncthing Web UI' for discoverability, got: {}",
            text
        );
    }

    #[test]
    fn test_legend_context_aware_behavior() {
        // Test that 'o' key behavior changes based on focus_level

        // Folder view (focus_level == 0)
        let folder_spans =
            build_hotkey_spans(false, 0, false, false, false, None, ActiveFilter::None);
        let folder_text = spans_to_text(&folder_spans);

        // Breadcrumb view (focus_level > 0)
        let breadcrumb_spans =
            build_hotkey_spans(false, 1, false, false, false, None, ActiveFilter::None);
        let breadcrumb_text = spans_to_text(&breadcrumb_spans);

        // Verify they're different
        assert!(
            folder_text.contains("Open Syncthing Web UI"),
            "Folder view should mention 'Open Syncthing Web UI'"
        );
        assert!(
            !breadcrumb_text.contains("Open Syncthing Web UI"),
            "Breadcrumb view should not mention 'Open Syncthing Web UI'"
        );
        assert!(
            breadcrumb_text.contains("Copy path"),
            "Breadcrumb view should have 'Copy path' option"
        );
    }

    // ========================================
    // ACTIVE FILTER CHIP
    // ========================================

    fn chip_styles(active: ActiveFilter) -> Vec<(String, Option<Color>, Option<Color>)> {
        build_hotkey_spans(true, 1, false, false, false, None, active)
            .into_iter()
            .filter(|s| {
                matches!(
                    s.content.as_ref(),
                    "f" | ":Filter" | "v" | ":Versions" | ":Filter  " | ":Versions  "
                )
            })
            .map(|s| (s.content.to_string(), s.style.fg, s.style.bg))
            .collect()
    }

    fn style_of(
        styles: &[(String, Option<Color>, Option<Color>)],
        content: &str,
    ) -> (Option<Color>, Option<Color>) {
        let (_, fg, bg) = styles
            .iter()
            .find(|(c, _, _)| c == content)
            .unwrap_or_else(|| panic!("no span {content:?}"));
        (*fg, *bg)
    }

    #[test]
    fn test_versions_filter_chip() {
        let styles = chip_styles(ActiveFilter::Versions);
        for content in ["v", ":Versions"] {
            assert_eq!(
                style_of(&styles, content),
                (Some(Color::Black), Some(Color::Cyan))
            );
        }
        for content in ["f", ":Filter"] {
            assert_ne!(style_of(&styles, content).1, Some(Color::Cyan));
        }
    }

    #[test]
    fn test_out_of_sync_filter_chip() {
        let styles = chip_styles(ActiveFilter::OutOfSync);
        for content in ["f", ":Filter"] {
            assert_eq!(
                style_of(&styles, content),
                (Some(Color::Black), Some(Color::Cyan))
            );
        }
        for content in ["v", ":Versions"] {
            assert_ne!(style_of(&styles, content).1, Some(Color::Cyan));
        }
    }

    #[test]
    fn test_no_chip_without_active_filter() {
        let spans = build_hotkey_spans(true, 1, false, false, false, None, ActiveFilter::None);
        assert!(spans.iter().all(|s| s.style.bg.is_none()));
    }

    #[test]
    fn test_chip_keeps_legend_text() {
        let text = |active| {
            spans_to_text(&build_hotkey_spans(
                true, 1, false, false, false, None, active,
            ))
        };
        assert_eq!(text(ActiveFilter::Versions), text(ActiveFilter::None));
        assert_eq!(text(ActiveFilter::OutOfSync), text(ActiveFilter::None));
    }
}
