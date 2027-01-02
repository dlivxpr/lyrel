//! Kitty keyboard protocol (CSI-u) incremental keybinding table for `RioTerminalSurface`.
//!
//! Only active when the running program has negotiated non-zero Kitty keyboard
//! flags (`CSI > flags u` / `CSI = flags ; mode u`) and the terminal holds focus.
//! Deliberately excludes OS-reserved keystrokes and Lyrel panel-level shortcuts
//! (`Ctrl+Shift+C/V/F`, `Ctrl+J`, `Mod+B`, `Mod+J`, `Alt+Tab`, `Ctrl+Escape`).

/// `REPORT_ALL_KEYS_AS_ESC` (flag bit 3, value 8) in the Kitty keyboard protocol.
pub const KITTY_FLAG_REPORT_ALL_KEYS_AS_ESC: u8 = 8;

/// A Kitty CSI-u keybinding specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KittyKeyBinding {
    /// NSH keystroke string (e.g. `"shift+enter"`).
    pub keystroke: String,
    /// Encoded escape sequence sent via `onData`.
    pub sequence: String,
    /// Whether pressing this key should clear the hidden IME input (Enter variants).
    pub clears_input: bool,
}

/// Modifier prefixes paired with their Kitty/xterm modifier parameter `m`
/// (`1 + shift(1) + alt(2) + ctrl(4)`).
const MODIFIERS: [(&str, u8); 7] = [
    ("shift+", 2),
    ("alt+", 3),
    ("shift+alt+", 4),
    ("ctrl+", 5),
    ("ctrl+shift+", 6),
    ("ctrl+alt+", 7),
    ("ctrl+shift+alt+", 8),
];

/// Returns incremental `over_focused` keybindings for the active Kitty keyboard
/// protocol `flags` (`0` = disabled).
pub fn kitty_csi_u_bindings(flags: u8, apple: bool) -> Vec<KittyKeyBinding> {
    if flags == 0 {
        return Vec::new();
    }

    let report_all = (flags & KITTY_FLAG_REPORT_ALL_KEYS_AS_ESC) != 0;
    let mut out = Vec::new();

    // Unmodified Escape is disambiguated as `CSI 27 u` whenever any Kitty flag is active.
    out.push(KittyKeyBinding {
        keystroke: "escape".to_owned(),
        sequence: "\x1b[27u".to_owned(),
        clears_input: false,
    });

    // When REPORT_ALL_KEYS_AS_ESC (8) is active, unmodified Enter, Tab, and Backspace
    // are also encoded in CSI-u form.
    if report_all {
        out.push(KittyKeyBinding {
            keystroke: "enter".to_owned(),
            sequence: "\x1b[13u".to_owned(),
            clears_input: true,
        });
        out.push(KittyKeyBinding {
            keystroke: "tab".to_owned(),
            sequence: "\x1b[9u".to_owned(),
            clears_input: false,
        });
        out.push(KittyKeyBinding {
            keystroke: "backspace".to_owned(),
            sequence: "\x1b[127u".to_owned(),
            clears_input: false,
        });
    }

    // Modified Enter (13), Tab (9), Backspace (127), and Escape (27).
    for (prefix, m) in MODIFIERS {
        // Enter: all modifier combos (most notably Shift+Enter -> \x1b[13;2u).
        out.push(KittyKeyBinding {
            keystroke: format!("{prefix}enter"),
            sequence: format!("\x1b[13;{m}u"),
            clears_input: true,
        });

        // Tab: skip Alt+Tab / Shift+Alt+Tab so OS window switching is never stolen.
        if !matches!(prefix, "alt+" | "shift+alt+") {
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}tab"),
                sequence: format!("\x1b[9;{m}u"),
                clears_input: false,
            });
        }

        // Backspace: all modifier combos.
        out.push(KittyKeyBinding {
            keystroke: format!("{prefix}backspace"),
            sequence: format!("\x1b[127;{m}u"),
            clears_input: false,
        });

        // Escape: skip Ctrl+Escape on non-Apple desktops (Windows Start menu).
        if apple || prefix != "ctrl+" {
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}escape"),
                sequence: format!("\x1b[27;{m}u"),
                clears_input: false,
            });
        }

        // Modified navigation/arrow keys: `CSI 1 ; m <final>` (also fixes Alt+Left / Alt+Right
        // which `nsh_base::Terminal` otherwise sends as readline `ESC b` / `ESC f`).
        for (key, suffix) in [
            ("up", 'A'),
            ("down", 'B'),
            ("right", 'C'),
            ("left", 'D'),
            ("home", 'H'),
            ("end", 'F'),
        ] {
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}{key}"),
                sequence: format!("\x1b[1;{m}{suffix}"),
                clears_input: false,
            });
        }

        // Modified editing/paging keys: `CSI <code_num> ; m ~`
        // (skip Ctrl+Alt+Delete on non-Apple desktops).
        for (key, code_num) in [
            ("insert", 2u8),
            ("delete", 3),
            ("pageup", 5),
            ("pagedown", 6),
        ] {
            if key == "delete" && !apple && prefix == "ctrl+alt+" {
                continue;
            }
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}{key}"),
                sequence: format!("\x1b[{code_num};{m}~"),
                clears_input: false,
            });
        }

        // Modified F1..F4 (`CSI 1 ; m P/Q/S`; Kitty disambiguates F3 as `CSI 13 ; m ~` to avoid
        // colliding with Cursor Position Report `CSI row ; col R`).
        // Skip Alt+F4 on non-Apple desktops (OS window-close shortcut).
        for (key, suffix) in [("f1", 'P'), ("f2", 'Q'), ("f4", 'S')] {
            if key == "f4" && !apple && prefix == "alt+" {
                continue;
            }
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}{key}"),
                sequence: format!("\x1b[1;{m}{suffix}"),
                clears_input: false,
            });
        }
        out.push(KittyKeyBinding {
            keystroke: format!("{prefix}f3"),
            sequence: format!("\x1b[13;{m}~"),
            clears_input: false,
        });

        // Modified F5..F12: `CSI <code_num> ; m ~`.
        for (key, code_num) in [
            ("f5", 15u8),
            ("f6", 17),
            ("f7", 18),
            ("f8", 19),
            ("f9", 20),
            ("f10", 21),
            ("f11", 23),
            ("f12", 24),
        ] {
            out.push(KittyKeyBinding {
                keystroke: format!("{prefix}{key}"),
                sequence: format!("\x1b[{code_num};{m}~"),
                clears_input: false,
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::keymap::Keystroke;
    use nsh_core::platform::Os;
    use std::collections::HashSet;

    fn find_seq(flags: u8, apple: bool, keystroke: &str) -> Option<String> {
        kitty_csi_u_bindings(flags, apple)
            .into_iter()
            .find(|b| b.keystroke == keystroke)
            .map(|b| b.sequence)
    }

    #[test]
    fn zero_flags_returns_no_kitty_bindings() {
        assert!(kitty_csi_u_bindings(0, false).is_empty());
        assert!(kitty_csi_u_bindings(0, true).is_empty());
    }

    #[test]
    fn disambiguate_flag_encodes_modified_enter_tab_backspace_escape_and_arrows() {
        for apple in [false, true] {
            // Shift+Enter and modified Enter variants
            assert_eq!(
                find_seq(1, apple, "shift+enter").as_deref(),
                Some("\x1b[13;2u")
            );
            assert_eq!(
                find_seq(1, apple, "alt+enter").as_deref(),
                Some("\x1b[13;3u")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+enter").as_deref(),
                Some("\x1b[13;5u")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+shift+enter").as_deref(),
                Some("\x1b[13;6u")
            );
            // Unmodified Enter stays standard \r unless REPORT_ALL_KEYS_AS_ESC (8) is set
            assert_eq!(find_seq(1, apple, "enter"), None);
            assert_eq!(find_seq(8, apple, "enter").as_deref(), Some("\x1b[13u"));

            // Modified Tab (never Alt+Tab)
            assert_eq!(
                find_seq(1, apple, "shift+tab").as_deref(),
                Some("\x1b[9;2u")
            );
            assert_eq!(find_seq(1, apple, "ctrl+tab").as_deref(), Some("\x1b[9;5u"));
            assert_eq!(find_seq(1, apple, "alt+tab"), None);
            assert_eq!(find_seq(8, apple, "tab").as_deref(), Some("\x1b[9u"));

            // Modified Backspace
            assert_eq!(
                find_seq(1, apple, "shift+backspace").as_deref(),
                Some("\x1b[127;2u")
            );
            assert_eq!(
                find_seq(1, apple, "alt+backspace").as_deref(),
                Some("\x1b[127;3u")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+backspace").as_deref(),
                Some("\x1b[127;5u")
            );
            assert_eq!(
                find_seq(8, apple, "backspace").as_deref(),
                Some("\x1b[127u")
            );

            // Escape (disambiguated as CSI 27 u) and modified Escape
            assert_eq!(find_seq(1, apple, "escape").as_deref(), Some("\x1b[27u"));
            assert_eq!(
                find_seq(1, apple, "shift+escape").as_deref(),
                Some("\x1b[27;2u")
            );

            // Modified arrows including Alt+Left / Alt+Right (overriding readline ESC b/f)
            assert_eq!(find_seq(1, apple, "alt+left").as_deref(), Some("\x1b[1;3D"));
            assert_eq!(
                find_seq(1, apple, "alt+right").as_deref(),
                Some("\x1b[1;3C")
            );
            assert_eq!(find_seq(1, apple, "shift+up").as_deref(), Some("\x1b[1;2A"));
            assert_eq!(
                find_seq(1, apple, "ctrl+down").as_deref(),
                Some("\x1b[1;5B")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+home").as_deref(),
                Some("\x1b[1;5H")
            );
            assert_eq!(
                find_seq(1, apple, "shift+end").as_deref(),
                Some("\x1b[1;2F")
            );

            // Modified Delete, Insert, PageUp, PageDown
            assert_eq!(
                find_seq(1, apple, "shift+insert").as_deref(),
                Some("\x1b[2;2~")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+delete").as_deref(),
                Some("\x1b[3;5~")
            );
            assert_eq!(
                find_seq(1, apple, "shift+pageup").as_deref(),
                Some("\x1b[5;2~")
            );
            assert_eq!(
                find_seq(1, apple, "alt+pagedown").as_deref(),
                Some("\x1b[6;3~")
            );
            if !apple {
                assert_eq!(find_seq(1, apple, "ctrl+alt+delete"), None);
            }

            // Modified F1..F12 (including Kitty-disambiguated F3 and non-Apple Alt+F4 guard)
            assert_eq!(find_seq(1, apple, "shift+f1").as_deref(), Some("\x1b[1;2P"));
            assert_eq!(find_seq(1, apple, "ctrl+f2").as_deref(), Some("\x1b[1;5Q"));
            assert_eq!(find_seq(1, apple, "alt+f3").as_deref(), Some("\x1b[13;3~"));
            assert_eq!(find_seq(1, apple, "shift+f4").as_deref(), Some("\x1b[1;2S"));
            if !apple {
                assert_eq!(find_seq(1, apple, "alt+f4"), None);
            } else {
                assert_eq!(find_seq(1, apple, "alt+f4").as_deref(), Some("\x1b[1;3S"));
            }
            assert_eq!(find_seq(1, apple, "ctrl+f5").as_deref(), Some("\x1b[15;5~"));
            assert_eq!(
                find_seq(1, apple, "shift+f6").as_deref(),
                Some("\x1b[17;2~")
            );
            assert_eq!(find_seq(1, apple, "alt+f7").as_deref(), Some("\x1b[18;3~"));
            assert_eq!(find_seq(1, apple, "ctrl+f8").as_deref(), Some("\x1b[19;5~"));
            assert_eq!(
                find_seq(1, apple, "shift+f9").as_deref(),
                Some("\x1b[20;2~")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+f10").as_deref(),
                Some("\x1b[21;5~")
            );
            assert_eq!(
                find_seq(1, apple, "ctrl+shift+f11").as_deref(),
                Some("\x1b[23;6~")
            );
            assert_eq!(find_seq(1, apple, "alt+f12").as_deref(), Some("\x1b[24;3~"));
        }
    }

    #[test]
    fn every_kitty_binding_parses_is_unique_not_reserved_and_avoids_panel_shortcuts() {
        let forbidden = [
            "ctrl+shift+c",
            "ctrl+shift+v",
            "ctrl+shift+f",
            "ctrl+j",
            "ctrl+b",
            "cmd+j",
            "cmd+b",
            "alt+tab",
        ];
        for (apple, os) in [(false, Os::Windows), (false, Os::Linux), (true, Os::MacOs)] {
            for flags in [1u8, 9u8, 31u8] {
                let mut seen = HashSet::new();
                for binding in kitty_csi_u_bindings(flags, apple) {
                    assert!(
                        !forbidden.contains(&binding.keystroke.as_str()),
                        "binding {} collides with reserved/panel shortcut",
                        binding.keystroke
                    );
                    let stroke =
                        Keystroke::parse_with(&binding.keystroke, apple).unwrap_or_else(|err| {
                            panic!("invalid keystroke {}: {err}", binding.keystroke)
                        });
                    assert!(
                        stroke.reserved(os).is_none(),
                        "{} is OS-reserved on {os:?}",
                        binding.keystroke
                    );
                    assert!(
                        seen.insert(stroke),
                        "duplicate keystroke {} for flags={flags}",
                        binding.keystroke
                    );
                }
            }
        }
    }
}
