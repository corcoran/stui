use crate::api::SystemStatus;
use crate::model::syncthing::ConnectionState;
use crate::ui::icons::IconRenderer;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

/// Format uptime seconds into human-readable string (e.g., "3d 15h", "15h 44m", "44m 30s")
fn format_uptime(seconds: u64) -> String {
    crate::logic::formatting::format_uptime(seconds)
}

/// Format human-readable size (4-character alignment, e.g., "1.2K", "5.3M", " 128G")
fn format_human_size(size: u64) -> String {
    crate::logic::formatting::format_human_size(size)
}

/// Format transfer rate (bytes/sec) into human-readable string
fn format_transfer_rate(bytes_per_sec: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    if bytes_per_sec < KB {
        format!("{:.0}B/s", bytes_per_sec)
    } else if bytes_per_sec < MB {
        format!("{:.1}K/s", bytes_per_sec / KB)
    } else if bytes_per_sec < GB {
        format!("{:.1}M/s", bytes_per_sec / MB)
    } else {
        format!("{:.2}G/s", bytes_per_sec / GB)
    }
}

/// Render connection status span based on connection state
fn render_connection_status(state: &ConnectionState, icons: &IconRenderer) -> Vec<Span<'static>> {
    let dot = icons.connection_dot(state);
    match state {
        ConnectionState::Connected => {
            vec![
                Span::styled(
                    format!("{} Connected", dot),
                    Style::default().fg(Color::Green),
                ),
                Span::raw(" | "),
            ]
        }
        ConnectionState::Connecting {
            attempt,
            next_retry_secs,
            ..
        } => {
            let text = if *attempt > 1 {
                format!(
                    "{} Connecting (attempt {}, next: {}s) ",
                    dot, attempt, next_retry_secs
                )
            } else {
                format!("{} Connecting... ", dot)
            };
            vec![
                Span::styled(text, Style::default().fg(Color::Yellow)),
                Span::raw("| "),
            ]
        }
        ConnectionState::Disconnected { message, .. } => {
            // Show raw error message for tech-savvy audience
            vec![
                Span::styled(
                    format!("{} {} ", dot, message),
                    Style::default().fg(Color::Red),
                ),
                Span::raw("| "),
            ]
        }
    }
}

/// Render the system info bar at the top of the screen
#[allow(clippy::too_many_arguments)]
pub fn render_system_bar(
    f: &mut Frame,
    area: Rect,
    connection_state: &ConnectionState,
    system_status: Option<&SystemStatus>,
    device_name: Option<&str>,
    local_state_summary: (u64, u64, u64), // (files, dirs, bytes)
    last_transfer_rates: Option<(f64, f64)>, // (download, upload) in bytes/sec
    version: Option<&str>,
    icons: &IconRenderer,
) {
    let dot = icons.connection_dot(connection_state);
    let system_line = if let (true, Some(sys_status)) = (
        matches!(connection_state, ConnectionState::Connected),
        system_status,
    ) {
        // Only show full system info when connected AND have status
        let uptime_str = format_uptime(sys_status.uptime);
        let (total_files, total_dirs, total_bytes) = local_state_summary;

        let mut spans = render_connection_status(connection_state, icons);
        spans.push(Span::raw(device_name.unwrap_or("Unknown")));
        if let Some(version) = version {
            spans.push(Span::raw(format!(" · Syncthing {}", version)));
        }
        spans.push(Span::raw(" | "));
        spans.push(Span::styled("Up:", Style::default().fg(Color::Yellow)));
        spans.push(Span::raw(format!(" {}", uptime_str)));

        // Add local state (use trimmed size to avoid padding)
        let size_str = format_human_size(total_bytes).trim().to_string();
        spans.push(Span::raw(" | "));
        spans.push(Span::styled("Local:", Style::default().fg(Color::Yellow)));
        spans.push(Span::raw(format!(
            " {} files, {} dirs, {}",
            total_files, total_dirs, size_str
        )));

        // Add rates if available (display pre-calculated rates)
        if let Some((in_rate, out_rate)) = last_transfer_rates {
            spans.push(Span::raw(" | "));
            spans.push(Span::styled("↓", Style::default().fg(Color::Yellow)));
            spans.push(Span::raw(format_transfer_rate(in_rate)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled("↑", Style::default().fg(Color::Yellow)));
            spans.push(Span::raw(format_transfer_rate(out_rate)));
        }

        Line::from(spans)
    } else {
        // No system status yet - show connection state and error
        let spans = match connection_state {
            ConnectionState::Disconnected { message, .. } => {
                // Show error message (no device name since we're not connected)
                vec![Span::styled(
                    format!("{} {}", dot, message),
                    Style::default().fg(Color::Red),
                )]
            }
            ConnectionState::Connecting {
                attempt,
                last_error,
                next_retry_secs,
            } => {
                let mut spans = vec![];

                // Show connecting status
                let text = if *attempt > 1 {
                    format!(
                        "{} Connecting (attempt {}, next: {}s)",
                        dot, attempt, next_retry_secs
                    )
                } else {
                    format!("{} Connecting...", dot)
                };
                spans.push(Span::styled(text, Style::default().fg(Color::Yellow)));

                // Show last error if available
                if let Some(err) = last_error {
                    spans.push(Span::raw(" | "));
                    spans.push(Span::styled(
                        err.clone(),
                        Style::default().fg(Color::Yellow),
                    ));
                }

                spans
            }
            ConnectionState::Connected => {
                // Connected but no system status - still loading
                let mut spans = vec![Span::styled(
                    format!("{} Connected", dot),
                    Style::default().fg(Color::Green),
                )];

                if let Some(name) = device_name {
                    spans.push(Span::raw(" | "));
                    spans.push(Span::raw(name));
                }

                spans.push(Span::raw(" | Loading..."));
                spans
            }
        };

        Line::from(spans)
    };

    let system_widget = Paragraph::new(system_line)
        .block(Block::default().borders(Borders::ALL).title("System"))
        .style(Style::default().fg(Color::Gray));

    f.render_widget(system_widget, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::{IconMode, IconTheme};
    use ratatui::{Terminal, backend::TestBackend};

    fn text_row(version: Option<&str>) -> String {
        row_for(&ConnectionState::Connected, true, version, IconMode::Emoji)
    }

    fn row_for(
        state: &ConnectionState,
        with_status: bool,
        version: Option<&str>,
        mode: IconMode,
    ) -> String {
        let icons = IconRenderer::new(mode, IconTheme::default());
        let status = SystemStatus {
            my_id: "MLCMR7B".to_string(),
            uptime: 1500,
            start_time: String::new(),
            tilde: None,
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 3)).unwrap();
        terminal
            .draw(|f| {
                render_system_bar(
                    f,
                    f.area(),
                    state,
                    with_status.then_some(&status),
                    Some("laptop"),
                    (42, 9, 1024),
                    None,
                    version,
                    &icons,
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.width)
            .map(|x| buf[(x, 1)].symbol().to_string())
            .collect()
    }

    #[test]
    fn test_system_bar_shows_syncthing_version() {
        let row = text_row(Some("v2.1.7"));
        assert!(row.contains("laptop · Syncthing v2.1.7 |"), "{}", row);
    }

    #[test]
    fn test_system_bar_without_version_is_unchanged() {
        let row = text_row(None);
        assert!(row.contains("laptop | Up:"), "{}", row);
        assert!(!row.contains("Syncthing"), "{}", row);
    }

    #[test]
    fn test_system_bar_emoji_mode_keeps_green_emoji() {
        let row = text_row(None);
        assert!(row.contains("🟢"), "{}", row);
    }

    #[test]
    fn test_system_bar_nerd_font_mode_uses_circle_glyph() {
        let connecting = ConnectionState::Connecting {
            attempt: 1,
            last_error: None,
            next_retry_secs: 1,
        };
        let disconnected = ConnectionState::Disconnected {
            error_type: crate::logic::errors::ErrorType::Other,
            message: "refused".to_string(),
        };
        for (state, with_status, text) in [
            (
                &ConnectionState::Connected,
                true,
                "\u{F111} Connected | laptop",
            ),
            (
                &ConnectionState::Connected,
                false,
                "\u{F111} Connected | laptop",
            ),
            (&connecting, false, "\u{F111} Connecting..."),
            (&disconnected, false, "\u{F111} refused"),
        ] {
            let row = row_for(state, with_status, None, IconMode::NerdFont);
            assert!(row.contains(text), "{:?} missing in {:?}", text, row);
            for emoji in ["🟢", "🟡", "🔴"] {
                assert!(!row.contains(emoji), "{}", row);
            }
        }
    }
}
