//! Diff rows from two texts: file and hunk headers, then context, removed and added lines
//! with the changed words marked.

use crate::logic::preview_rows::wrap_rows;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use similar::{ChangeTag, TextDiff};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// Longest the whole diff, lines and changed words, may run before it settles for a coarser
/// result.
pub const DIFF_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRowKind {
    FileHeader,
    HunkHeader,
    Context,
    Removed,
    Added,
}

/// One drawn line. Line numbers are 1-based and absent on headers; segment text has no line
/// ending and the flag marks a changed word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffRowKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub segments: Vec<(bool, String)>,
}

/// `\r\n` becomes `\n` and a final `\n` is added, so neither alone is a difference.
fn normalize(text: &str) -> String {
    let mut out = text.replace("\r\n", "\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Unified diff numbers a side with no lines by the line before it.
fn first_line(start: usize, len: usize) -> usize {
    if len == 0 { start } else { start + 1 }
}

fn header(text: String) -> DiffRow {
    DiffRow {
        kind: DiffRowKind::FileHeader,
        old_line: None,
        new_line: None,
        segments: vec![(false, text)],
    }
}

/// Rows for the changes from `old` to `new`; empty when the texts are the same. After the
/// timeout the diff is coarser but still accounts for every line.
pub fn diff_rows(
    old: &str,
    new: &str,
    old_label: &str,
    new_label: &str,
    timeout: Duration,
) -> Vec<DiffRow> {
    let (old, new) = (normalize(old), normalize(new));
    if old == new {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;
    let diff = TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old.as_str(), new.as_str());
    let mut rows = vec![
        header(format!("--- {old_label}")),
        header(format!("+++ {new_label}")),
    ];
    for group in diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let (old_start, new_start) = (first.old_range().start, first.new_range().start);
        let old_len = last.old_range().end - old_start;
        let new_len = last.new_range().end - new_start;
        rows.push(DiffRow {
            kind: DiffRowKind::HunkHeader,
            old_line: None,
            new_line: None,
            segments: vec![(
                false,
                format!(
                    "@@ -{},{} +{},{} @@",
                    first_line(old_start, old_len),
                    old_len,
                    first_line(new_start, new_len),
                    new_len
                ),
            )],
        });
        for op in &group {
            for change in diff.iter_inline_changes_deadline(op, Some(deadline)) {
                let kind = match change.tag() {
                    ChangeTag::Equal => DiffRowKind::Context,
                    ChangeTag::Delete => DiffRowKind::Removed,
                    ChangeTag::Insert => DiffRowKind::Added,
                };
                let mut segments: Vec<(bool, String)> = change
                    .iter_strings_lossy()
                    .map(|(changed, s)| (changed, s.trim_end_matches('\n').to_string()))
                    .filter(|(_, s)| !s.is_empty())
                    .collect();
                if segments.is_empty() {
                    segments.push((false, String::new()));
                }
                rows.push(DiffRow {
                    kind,
                    old_line: change.old_index().map(|i| i + 1),
                    new_line: change.new_index().map(|i| i + 1),
                    segments,
                });
            }
        }
    }
    rows
}

const REMOVED_WORD_BG: Color = Color::Rgb(80, 0, 0);
const ADDED_WORD_BG: Color = Color::Rgb(0, 60, 0);

/// Control characters other than tab would move the terminal cursor; a tab becomes four
/// spaces because the wrapper drops it.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\t' => "    ".to_string(),
            c if c.is_control() => '\u{FFFD}'.to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// `text` cut after `max` display columns.
fn cut(text: &str, max: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > max {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

fn digits(n: usize) -> usize {
    n.to_string().len()
}

/// Screen rows for `rows` at `width` columns: a gutter of old and new line numbers, a marker,
/// then the text wrapped to what is left. Headers are cut at the pane edge instead.
pub fn screen_rows(rows: &[DiffRow], width: u16) -> Vec<Line<'static>> {
    let number_width = rows
        .iter()
        .flat_map(|r| [r.old_line, r.new_line])
        .flatten()
        .map(digits)
        .max()
        .unwrap_or(1);
    let gutter_style = Style::default().fg(crate::logic::ui::MUTED);
    let number = |n: Option<usize>| match n {
        Some(n) => format!("{n:>number_width$}"),
        None => " ".repeat(number_width),
    };
    let blank_gutter = |bar: &str| {
        Span::styled(
            format!("{0} {0} {bar} ", " ".repeat(number_width)),
            gutter_style,
        )
    };
    let gutter_width = number_width * 2 + 4;
    let mut out = Vec::new();
    for row in rows {
        let text: String = row.segments.iter().map(|(_, s)| printable(s)).collect();
        let (base, marker) = match row.kind {
            DiffRowKind::FileHeader => (Style::default().add_modifier(Modifier::BOLD), None),
            DiffRowKind::HunkHeader => (Style::default().fg(Color::Cyan), None),
            DiffRowKind::Context => (Style::default(), Some(' ')),
            DiffRowKind::Removed => (Style::default().fg(Color::Red), Some('-')),
            DiffRowKind::Added => (Style::default().fg(Color::Green), Some('+')),
        };
        let Some(marker) = marker else {
            let room = (width as usize).saturating_sub(gutter_width);
            out.push(Line::from(vec![
                blank_gutter(" "),
                Span::styled(cut(&text, room), base),
            ]));
            continue;
        };
        let word_bg = if row.kind == DiffRowKind::Removed {
            REMOVED_WORD_BG
        } else {
            ADDED_WORD_BG
        };
        let spans: Vec<Span<'static>> = row
            .segments
            .iter()
            .map(|(changed, s)| {
                let style = if *changed {
                    base.bg(word_bg).add_modifier(Modifier::BOLD)
                } else {
                    base
                };
                Span::styled(printable(s), style)
            })
            .collect();
        let room = (width as usize).saturating_sub(gutter_width + 1) as u16;
        let mut wrapped = wrap_rows(&Text::from(Line::from(spans)), room);
        if wrapped.is_empty() {
            wrapped.push(Line::default());
        }
        for (i, body) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::with_capacity(body.spans.len() + 2);
            if i == 0 {
                spans.push(Span::styled(
                    format!("{} {} │ ", number(row.old_line), number(row.new_line)),
                    gutter_style,
                ));
                spans.push(Span::styled(marker.to_string(), base));
            } else {
                spans.push(blank_gutter("│"));
                spans.push(Span::raw(" "));
            }
            spans.extend(body.spans);
            out.push(Line::from(spans));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    fn text(row: &DiffRow) -> String {
        row.segments.iter().map(|(_, s)| s.as_str()).collect()
    }

    fn rows(old: &str, new: &str) -> Vec<DiffRow> {
        diff_rows(old, new, "old", "new", DIFF_TIMEOUT)
    }

    // ========================================
    // NORMALIZING
    // ========================================

    #[test]
    fn test_identical_texts_have_no_rows() {
        assert!(rows("a\nb\n", "a\nb\n").is_empty());
    }

    #[test]
    fn test_line_endings_and_final_newline_are_no_difference() {
        assert!(rows("a\r\nb\r\n", "a\nb").is_empty());
    }

    // ========================================
    // HUNKS
    // ========================================

    #[test]
    fn test_one_changed_line() {
        let old = numbered(20);
        let new = old.replace("line 12\n", "line twelve\n");
        let r = rows(&old, &new);
        assert_eq!(r[0].kind, DiffRowKind::FileHeader);
        assert_eq!(r[1].kind, DiffRowKind::FileHeader);
        assert_eq!(r[2].kind, DiffRowKind::HunkHeader);
        assert_eq!(text(&r[2]), "@@ -9,7 +9,7 @@");
        assert_eq!(r.len(), 3 + 3 + 2 + 3);
        for (i, line) in (9..=11).enumerate() {
            let row = &r[3 + i];
            assert_eq!(row.kind, DiffRowKind::Context);
            assert_eq!((row.old_line, row.new_line), (Some(line), Some(line)));
            assert_eq!(text(row), format!("line {line}"));
        }
        assert_eq!(r[6].kind, DiffRowKind::Removed);
        assert_eq!((r[6].old_line, r[6].new_line), (Some(12), None));
        assert_eq!(r[7].kind, DiffRowKind::Added);
        assert_eq!((r[7].old_line, r[7].new_line), (None, Some(12)));
        assert_eq!(text(&r[7]), "line twelve");
        for (i, line) in (13..=15).enumerate() {
            let row = &r[8 + i];
            assert_eq!(row.kind, DiffRowKind::Context);
            assert_eq!((row.old_line, row.new_line), (Some(line), Some(line)));
        }
    }

    #[test]
    fn test_two_far_changes_make_two_hunks() {
        let old = numbered(40);
        let new = old
            .replace("line 3\n", "changed 3\n")
            .replace("line 35\n", "changed 35\n");
        let r = rows(&old, &new);
        let hunks: Vec<String> = r
            .iter()
            .filter(|row| row.kind == DiffRowKind::HunkHeader)
            .map(text)
            .collect();
        assert_eq!(hunks, vec!["@@ -1,6 +1,6 @@", "@@ -32,7 +32,7 @@"]);
    }

    #[test]
    fn test_pure_addition_at_end() {
        let r = rows("a\n", "a\nb\n");
        let added = r.iter().find(|row| row.kind == DiffRowKind::Added).unwrap();
        assert_eq!((added.old_line, added.new_line), (None, Some(2)));
        assert_eq!(text(added), "b");
        assert_eq!(text(&r[2]), "@@ -1,1 +1,2 @@");
    }

    #[test]
    fn test_empty_old_side_starts_at_zero() {
        let r = rows("", "a\n");
        assert_eq!(text(&r[2]), "@@ -0,0 +1,1 @@");
    }

    #[test]
    fn test_empty_new_side_starts_at_zero() {
        let r = rows("a\n", "");
        assert_eq!(text(&r[2]), "@@ -1,1 +0,0 @@");
    }

    #[test]
    fn test_insertion_in_the_middle_numbers_both_sides() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let new = "a\nb\nc\nd\ne\nx\nf\ng\nh\ni\nj\n";
        let r = rows(old, new);
        assert_eq!(text(&r[2]), "@@ -3,6 +3,7 @@");
    }

    #[test]
    fn test_labels_in_file_headers() {
        let r = diff_rows(
            "a\n",
            "b\n",
            "notes.md  Nov 26 09:12",
            "notes.md  current",
            DIFF_TIMEOUT,
        );
        assert_eq!(
            r[0].segments,
            vec![(false, "--- notes.md  Nov 26 09:12".to_string())]
        );
        assert_eq!(
            r[1].segments,
            vec![(false, "+++ notes.md  current".to_string())]
        );
        assert_eq!((r[0].old_line, r[0].new_line), (None, None));
    }

    // ========================================
    // WORDS
    // ========================================

    #[test]
    fn test_changed_words_marked() {
        let r = rows("Ship part 1 by Friday\n", "Ship part 1 by Monday\n");
        let removed = r
            .iter()
            .find(|row| row.kind == DiffRowKind::Removed)
            .unwrap();
        let added = r.iter().find(|row| row.kind == DiffRowKind::Added).unwrap();
        assert!(removed.segments.contains(&(true, "Friday".to_string())));
        assert!(added.segments.contains(&(true, "Monday".to_string())));
        assert!(
            !removed
                .segments
                .iter()
                .any(|(changed, s)| *changed && s.contains("Ship"))
        );
        assert_eq!(text(removed), "Ship part 1 by Friday");
    }

    #[test]
    fn test_timeout_still_returns_valid_rows() {
        let old: String = (0..2000).map(|i| format!("old {i}\n")).collect();
        let new: String = (0..2000)
            .map(|i| format!("new {}\n", i * 7 % 2000))
            .collect();
        let r = diff_rows(&old, &new, "o", "n", Duration::ZERO);
        let old_seen: Vec<usize> = r.iter().filter_map(|row| row.old_line).collect();
        let new_seen: Vec<usize> = r.iter().filter_map(|row| row.new_line).collect();
        assert_eq!(old_seen, (1..=2000).collect::<Vec<_>>());
        assert_eq!(new_seen, (1..=2000).collect::<Vec<_>>());
    }

    #[test]
    fn test_diff_holds_one_deadline() {
        const WORDS: [&str; 40] = [
            "a", "be", "cat", "dog", "eel", "fox", "gnu", "hen", "ink", "jam", "kit", "log", "map",
            "net", "oak", "pen", "quo", "rat", "sun", "tea", "urn", "van", "web", "xi", "yak",
            "zip", "ant", "bee", "cow", "den", "elk", "fig", "gum", "hat", "ivy", "jar", "key",
            "lid", "mud", "nut",
        ];
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut old = String::new();
        let mut new = String::new();
        for _ in 0..6 {
            let tokens: Vec<&str> = (0..80_000).map(|_| WORDS[(next() % 40) as usize]).collect();
            let mut shuffled = tokens.clone();
            for i in (1..shuffled.len()).rev() {
                shuffled.swap(i, (next() % (i as u64 + 1)) as usize);
            }
            old.push_str(&tokens.join(" "));
            old.push_str("\nsame\n");
            new.push_str(&shuffled.join(" "));
            new.push_str("\nsame\n");
        }
        let start = std::time::Instant::now();
        let r = diff_rows(&old, &new, "o", "n", Duration::from_millis(200));
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_millis(2500), "took {elapsed:?}");
        let old_seen: Vec<usize> = r.iter().filter_map(|row| row.old_line).collect();
        let new_seen: Vec<usize> = r.iter().filter_map(|row| row.new_line).collect();
        assert_eq!(old_seen, (1..=12).collect::<Vec<_>>());
        assert_eq!(new_seen, (1..=12).collect::<Vec<_>>());
    }

    // ========================================
    // SCREEN ROWS
    // ========================================

    fn row_text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn friday_rows() -> Vec<DiffRow> {
        let old = format!(
            "{}Ship part 1 by Friday\n{}",
            "x\n".repeat(11),
            "y\n".repeat(3)
        );
        let new = old.replace("Friday", "Monday");
        rows(&old, &new)
    }

    fn find<'a>(lines: &'a [Line<'static>], needle: &str) -> &'a Line<'static> {
        lines
            .iter()
            .find(|l| row_text(l).contains(needle))
            .unwrap_or_else(|| panic!("no row with {needle}"))
    }

    #[test]
    fn test_gutter_and_marker() {
        let lines = screen_rows(&friday_rows(), 60);
        assert_eq!(
            row_text(find(&lines, "Friday")),
            "12    │ -Ship part 1 by Friday"
        );
        assert_eq!(
            row_text(find(&lines, "Monday")),
            "   12 │ +Ship part 1 by Monday"
        );
        assert_eq!(
            row_text(find(&lines, "@@")),
            format!("{}@@ -9,7 +9,7 @@", " ".repeat(8))
        );
    }

    #[test]
    fn test_colors() {
        let lines = screen_rows(&friday_rows(), 60);
        let span = |line: &Line<'static>, s: &str| -> Span<'static> {
            line.spans
                .iter()
                .find(|x| x.content.contains(s))
                .unwrap()
                .clone()
        };
        let removed = find(&lines, "Friday");
        let added = find(&lines, "Monday");
        assert_eq!(span(removed, "Ship").style.fg, Some(Color::Red));
        assert_eq!(span(added, "Ship").style.fg, Some(Color::Green));
        assert_eq!(span(find(&lines, "@@"), "@@").style.fg, Some(Color::Cyan));
        assert!(
            span(find(&lines, "--- old"), "---")
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(span(removed, "│").style.fg, Some(crate::logic::ui::MUTED));
        let friday = span(removed, "Friday");
        assert_eq!(friday.style.bg, Some(Color::Rgb(80, 0, 0)));
        assert!(friday.style.add_modifier.contains(Modifier::BOLD));
        let monday = span(added, "Monday");
        assert_eq!(monday.style.bg, Some(Color::Rgb(0, 60, 0)));
        assert!(monday.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn test_wrapped_line_has_blank_gutter() {
        let old = format!("{}a\n", "x\n".repeat(11));
        let new = format!("{}{}\n", "x\n".repeat(11), "word ".repeat(20).trim_end());
        let lines = screen_rows(&rows(&old, &new), 40);
        let start = lines
            .iter()
            .position(|l| row_text(l).starts_with("   12 │ +"))
            .unwrap();
        let next = row_text(&lines[start + 1]);
        assert!(next.starts_with("      │  "), "{next:?}");
        assert!(!next.starts_with("      │  +"));
        assert!(lines.iter().all(|l| row_text(l).chars().count() <= 40));
    }

    #[test]
    fn test_control_characters_replaced() {
        let lines = screen_rows(&rows("a\n", "a\u{1b}[31mb\tc\n"), 60);
        let t = row_text(find(&lines, "[31m"));
        assert!(t.contains("a\u{FFFD}[31mb"), "{t:?}");
        assert!(t.contains("b    c"), "{t:?}");
    }

    #[test]
    fn test_single_long_line_finishes() {
        let old = format!("{{\"a\":\"{}\"}}\n", "x".repeat(300_000));
        let new = old.replacen("xxxxx", "yyyyy", 1);
        let start = std::time::Instant::now();
        let lines = screen_rows(&rows(&old, &new), 80);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(lines.iter().all(|l| row_text(l).chars().count() <= 80));
    }

    #[test]
    fn test_narrow_width_does_not_panic() {
        let all = friday_rows();
        for width in 0..=12 {
            let _ = screen_rows(&all, width);
        }
    }
}
