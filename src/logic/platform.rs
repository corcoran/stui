//! Terminal detection that ratatui-image does not cover.

use ratatui_image::picker::ProtocolType;

/// Graphics protocol to use when ratatui-image's `auto` detection returned
/// half-blocks but the terminal supports a graphics protocol.
///
/// ratatui-image skips its graphics queries whenever `KONSOLE_VERSION` is set,
/// which also hits kitty started from a Konsole shell (the variable is inherited).
/// Konsole gets iTerm2: it shows ratatui-image's Kitty unicode placeholders as
/// stray characters. Konsole sets `TERM=xterm-256color`; other terminals launched
/// from it set their own `TERM`, so they keep half-blocks.
pub fn protocol_override(
    detected: ProtocolType,
    env: impl Fn(&str) -> Option<String>,
) -> Option<ProtocolType> {
    if detected != ProtocolType::Halfblocks {
        return None;
    }
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    let term = env("TERM").unwrap_or_default();

    if set("TMUX") {
        return None;
    }
    if set("KITTY_WINDOW_ID") || term == "xterm-kitty" {
        return Some(ProtocolType::Kitty);
    }
    if set("KONSOLE_VERSION") && (term == "xterm-256color" || term.starts_with("konsole")) {
        return Some(ProtocolType::Iterm2);
    }
    None
}

/// Terminal named by its XTVERSION reply
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalName {
    ITerm2,
    WezTerm,
    Kitty,
    Tmux,
    Other,
}

/// The text of the XTVERSION reply (`DCS > | text ST`) in `reply`
pub fn xtversion_text(reply: &[u8]) -> Option<String> {
    let start = find(reply, b"\x1bP>|")? + 4;
    let len = find(&reply[start..], b"\x1b\\")?;
    Some(String::from_utf8_lossy(&reply[start..start + len]).into_owned())
}

pub fn terminal_name(text: &str) -> TerminalName {
    if text.starts_with("iTerm2") {
        TerminalName::ITerm2
    } else if text.starts_with("WezTerm") {
        TerminalName::WezTerm
    } else if text.starts_with("kitty") {
        TerminalName::Kitty
    } else if text.starts_with("tmux") {
        TerminalName::Tmux
    } else {
        TerminalName::Other
    }
}

/// Whether `reply` holds a primary device attributes answer (`CSI ? params c`), which every
/// terminal sends, so a query that ends with it can stop reading there
pub fn has_device_attributes(reply: &[u8]) -> bool {
    let mut rest = reply;
    while let Some(i) = find(rest, b"\x1b[?") {
        rest = &rest[i + 3..];
        let params = rest
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b';')
            .count();
        if rest.get(params) == Some(&b'c') {
            return true;
        }
    }
    false
}

/// iTerm2's cell size in whole pixels, rounded down, from its
/// `OSC 1337 ; ReportCellSize=height;width[;scale] ST` reply: the sizes are in points, and scale
/// (pixels per point, 2 on Retina) is missing before iTerm2 3.2. A cell counted larger than it is
/// makes iTerm2 give an image more cells than the pane has.
pub fn iterm2_cell_pixels(reply: &[u8]) -> Option<(u16, u16)> {
    let start = find(reply, b"\x1b]1337;ReportCellSize=")? + 22;
    let rest = &reply[start..];
    let end = rest.iter().position(|b| *b == 0x07 || *b == 0x1b)?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let mut values = text.split(';').map(|v| v.trim().parse::<f64>().ok());
    let height = values.next()??;
    let width = values.next()??;
    let scale = values.next().flatten().unwrap_or(1.0);
    let pixels = |points: f64| (points * scale).floor();
    let (w, h) = (pixels(width), pixels(height));
    (w >= 1.0 && h >= 1.0 && w <= f64::from(u16::MAX) && h <= f64::from(u16::MAX))
        .then_some((w as u16, h as u16))
}

/// Protocol for `image_protocol: auto` when it differs from ratatui-image's detection. The
/// terminal's XTVERSION name decides first, because it arrives over SSH, where the variables
/// ratatui-image reads to find iTerm2 and WezTerm are usually missing; WezTerm gets iTerm2's
/// protocol because it draws ratatui-image's Kitty placeholders wrongly. Without a usable
/// name, `protocol_override` decides.
pub fn auto_protocol(
    detected: ProtocolType,
    name: Option<TerminalName>,
    env: impl Fn(&str) -> Option<String>,
) -> Option<ProtocolType> {
    let wanted = match name {
        Some(TerminalName::ITerm2 | TerminalName::WezTerm) => ProtocolType::Iterm2,
        Some(TerminalName::Kitty) => ProtocolType::Kitty,
        Some(TerminalName::Tmux | TerminalName::Other) | None => {
            return protocol_override(detected, env);
        }
    };
    (wanted != detected).then_some(wanted)
}

/// Whether the terminal is iTerm2: by its XTVERSION name, else by the variables iTerm2 sets.
/// ratatui-image measures iTerm2's cells in points, and an image sized with them shows at half
/// size on a Retina screen, so stui asks iTerm2 for its cell size.
pub fn is_iterm2(name: Option<TerminalName>, env: impl Fn(&str) -> Option<String>) -> bool {
    match name {
        Some(TerminalName::ITerm2) => true,
        Some(_) => false,
        None => {
            env("TERM_PROGRAM").is_some_and(|v| v.contains("iTerm"))
                || env("LC_TERMINAL").is_some_and(|v| v.contains("iTerm"))
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    // ========================================
    // KITTY OVERRIDE
    // ========================================

    #[test]
    fn test_konsole_gets_iterm2() {
        let env = env_of(&[("KONSOLE_VERSION", "260803"), ("TERM", "xterm-256color")]);
        assert_eq!(
            protocol_override(ProtocolType::Halfblocks, env),
            Some(ProtocolType::Iterm2)
        );
    }

    #[test]
    fn test_kitty_started_from_konsole_gets_kitty() {
        let env = env_of(&[
            ("KONSOLE_VERSION", "260803"),
            ("KITTY_WINDOW_ID", "1"),
            ("TERM", "xterm-kitty"),
        ]);
        assert_eq!(
            protocol_override(ProtocolType::Halfblocks, env),
            Some(ProtocolType::Kitty)
        );
    }

    #[test]
    fn test_other_terminal_started_from_konsole_keeps_halfblocks() {
        for term in ["alacritty", "foot", "xterm-ghostty", "linux"] {
            let env = env_of(&[("KONSOLE_VERSION", "260803"), ("TERM", term)]);
            assert_eq!(
                protocol_override(ProtocolType::Halfblocks, env),
                None,
                "TERM={term}"
            );
        }
    }

    #[test]
    fn test_tmux_keeps_library_result() {
        let env = env_of(&[
            ("KONSOLE_VERSION", "260803"),
            ("TERM", "xterm-256color"),
            ("TMUX", "/tmp/tmux-1000/default,1,0"),
        ]);
        assert_eq!(protocol_override(ProtocolType::Halfblocks, env), None);
    }

    #[test]
    fn test_detected_protocol_is_kept() {
        let env = env_of(&[("KONSOLE_VERSION", "260803"), ("TERM", "xterm-256color")]);
        for detected in [
            ProtocolType::Kitty,
            ProtocolType::Sixel,
            ProtocolType::Iterm2,
        ] {
            assert_eq!(protocol_override(detected, &env), None);
        }
    }

    #[test]
    fn test_plain_terminal_keeps_halfblocks() {
        let env = env_of(&[("TERM", "xterm-256color")]);
        assert_eq!(protocol_override(ProtocolType::Halfblocks, env), None);
        let empty = env_of(&[("KONSOLE_VERSION", ""), ("TERM", "xterm-256color")]);
        assert_eq!(protocol_override(ProtocolType::Halfblocks, empty), None);
    }

    // ========================================
    // TERMINAL REPLIES
    // ========================================

    #[test]
    fn test_xtversion_text_read_from_reply() {
        let reply = b"\x1bP>|iTerm2 3.6.9\x1b\\\x1b[?62;4c";
        assert_eq!(xtversion_text(reply).as_deref(), Some("iTerm2 3.6.9"));
        let noisy = b"x\x1b[?1;2c\x1bP>|kitty(0.45.0)\x1b\\";
        assert_eq!(xtversion_text(noisy).as_deref(), Some("kitty(0.45.0)"));
    }

    #[test]
    fn test_xtversion_text_missing_or_unfinished() {
        assert_eq!(xtversion_text(b"\x1b[?62;22c"), None);
        assert_eq!(xtversion_text(b"\x1bP>|iTerm2 3.6"), None);
        assert_eq!(xtversion_text(b""), None);
    }

    #[test]
    fn test_terminal_name_from_xtversion_text() {
        assert_eq!(terminal_name("iTerm2 3.6.9"), TerminalName::ITerm2);
        assert_eq!(terminal_name("kitty(0.45.0)"), TerminalName::Kitty);
        assert_eq!(
            terminal_name("WezTerm 20240203-110809-5046fc22"),
            TerminalName::WezTerm
        );
        assert_eq!(terminal_name("tmux 3.4"), TerminalName::Tmux);
        assert_eq!(terminal_name("foot(1.16.2)"), TerminalName::Other);
    }

    #[test]
    fn test_device_attributes_reply_seen() {
        assert!(has_device_attributes(b"\x1bP>|kitty\x1b\\\x1b[?62;4;22c"));
        assert!(has_device_attributes(b"\x1b[?1;2c"));
        assert!(!has_device_attributes(b"\x1bP>|kitty\x1b\\"));
        assert!(!has_device_attributes(b"\x1b[?62;4"));
        assert!(!has_device_attributes(b"\x1b[62c"));
    }

    #[test]
    fn test_iterm2_cell_pixels_scales_points() {
        let retina = b"\x1b]1337;ReportCellSize=15.0;7.0;2.0\x07\x1b[?62c";
        assert_eq!(iterm2_cell_pixels(retina), Some((14, 30)));
        let st = b"\x1b]1337;ReportCellSize=15;7;2\x1b\\";
        assert_eq!(iterm2_cell_pixels(st), Some((14, 30)));
        let fractional = b"\x1b]1337;ReportCellSize=16.5;7.5;2\x07";
        assert_eq!(iterm2_cell_pixels(fractional), Some((15, 33)));
    }

    #[test]
    fn test_iterm2_cell_pixels_round_down() {
        // A cell drawn wider than it is makes iTerm2 give the image more cells than the pane has
        let spaced = b"\x1b]1337;ReportCellSize=15.66;7.83;2\x07";
        assert_eq!(iterm2_cell_pixels(spaced), Some((15, 31)));
    }

    #[test]
    fn test_iterm2_cell_pixels_without_scale_is_points() {
        let old = b"\x1b]1337;ReportCellSize=15.0;7.0\x07";
        assert_eq!(iterm2_cell_pixels(old), Some((7, 15)));
    }

    #[test]
    fn test_iterm2_cell_pixels_rejects_bad_replies() {
        assert_eq!(iterm2_cell_pixels(b"\x1b[?62c"), None);
        assert_eq!(
            iterm2_cell_pixels(b"\x1b]1337;ReportCellSize=abc;7\x07"),
            None
        );
        assert_eq!(
            iterm2_cell_pixels(b"\x1b]1337;ReportCellSize=0;0;2\x07"),
            None
        );
        assert_eq!(iterm2_cell_pixels(b"\x1b]1337;ReportCellSize=15;7"), None);
    }

    // ========================================
    // AUTO PROTOCOL FROM THE TERMINAL'S NAME
    // ========================================

    #[test]
    fn test_iterm2_and_wezterm_get_iterm2_protocol() {
        let env = env_of(&[("TERM", "xterm-256color")]);
        for (name, detected) in [
            (TerminalName::ITerm2, ProtocolType::Sixel),
            (TerminalName::ITerm2, ProtocolType::Halfblocks),
            (TerminalName::WezTerm, ProtocolType::Kitty),
        ] {
            assert_eq!(
                auto_protocol(detected, Some(name), &env),
                Some(ProtocolType::Iterm2),
                "{name:?} {detected:?}"
            );
        }
        assert_eq!(
            auto_protocol(ProtocolType::Iterm2, Some(TerminalName::ITerm2), &env),
            None
        );
    }

    #[test]
    fn test_kitty_name_gets_kitty_protocol() {
        let env = env_of(&[("TERM", "xterm-256color")]);
        assert_eq!(
            auto_protocol(ProtocolType::Halfblocks, Some(TerminalName::Kitty), &env),
            Some(ProtocolType::Kitty)
        );
        assert_eq!(
            auto_protocol(ProtocolType::Kitty, Some(TerminalName::Kitty), &env),
            None
        );
    }

    #[test]
    fn test_unnamed_terminal_keeps_env_override() {
        let konsole = env_of(&[("KONSOLE_VERSION", "260803"), ("TERM", "xterm-256color")]);
        for name in [None, Some(TerminalName::Other), Some(TerminalName::Tmux)] {
            assert_eq!(
                auto_protocol(ProtocolType::Halfblocks, name, &konsole),
                Some(ProtocolType::Iterm2),
                "{name:?}"
            );
        }
        let plain = env_of(&[("TERM", "xterm-256color")]);
        assert_eq!(
            auto_protocol(ProtocolType::Sixel, Some(TerminalName::Other), &plain),
            None
        );
    }

    #[test]
    fn test_is_iterm2_by_name_then_env() {
        let plain = env_of(&[("TERM", "xterm-256color")]);
        assert!(is_iterm2(Some(TerminalName::ITerm2), &plain));
        let lc = env_of(&[("LC_TERMINAL", "iTerm2")]);
        assert!(is_iterm2(None, &lc));
        let program = env_of(&[("TERM_PROGRAM", "iTerm.app")]);
        assert!(is_iterm2(None, &program));
        assert!(!is_iterm2(Some(TerminalName::WezTerm), &lc));
        assert!(!is_iterm2(Some(TerminalName::Tmux), &lc));
        assert!(!is_iterm2(None, &plain));
    }
}
