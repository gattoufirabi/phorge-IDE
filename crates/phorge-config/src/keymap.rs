use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// A key chord such as `Ctrl+Shift+P`. `Ctrl` means Cmd on macOS.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Shortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Key name, as understood by the UI toolkit (`P`, `F12`, `Space`, ...).
    pub key: String,
}

impl FromStr for Shortcut {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut sc = Self {
            ctrl: false,
            shift: false,
            alt: false,
            key: String::new(),
        };
        for part in s.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "cmd" | "control" => sc.ctrl = true,
                "shift" => sc.shift = true,
                "alt" | "option" => sc.alt = true,
                "" => return Err(format!("empty key in shortcut `{s}`")),
                _ if !sc.key.is_empty() => return Err(format!("shortcut `{s}` has two keys")),
                _ => part.clone_into(&mut sc.key),
            }
        }
        if sc.key.is_empty() {
            return Err(format!("shortcut `{s}` has no key"));
        }
        Ok(sc)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        f.write_str(&self.key)
    }
}

/// Command id -> shortcut. Built from the defaults plus user overrides.
#[derive(Debug, Clone, Default)]
pub struct Keymap {
    pub bindings: BTreeMap<String, Shortcut>,
}

impl Keymap {
    /// Merges user overrides over the defaults; returns the keymap and any
    /// invalid entries so the UI can report them instead of failing.
    pub fn build(overrides: &BTreeMap<String, String>) -> (Self, Vec<String>) {
        let mut bindings: BTreeMap<String, Shortcut> = default_keymap()
            .iter()
            .map(|(cmd, sc)| {
                (
                    (*cmd).to_owned(),
                    sc.parse().expect("default shortcuts are valid"),
                )
            })
            .collect();
        let mut errors = Vec::new();
        for (cmd, sc) in overrides {
            if sc.trim().is_empty() {
                bindings.remove(cmd);
                continue;
            }
            match sc.parse() {
                Ok(sc) => {
                    bindings.insert(cmd.clone(), sc);
                }
                Err(e) => errors.push(format!("keymap `{cmd}`: {e}")),
            }
        }
        (Self { bindings }, errors)
    }

    pub fn shortcut_for(&self, command: &str) -> Option<&Shortcut> {
        self.bindings.get(command)
    }
}

/// Defaults modelled on familiar IDE conventions.
pub fn default_keymap() -> &'static [(&'static str, &'static str)] {
    &[
        ("file.new", "Ctrl+N"),
        ("file.open", "Ctrl+O"),
        ("file.save", "Ctrl+S"),
        ("file.save_all", "Ctrl+Shift+S"),
        ("file.close", "Ctrl+W"),
        ("project.open", "Ctrl+Shift+O"),
        ("palette.open", "Ctrl+Shift+P"),
        ("navigate.file", "Ctrl+P"),
        ("navigate.symbol", "Ctrl+R"),
        ("navigate.definition", "F12"),
        ("navigate.references", "Alt+F7"),
        ("navigate.workspace_symbol", "Ctrl+T"),
        ("editor.format", "Ctrl+Alt+L"),
        ("editor.code_actions", "Alt+Enter"),
        ("navigate.line", "Ctrl+G"),
        ("search.in_files", "Ctrl+Shift+F"),
        ("find.open", "Ctrl+F"),
        ("find.replace", "Ctrl+H"),
        ("find.next", "F3"),
        ("find.prev", "Shift+F3"),
        ("refactor.rename", "Shift+F6"),
        ("editor.complete", "Ctrl+Space"),
        ("editor.hover", "Ctrl+Q"),
        ("editor.duplicate_line", "Ctrl+D"),
        ("editor.delete_line", "Ctrl+Y"),
        ("editor.toggle_comment", "Ctrl+Slash"),
        ("editor.move_line_up", "Alt+Shift+ArrowUp"),
        ("editor.move_line_down", "Alt+Shift+ArrowDown"),
        ("editor.fold", "Ctrl+Shift+Minus"),
        ("editor.unfold", "Ctrl+Shift+Plus"),
        ("editor.fold_all", "Alt+Shift+Minus"),
        ("editor.unfold_all", "Alt+Shift+Plus"),
        ("view.word_wrap", "Alt+Z"),
        ("navigate.back", "Ctrl+Alt+ArrowLeft"),
        ("navigate.forward", "Ctrl+Alt+ArrowRight"),
        ("navigate.recent", "Ctrl+E"),
        ("editor.add_caret_above", "Ctrl+Alt+ArrowUp"),
        ("editor.add_caret_below", "Ctrl+Alt+ArrowDown"),
        ("editor.select_next_occurrence", "Alt+J"),
        ("editor.select_all_occurrences", "Ctrl+Alt+Shift+J"),
        ("php.run", "Ctrl+Shift+F10"),
        ("run.last_configuration", "Shift+F10"),
        ("debug.file", "Shift+F9"),
        ("debug.resume", "F9"),
        ("debug.step_over", "F8"),
        ("debug.step_into", "F7"),
        ("debug.step_out", "Shift+F8"),
        ("debug.stop", "Ctrl+F2"),
        ("debug.toggle_breakpoint", "Ctrl+F8"),
        ("debug.edit_breakpoint", "Ctrl+Shift+F8"),
        ("view.terminal", "Alt+F12"),
        ("view.git", "Alt+9"),
        ("view.framework", "Alt+6"),
        ("view.database", "Alt+3"),
        ("db.execute", "Ctrl+Enter"),
        ("view.tests", "Alt+8"),
        ("test.run_at_cursor", "Ctrl+Alt+T"),
        ("test.run_file", "Ctrl+Alt+Shift+T"),
        ("view.debug", "Alt+5"),
        ("git.commit", "Ctrl+K"),
        ("git.push", "Ctrl+Shift+K"),
        ("git.blame", "Alt+Shift+B"),
        ("navigate.implementation", "Ctrl+Alt+B"),
        ("editor.parameter_info", "Ctrl+Shift+Space"),
        ("editor.insert_template", "Ctrl+J"),
        ("php.analyse", "Ctrl+Alt+Shift+A"),
        ("php.lint", "Ctrl+Shift+L"),
        ("view.project_panel", "Alt+1"),
        ("view.structure_panel", "Alt+7"),
        ("view.bottom_panel", "Alt+4"),
        ("view.ai", "Alt+2"),
        ("view.zoom_in", "Ctrl+Plus"),
        ("view.zoom_out", "Ctrl+Minus"),
        ("view.next_tab", "Alt+ArrowRight"),
        ("view.prev_tab", "Alt+ArrowLeft"),
        ("settings.open", "Ctrl+Comma"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_display_round_trip() {
        let sc: Shortcut = "shift+ctrl+p".parse().unwrap();
        assert_eq!(sc.to_string(), "Ctrl+Shift+p");
        assert!("Ctrl+".parse::<Shortcut>().is_err());
        assert!("Ctrl+A+B".parse::<Shortcut>().is_err());
    }

    #[test]
    fn overrides_replace_unbind_and_report_errors() {
        let mut o = BTreeMap::new();
        o.insert("palette.open".into(), "Ctrl+Shift+A".into());
        o.insert("file.close".into(), String::new());
        o.insert("file.save".into(), "Ctrl+".into());
        let (km, errors) = Keymap::build(&o);
        assert_eq!(km.shortcut_for("palette.open").unwrap().key, "A");
        assert!(km.shortcut_for("file.close").is_none());
        assert_eq!(km.shortcut_for("file.save").unwrap().key, "S");
        assert_eq!(errors.len(), 1);
    }
}
