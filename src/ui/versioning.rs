//! Versioning type menu and number form popups

use crate::logic::ui::MUTED;
use crate::logic::versioning::VersioningKind;
use crate::model::types::{VersioningFormState, VersioningMenuState};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

pub fn render_versioning_menu(f: &mut Frame, menu: &VersioningMenuState) {
    let current = VersioningKind::from_type(&menu.current.versioning_type);
    let items: Vec<ListItem> = menu
        .rows
        .iter()
        .map(|kind| {
            if *kind == current {
                ListItem::new(Span::styled(
                    format!("{}  (current)", kind.label()),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::ITALIC),
                ))
            } else {
                ListItem::new(Span::styled(
                    kind.label().to_string(),
                    Style::default().fg(Color::White),
                ))
            }
        })
        .collect();

    let height = (menu.rows.len() as u16).saturating_add(2).max(5);
    let area = centered(f.area(), 50, height);
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Versioning: {}", menu.folder_label))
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
    f.render_widget(Clear, area);
    f.render_stateful_widget(list, area, &mut state);
}

/// Greedy wrap that breaks after `/`, so a path's last segment stays whole while it fits a row.
fn wrap_at_slashes(text: &str, width: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let mut row = String::new();
    let mut row_len = 0;
    for piece in text.split_inclusive(['/', ' ']) {
        let mut len = piece.chars().count();
        if row_len + len > width && row_len > 0 {
            rows.push(std::mem::take(&mut row));
            row_len = 0;
        }
        let mut piece = piece;
        while len > width {
            let cut = piece
                .char_indices()
                .nth(width)
                .map_or(piece.len(), |(i, _)| i);
            rows.push(piece[..cut].to_string());
            piece = &piece[cut..];
            len -= width;
        }
        row.push_str(piece);
        row_len += len;
    }
    rows.push(row);
    rows
}

pub fn render_versioning_form(f: &mut Frame, form: &VersioningFormState) {
    let label_width = form
        .fields
        .iter()
        .map(|field| field.label.chars().count())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = form
        .fields
        .iter()
        .enumerate()
        .map(|(i, field)| {
            let style = if form.invalid == Some(i) {
                Style::default().fg(Color::Red)
            } else if form.focused == i {
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Line::from(vec![
                Span::styled(
                    format!(
                        "{:<w$}  [{:<6}]  ",
                        field.label,
                        field.text,
                        w = label_width
                    ),
                    style,
                ),
                Span::styled(field.hint, Style::default().fg(MUTED)),
            ])
        })
        .collect();

    let location = &form.menu.location;
    let (stored, stored_style) = if location.host.is_some() {
        (
            format!("Stored in {}", location.display()),
            Style::default(),
        )
    } else {
        (
            format!(
                "Stored in {} (not mapped to this machine)",
                location.display()
            ),
            Style::default().fg(Color::Yellow),
        )
    };
    lines.push(Line::from(""));
    let stored_at = lines.len();
    lines.push(Line::from(Span::styled(stored, stored_style)));
    lines.push(Line::from("Change the location in the web UI"));
    lines.push(Line::from(""));
    lines.push(Line::from("Tab next · Enter save · Esc back"));

    let title = format!(
        "{} versioning: {}",
        form.kind.label(),
        form.menu.folder_label
    );
    let screen = f.area();
    let content_width = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(title.chars().count());
    let width = (content_width as u16).saturating_add(2).min(screen.width);
    let inner = usize::from(width.saturating_sub(2)).max(1);
    let stored_text = lines[stored_at].spans[0].content.to_string();
    let stored_style = lines[stored_at].spans[0].style;
    lines.splice(
        stored_at..=stored_at,
        wrap_at_slashes(&stored_text, inner)
            .into_iter()
            .map(|row| Line::from(Span::styled(row, stored_style))),
    );
    let rows: usize = lines
        .iter()
        .map(|line| match line.width() {
            w if w <= inner => 1,
            w => w.div_ceil(inner) + 1,
        })
        .sum();
    let height = (rows as u16).saturating_add(2);
    let area = centered(screen, width, height);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(Color::Yellow)),
    );
    f.render_widget(Clear, area);
    f.render_widget(paragraph, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Versioning;
    use crate::logic::versioning::{VersionsLocation, form_fields, menu_rows};
    use ratatui::{Terminal, backend::TestBackend};
    use std::collections::BTreeMap;

    fn versioning(t: &str) -> Versioning {
        Versioning {
            versioning_type: t.to_string(),
            params: BTreeMap::new(),
            fs_path: String::new(),
        }
    }

    fn menu(t: &str, host: Option<&str>) -> VersioningMenuState {
        VersioningMenuState {
            folder_id: "notes".into(),
            folder_label: "Notes".into(),
            folder_paused: false,
            current: versioning(t),
            location: VersionsLocation {
                container: "/config/versions".into(),
                host: host.map(String::from),
            },
            rows: menu_rows(&VersioningKind::from_type(t)),
            selected_index: 0,
        }
    }

    fn form(host: Option<&str>) -> VersioningFormState {
        let m = menu("simple", host);
        VersioningFormState {
            fields: form_fields(&VersioningKind::Simple, &m.current),
            kind: VersioningKind::Simple,
            menu: m,
            focused: 0,
            invalid: None,
        }
    }

    fn rows_of<F: FnOnce(&mut Frame)>(w: u16, h: u16, draw: F) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(draw).unwrap();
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
    fn test_menu_renders_title_rows_and_current() {
        let m = menu("simple", None);
        let rows = rows_of(80, 24, |f| render_versioning_menu(f, &m));
        for text in [
            "Versioning: Notes",
            "Off",
            "Trash can",
            "Simple  (current)",
            "Staggered",
        ] {
            assert!(shows(&rows, text), "{:?} missing in {:?}", text, rows);
        }
    }

    #[test]
    fn test_menu_shows_external_when_current() {
        let m = menu("external", None);
        let rows = rows_of(80, 24, |f| render_versioning_menu(f, &m));
        assert!(shows(&rows, "External  (current)"), "{:?}", rows);
    }

    #[test]
    fn test_menu_unknown_type_marks_no_row() {
        let m = menu("weird", None);
        assert_eq!(m.rows.len(), 4);
        let rows = rows_of(80, 24, |f| render_versioning_menu(f, &m));
        assert!(!shows(&rows, "(current)"), "{:?}", rows);
        assert!(shows(&rows, "Staggered"));
    }

    #[test]
    fn test_form_hint_is_muted() {
        let form = form(None);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| render_versioning_form(f, &form)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let cell = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .find(|&(x, y)| {
                buf[(x, y)].symbol() == "0"
                    && x + 1 < buf.area.width
                    && buf[(x + 1, y)].symbol() == "="
            })
            .expect("hint drawn");
        assert_eq!(buf[cell].fg, crate::logic::ui::MUTED);
    }

    #[test]
    fn test_form_renders_fields_location_and_help() {
        let form = form(Some("/home/u/sync/notes/.stversions"));
        let rows = rows_of(80, 24, |f| render_versioning_form(f, &form));
        for text in [
            "Simple versioning: Notes",
            "Keep versions",
            "[5",
            "Delete after (days)",
            "0=never",
            "Stored in /home/u/sync/notes/.stversions",
            "Change the location in the web UI",
            "Tab next · Enter save · Esc back",
        ] {
            assert!(shows(&rows, text), "{:?} missing in {:?}", text, rows);
        }
    }

    #[test]
    fn test_form_shows_unmapped_location() {
        let form = form(None);
        let rows = rows_of(80, 24, |f| render_versioning_form(f, &form));
        assert!(
            shows(
                &rows,
                "Stored in /config/versions (not mapped to this machine)"
            ),
            "{:?}",
            rows
        );
    }

    #[test]
    fn test_form_draws_in_a_tiny_terminal() {
        let form = form(None);
        rows_of(30, 10, |f| render_versioning_form(f, &form));
        let m = menu("simple", None);
        rows_of(30, 3, |f| render_versioning_menu(f, &m));
    }

    const LONG: &str = "/home/user/projects/stui/demo/.run/laptop/data/Projects/.stversions";

    #[test]
    fn test_form_fits_a_long_location() {
        let form = form(Some(LONG));
        let rows = rows_of(160, 30, |f| render_versioning_form(f, &form));
        let want = format!("Stored in {}", LONG);
        assert!(shows(&rows, &want), "{:?} missing in {:?}", want, rows);
    }

    #[test]
    fn test_form_wraps_a_location_wider_than_the_terminal() {
        let form = form(Some(LONG));
        let rows = rows_of(60, 20, |f| render_versioning_form(f, &form));
        assert!(shows(&rows, ".stversions"), "{:?}", rows);
        assert!(
            shows(&rows, "Tab next · Enter save · Esc back"),
            "{:?}",
            rows
        );
    }
}
