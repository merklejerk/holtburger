use std::fmt;
use std::io::{self, IsTerminal};

use crossterm::{Command, execute, terminal::SetTitle};

use crate::state::AppState;

const APP_TITLE: &str = "Holtburger";

/// Xterm window title stack push (CSI 22;0 t); no-op on legacy WinAPI consoles.
struct PushTitleStack;

impl Command for PushTitleStack {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[22;0t")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Xterm window title stack pop (CSI 23;0 t); no-op on legacy WinAPI consoles.
struct PopTitleStack;

impl Command for PopTitleStack {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[23;0t")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

fn sanitize_title_segment(value: &str) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Formats the terminal window title, leading with active character and account identity
/// so multiple TUI sessions stay distinguishable in narrow terminal tabs and taskbars.
pub fn format_window_title(account_name: Option<&str>, player_name: Option<&str>) -> String {
    let account = account_name.and_then(sanitize_title_segment);
    let player = player_name.and_then(sanitize_title_segment);

    match (player, account) {
        (Some(player), Some(account)) => format!("{player} ({account}) — {APP_TITLE}"),
        (Some(player), None) => format!("{player} — {APP_TITLE}"),
        (None, Some(account)) => format!("{account} — {APP_TITLE}"),
        (None, None) => APP_TITLE.to_string(),
    }
}

fn app_window_title(app_state: &AppState) -> String {
    let player_name = app_state
        .game_option()
        .and_then(|game| game.data.character_name.as_deref());
    format_window_title(Some(app_state.account_name.as_str()), player_name)
}

/// Owns the terminal window title for a TUI process, pushing the prior title on creation
/// and restoring it on drop (including early bootstrap or runtime errors).
pub struct TerminalTitleGuard {
    enabled: bool,
    last_title: Option<String>,
}

impl TerminalTitleGuard {
    pub fn new(account_name: &str) -> Self {
        let enabled = io::stdout().is_terminal();
        if !enabled {
            return Self {
                enabled: false,
                last_title: None,
            };
        }
        let title = format_window_title(Some(account_name), None);
        let _ = execute!(io::stdout(), PushTitleStack, SetTitle(&title));
        Self {
            enabled: true,
            last_title: Some(title),
        }
    }

    pub fn sync_app(&mut self, app_state: &AppState) {
        if !self.enabled {
            return;
        }
        let title = app_window_title(app_state);
        if self.last_title.as_deref() == Some(title.as_str()) {
            return;
        }
        let _ = execute!(io::stdout(), SetTitle(&title));
        self.last_title = Some(title);
    }
}

impl Drop for TerminalTitleGuard {
    fn drop(&mut self) {
        if self.enabled {
            let _ = execute!(io::stdout(), PopTitleStack);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_identity_first_window_titles() {
        assert_eq!(
            format_window_title(Some("myacct"), None),
            "myacct — Holtburger"
        );
        assert_eq!(
            format_window_title(Some("myacct"), Some("Mira")),
            "Mira (myacct) — Holtburger"
        );
        assert_eq!(format_window_title(None, Some("Mira")), "Mira — Holtburger");
        assert_eq!(format_window_title(None, None), "Holtburger");
    }

    #[test]
    fn strips_terminal_control_characters_from_title_segments() {
        assert_eq!(
            format_window_title(Some("my\x07acct\x1b"), Some("Mi\nra\u{9c}")),
            "Mira (myacct) — Holtburger"
        );
        assert_eq!(
            format_window_title(Some(" \x07\x1b "), Some("   ")),
            "Holtburger"
        );
    }

    #[test]
    fn emits_xterm_title_stack_push_osc_title_and_pop() {
        let mut output = Vec::new();
        execute!(
            &mut output,
            PushTitleStack,
            SetTitle("Mira (myacct) — Holtburger"),
            PopTitleStack
        )
        .unwrap();

        let rendered = String::from_utf8(output).unwrap();
        assert_eq!(
            rendered,
            "\x1b[22;0t\x1b]0;Mira (myacct) — Holtburger\x07\x1b[23;0t"
        );
    }
}
