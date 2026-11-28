use super::icons::IconRenderer;
use crate::api::BrowseItem;
use crate::logic::display::ItemDisplay;
use ::stui::DisplayMode;
use ratatui::{
    Frame,
    layout::{Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Scrollbar, ScrollbarOrientation, ScrollbarState},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Format ISO timestamp into local-time string (e.g., "2025-10-26 20:58")
fn format_timestamp(timestamp: &str) -> String {
    format_timestamp_with(timestamp, |ts| {
        crate::logic::formatting::format_rfc3339_local(ts, "%Y-%m-%d %H:%M")
    })
}

/// Formats via `convert`, falling back to slicing the raw string ("YYYY-MM-DD HH:MM")
/// when the input is not valid RFC 3339.
fn format_timestamp_with(timestamp: &str, convert: impl Fn(&str) -> Option<String>) -> String {
    if timestamp.is_empty() {
        return String::new();
    }

    if let Some(formatted) = convert(timestamp) {
        return formatted;
    }

    if let Some(datetime_part) = timestamp.split('T').next() {
        if let Some(time_part) = timestamp.split('T').nth(1) {
            let time = time_part.split(':').take(2).collect::<Vec<_>>().join(":");
            return format!("{} {}", datetime_part, time);
        }
        return datetime_part.to_string();
    }

    timestamp.to_string()
}

/// Format human-readable size (4-character alignment, e.g., "1.2K", "5.3M", " 128G")
fn format_human_size(size: u64) -> String {
    crate::logic::formatting::format_human_size(size)
}

/// Pushes the name, then the version count dimmed right after it.
fn push_name<'a>(spans: &mut Vec<Span<'a>>, item: &'a BrowseItem, count: Option<&'a str>) {
    spans.push(Span::raw(&item.name));
    if let Some(count) = count {
        spans.push(Span::styled(
            count,
            Style::default().fg(Color::Rgb(120, 120, 120)),
        ));
    }
}

/// The longest prefix of `name` that, followed by `…`, fits in `max_width` columns. A
/// double-width character that doesn't fit is left out whole.
fn shorten_name(name: &str, max_width: usize) -> String {
    let mut shortened = String::new();
    let mut used = 1; // the ellipsis
    for c in name.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > max_width {
            break;
        }
        used += w;
        shortened.push(c);
    }
    shortened.push('…');
    shortened
}

/// Build a list item with icon, name, and optional timestamp/size info
fn build_list_item<'a>(
    item: &'a BrowseItem,
    icon_spans: Vec<Span<'a>>,
    panel_width: u16,
    display_mode: DisplayMode,
    add_spacing: bool,
    count: Option<&'a str>,
) -> ListItem<'a> {
    let is_directory = item.item_type == "FILE_INFO_TYPE_DIRECTORY";

    // Add spacing prefix if requested (for non-focused breadcrumbs)
    let spacing_prefix = if add_spacing {
        vec![Span::raw("  ")] // Two spaces to match "> " width
    } else {
        vec![]
    };

    // A row with a version count drops its info and shortens the name rather than push the
    // count past the panel edge
    if let Some(count) = count {
        // Borders (2) and the 2-column marker leave the row `panel_width - 4`
        let available = panel_width.saturating_sub(4) as usize;
        let icon_width: usize = icon_spans.iter().map(|s| s.content.width()).sum();
        let fixed = icon_width + count.width();
        if fixed + item.name.width() > available {
            let name = shorten_name(&item.name, available.saturating_sub(fixed));
            let mut line_spans = spacing_prefix;
            line_spans.extend(icon_spans);
            line_spans.push(Span::raw(name));
            line_spans.push(Span::styled(
                count,
                Style::default().fg(Color::Rgb(120, 120, 120)),
            ));
            return ListItem::new(Line::from(line_spans));
        }
    }

    // If no display mode, just show icon + name
    if display_mode == DisplayMode::Off || item.mod_time.is_empty() {
        let mut line_spans = spacing_prefix;
        line_spans.extend(icon_spans);
        push_name(&mut line_spans, item, count);
        return ListItem::new(Line::from(line_spans));
    }

    // Build display with timestamp and/or size
    let full_timestamp = format_timestamp(&item.mod_time);
    let icon_string: String = icon_spans.iter().map(|s| s.content.as_ref()).collect();
    let icon_and_name = format!("{}{}{}", icon_string, item.name, count.unwrap_or(""));

    // Calculate available space: panel_width - borders(2) - highlight(2) - padding(2)
    let available_width = panel_width.saturating_sub(6) as usize;
    let spacing = 2; // Minimum spacing between name and info

    // Use unicode width for proper emoji handling
    let name_width = icon_and_name.width();

    // Determine what to show based on display mode (omit size for directories)
    let info_string = match display_mode {
        DisplayMode::TimestampOnly => full_timestamp.clone(),
        DisplayMode::TimestampAndSize => {
            if is_directory {
                // Directories: show only timestamp
                full_timestamp.clone()
            } else {
                // Files: show size + timestamp
                let human_size = format_human_size(item.size);
                format!("{} {}", human_size, full_timestamp)
            }
        }
        DisplayMode::Off => String::new(),
    };

    let info_width = info_string.width();

    // If everything fits, show it all with styled info
    if name_width + spacing + info_width <= available_width {
        let padding = available_width - name_width - info_width;
        let mut line_spans = spacing_prefix.clone();
        line_spans.extend(icon_spans);
        push_name(&mut line_spans, item, count);
        line_spans.push(Span::raw(" ".repeat(padding)));
        line_spans.push(Span::styled(
            info_string,
            Style::default().fg(Color::Rgb(120, 120, 120)),
        ));
        return ListItem::new(Line::from(line_spans));
    }

    // Truncate info to make room for name
    let space_left = available_width.saturating_sub(name_width + spacing);

    if space_left >= 5 {
        // Show truncated info (prioritize time over date)
        let truncated_info = if display_mode == DisplayMode::TimestampAndSize && !is_directory {
            // Files with size: Try "1.2K HH:MM" (10 chars) or just "HH:MM" (5 chars)
            if space_left >= 10 && full_timestamp.len() >= 16 {
                // Show size + time only
                let human_size = format_human_size(item.size);
                format!("{} {}", human_size, &full_timestamp[11..16])
            } else if space_left >= 5 && full_timestamp.len() >= 16 {
                // Show just time
                full_timestamp[11..16].to_string()
            } else {
                String::new()
            }
        } else {
            // TimestampOnly OR directory: progressively truncate timestamp
            if space_left >= 16 {
                full_timestamp
            } else if space_left >= 10 && full_timestamp.len() >= 16 {
                // Show "MM-DD HH:MM" (10 chars)
                full_timestamp[5..16].to_string()
            } else if space_left >= 5 && full_timestamp.len() >= 16 {
                // Show just time "HH:MM" (5 chars)
                full_timestamp[11..16].to_string()
            } else {
                String::new()
            }
        };

        if !truncated_info.is_empty() {
            let info_width = truncated_info.width();
            let padding = available_width - name_width - info_width;
            let mut line_spans = spacing_prefix.clone();
            line_spans.extend(icon_spans);
            push_name(&mut line_spans, item, count);
            line_spans.push(Span::raw(" ".repeat(padding)));
            line_spans.push(Span::styled(
                truncated_info,
                Style::default().fg(Color::Rgb(120, 120, 120)),
            ));
            return ListItem::new(Line::from(line_spans));
        }
    }

    // Not enough room for info, just show name
    let mut line_spans = spacing_prefix;
    line_spans.extend(icon_spans);
    push_name(&mut line_spans, item, count);
    ListItem::new(Line::from(line_spans))
}

/// Render a single breadcrumb level panel
#[allow(clippy::too_many_arguments)]
pub fn render_breadcrumb_panel(
    f: &mut Frame,
    area: Rect,
    items: &[BrowseItem],                     // Source items (unfiltered)
    filtered_items: Option<&Vec<BrowseItem>>, // Filtered view
    displays: &std::collections::HashMap<String, ItemDisplay>, // Absent: still loading
    counts: &std::collections::HashMap<String, String>, // Row name -> version count text
    state: &mut ratatui::widgets::ListState,
    title: &str,
    is_focused: bool,
    is_parent_selected: bool,
    display_mode: DisplayMode,
    icon_renderer: &IconRenderer,
    _translated_base_path: &str,
    _prefix: Option<&str>,
) {
    let panel_width = area.width;

    // Use filtered items if available, otherwise use all items
    let display_items = filtered_items.map_or(items, |v| v.as_slice());

    let list_items: Vec<ListItem> = display_items
        .iter()
        .map(|item| {
            let is_directory = item.item_type == "FILE_INFO_TYPE_DIRECTORY";
            let icon_spans: Vec<Span> = match displays.get(&item.name).copied() {
                None => icon_renderer.item_loading(is_directory),
                Some(display) => icon_renderer.item_icon(is_directory, display),
            };

            build_list_item(
                item,
                icon_spans,
                panel_width,
                display_mode,
                !is_focused && !is_parent_selected, // Add spacing when neither focused nor parent selected
                counts.get(&item.name).map(String::as_str),
            )
        })
        .collect();

    // Build list widget with conditional styling
    let border_color = if is_focused {
        Color::Cyan
    } else if is_parent_selected {
        Color::Blue // Distinct color for parent selection
    } else {
        Color::Gray
    };

    let mut list = List::new(list_items).block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color)),
    );

    // Add highlight when focused (with arrow) or parent selected (without arrow)
    if is_focused {
        list = list
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("> ");
        f.render_stateful_widget(list, area, state);
    } else if is_parent_selected {
        list = list
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("  "); // Two spaces to maintain alignment
        f.render_stateful_widget(list, area, state);
    } else {
        let mut empty_state = ratatui::widgets::ListState::default();
        f.render_stateful_widget(list, area, &mut empty_state);
    }

    // Render scrollbar if list is longer than visible area
    let viewport_height = area.height.saturating_sub(2) as usize; // Subtract borders
    let total_items = display_items.len();

    if total_items > viewport_height && (is_focused || is_parent_selected) {
        // Calculate scroll position from ListState
        let offset = state.offset();

        // ScrollbarState needs total content length and current position
        let mut scrollbar_state =
            ScrollbarState::new(total_items.saturating_sub(viewport_height)).position(offset);

        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("↑"))
            .end_symbol(Some("↓"))
            .track_symbol(Some("│"))
            .thumb_symbol("█");

        f.render_stateful_widget(
            scrollbar,
            area.inner(Margin {
                horizontal: 0,
                vertical: 1,
            }),
            &mut scrollbar_state,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::formatting::format_rfc3339_in;

    fn est_fmt(ts: &str) -> String {
        let tz = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        format_timestamp_with(ts, |t| format_rfc3339_in(t, &tz, "%Y-%m-%d %H:%M"))
    }

    // ========================================
    // TIMESTAMP DISPLAY
    // ========================================

    #[test]
    fn test_timestamp_z_converted_across_midnight() {
        assert_eq!(
            est_fmt("2025-01-16T03:44:21.580021398Z"),
            "2025-01-15 22:44"
        );
    }

    #[test]
    fn test_timestamp_non_utc_offset_converted() {
        assert_eq!(est_fmt("2025-01-15T22:30:00+02:00"), "2025-01-15 15:30");
    }

    #[test]
    fn test_timestamp_empty_stays_empty() {
        assert_eq!(est_fmt(""), "");
    }

    #[test]
    fn test_timestamp_unparseable_with_t_slices_raw() {
        assert_eq!(est_fmt("2025-10-26T20:58:xx"), "2025-10-26 20:58");
    }

    #[test]
    fn test_timestamp_unparseable_without_t_returns_whole_string() {
        assert_eq!(est_fmt("garbage"), "garbage");
    }

    // ========================================
    // VERSION COUNTS AND SCROLLBAR
    // ========================================

    use crate::ui::icons::{IconMode, IconTheme};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
    use std::collections::HashMap;

    fn file(name: &str) -> BrowseItem {
        BrowseItem {
            name: name.to_string(),
            item_type: "FILE_INFO_TYPE_FILE".to_string(),
            mod_time: "2025-01-15T22:30:00Z".to_string(),
            size: 2048,
        }
    }

    fn draw(
        width: u16,
        height: u16,
        items: &[BrowseItem],
        filtered: Option<&Vec<BrowseItem>>,
        counts: &HashMap<String, String>,
        mode: DisplayMode,
    ) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let icons = IconRenderer::new(IconMode::Emoji, IconTheme::default());
        let displays = HashMap::new();
        let mut state = ratatui::widgets::ListState::default();
        state.select(Some(0));
        terminal
            .draw(|f| {
                render_breadcrumb_panel(
                    f,
                    f.area(),
                    items,
                    filtered,
                    &displays,
                    counts,
                    &mut state,
                    "t",
                    true,
                    false,
                    mode,
                    &icons,
                    "",
                    None,
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        let mut out = String::new();
        let mut skip = 0;
        for x in 0..buf.area.width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let symbol = buf[(x, y)].symbol();
            skip = symbol.width().saturating_sub(1);
            out.push_str(symbol);
        }
        out
    }

    fn counts_of(name: &str, text: &str) -> HashMap<String, String> {
        HashMap::from([(name.to_string(), text.to_string())])
    }

    #[test]
    fn test_count_follows_name() {
        let items = [file("a.md")];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of("a.md", " ⏪2"),
            DisplayMode::Off,
        );
        assert!(
            row_text(&buf, 1).contains("a.md ⏪2"),
            "{}",
            row_text(&buf, 1)
        );
    }

    #[test]
    fn test_count_kept_when_info_shortened() {
        let items = [file("abcdefgh")];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of("abcdefgh", " ⏪2"),
            DisplayMode::TimestampAndSize,
        );
        let row = row_text(&buf, 1);
        assert!(row.contains("abcdefgh ⏪2"), "{row}");
        assert!(!row.contains("2025-"), "info should be shortened: {row}");
    }

    #[test]
    fn test_count_in_narrow_panel_does_not_panic() {
        let name = "n".repeat(40);
        let items = [file(&name)];
        for mode in [DisplayMode::Off, DisplayMode::TimestampAndSize] {
            draw(8, 5, &items, None, &counts_of(&name, " ⏪12"), mode);
        }
    }

    #[test]
    fn test_scrollbar_uses_displayed_rows() {
        let items: Vec<BrowseItem> = (0..50).map(|i| file(&format!("f{i}"))).collect();
        let filtered: Vec<BrowseItem> = items[..3].to_vec();
        let buf = draw(
            30,
            5,
            &items,
            Some(&filtered),
            &HashMap::new(),
            DisplayMode::Off,
        );
        let right = buf.area.width - 1;
        for y in 1..buf.area.height - 1 {
            let sym = buf[(right, y)].symbol().to_string();
            assert!(!["↑", "↓", "█"].contains(&sym.as_str()), "row {y}: {sym}");
        }
    }

    // ========================================
    // NAME SHORTENING
    // ========================================

    /// Panel text between the borders on the first item row, without trailing blanks
    fn inner_row(buf: &Buffer) -> String {
        let row = row_text(buf, 1);
        let inner: String = row.chars().skip(1).collect();
        inner.trim_end_matches([' ', '│']).to_string()
    }

    fn row_width(item: &BrowseItem, panel_width: u16, mode: DisplayMode, count: &str) -> usize {
        build_list_item(
            item,
            vec![Span::raw("📄 ")],
            panel_width,
            mode,
            false,
            Some(count),
        )
        .width()
    }

    #[test]
    fn test_long_name_shortened_to_keep_count() {
        let name = "x".repeat(60);
        let items = [file(&name)];
        for mode in [DisplayMode::Off, DisplayMode::TimestampAndSize] {
            let buf = draw(30, 5, &items, None, &counts_of(&name, " ⏪3"), mode);
            let row = inner_row(&buf);
            assert!(row.ends_with("… ⏪3"), "{row}");
            assert!(!row.contains("2025-"), "{row}");
            assert!(row_width(&items[0], 30, mode, " ⏪3") <= 30 - 4);
        }
    }

    #[test]
    fn test_wide_characters_never_split_when_shortened() {
        let name = "日本語のファイル名がとても長い.txt";
        let items = [file(name)];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of(name, " ⏪3"),
            DisplayMode::TimestampOnly,
        );
        let row = inner_row(&buf);
        assert!(row.ends_with("… ⏪3"), "{row}");
        assert!(row_width(&items[0], 30, DisplayMode::TimestampOnly, " ⏪3") <= 30 - 4);
        assert!(row.contains("日本語"), "{row}");
        assert!(!row.contains('\u{FFFD}'), "{row}");
    }

    #[test]
    fn test_wide_prefix_leaves_out_character_that_does_not_fit() {
        // Available 30 - 4 = 26; the icon (5 columns) and count (4) leave 17 for the prefix
        // and "…", so 8 wide characters (16 columns) fit and a ninth would need 18
        let name = "日".repeat(20);
        let items = [file(&name)];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of(&name, " ⏪3"),
            DisplayMode::Off,
        );
        assert!(
            inner_row(&buf).ends_with(&format!("{}… ⏪3", "日".repeat(8))),
            "{}",
            inner_row(&buf)
        );
    }

    #[test]
    fn test_long_name_without_count_is_not_shortened() {
        let name = "x".repeat(60);
        let items = [file(&name)];
        for mode in [DisplayMode::Off, DisplayMode::TimestampAndSize] {
            let buf = draw(30, 5, &items, None, &HashMap::new(), mode);
            assert!(!row_text(&buf, 1).contains('…'), "{}", row_text(&buf, 1));
        }
    }

    #[test]
    fn test_name_that_fits_with_count_is_unchanged() {
        let items = [file("a.md")];
        let buf = draw(
            40,
            5,
            &items,
            None,
            &counts_of("a.md", " ⏪3"),
            DisplayMode::TimestampOnly,
        );
        let row = row_text(&buf, 1);
        assert!(row.contains("a.md ⏪3"), "{row}");
        assert!(!row.contains('…'), "{row}");
        assert!(row.contains("2025-01-15"), "{row}");
    }

    #[test]
    fn test_panel_too_narrow_for_ellipsis_does_not_panic() {
        let name = "n".repeat(40);
        let items = [file(&name)];
        for width in [0, 1, 6, 7, 8, 9, 10] {
            for mode in [DisplayMode::Off, DisplayMode::TimestampAndSize] {
                draw(width, 5, &items, None, &counts_of(&name, " ⏪12"), mode);
            }
        }
    }

    #[test]
    fn test_name_filling_the_row_exactly_is_not_shortened() {
        // Rows get panel width - 4; the icon is 5 columns and the count 4
        let name = "x".repeat(26 - 5 - 4);
        let items = [file(&name)];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of(&name, " ⏪3"),
            DisplayMode::Off,
        );
        let row = inner_row(&buf);
        assert!(!row.contains('…'), "{row}");
        assert!(row.ends_with(&format!("{name} ⏪3")), "{row}");
    }

    #[test]
    fn test_name_one_column_too_wide_is_shortened_to_the_row() {
        let name = "x".repeat(26 - 5 - 4 + 1);
        let items = [file(&name)];
        let buf = draw(
            30,
            5,
            &items,
            None,
            &counts_of(&name, " ⏪3"),
            DisplayMode::Off,
        );
        let row = inner_row(&buf);
        assert!(row.ends_with("… ⏪3"), "{row}");
        // Highlight marker (2) plus the row
        assert!(row.width() <= 2 + 26, "{row}");
        assert!(
            row.contains(&format!("{}…", "x".repeat(26 - 5 - 4 - 1))),
            "{row}"
        );
    }
}
