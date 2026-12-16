//! Every user-facing action has a stable id. Menus, the command palette and
//! the keymap all refer to these ids, so any action can be rebound.

pub struct CommandDef {
    pub id: &'static str,
    pub label: &'static str,
}

macro_rules! commands {
    ($($id:literal => $label:literal),* $(,)?) => {
        pub const COMMANDS: &[CommandDef] = &[$(CommandDef { id: $id, label: $label }),*];
    };
}

commands! {
    "file.new" => "File: New File",
    "file.open" => "File: Open File…",
    "file.save" => "File: Save",
    "file.save_as" => "File: Save As…",
    "file.save_all" => "File: Save All",
    "file.close" => "File: Close Tab",
    "project.open" => "Project: Open Folder…",
    "project.refresh" => "Project: Refresh Tree",
    "project.close" => "Project: Close",
    "palette.open" => "Show Command Palette",
    "navigate.file" => "Navigate: Go to File…",
    "navigate.symbol" => "Navigate: Go to Symbol in File…",
    "navigate.line" => "Navigate: Go to Line…",
    "navigate.definition" => "Navigate: Go to Definition",
    "navigate.references" => "Navigate: Find References",
    "search.in_files" => "Search: Find in Files…",
    "find.open" => "Find: Find in File…",
    "find.replace" => "Find: Replace in File…",
    "find.next" => "Find: Next Match",
    "find.prev" => "Find: Previous Match",
    "refactor.rename" => "Refactor: Rename Symbol…",
    "editor.complete" => "Editor: Trigger Completion",
    "editor.format" => "Editor: Reformat File",
    "editor.code_actions" => "Editor: Show Quick Fixes / Actions",
    "navigate.workspace_symbol" => "Navigate: Go to Symbol in Project…",
    "editor.hover" => "Editor: Quick Documentation",
    "editor.duplicate_line" => "Editor: Duplicate Line",
    "editor.undo" => "Editor: Undo",
    "debug.file" => "Debug: Debug Current File",
    "debug.listen" => "Debug: Start/Stop Listening for Xdebug",
    "debug.resume" => "Debug: Resume",
    "debug.step_over" => "Debug: Step Over",
    "debug.step_into" => "Debug: Step Into",
    "debug.step_out" => "Debug: Step Out",
    "debug.stop" => "Debug: Stop",
    "debug.toggle_breakpoint" => "Debug: Toggle Breakpoint",
    "view.terminal" => "View: Terminal",
    "view.git" => "View: Git",
    "view.debug" => "View: Debugger",
    "git.commit" => "Git: Commit…",
    "git.refresh" => "Git: Refresh Status",
    "terminal.restart" => "Terminal: Restart",
    "editor.redo" => "Editor: Redo",
    "editor.add_caret_above" => "Editor: Add Caret Above",
    "editor.add_caret_below" => "Editor: Add Caret Below",
    "editor.select_next_occurrence" => "Editor: Add Next Occurrence to Selection",
    "editor.select_all_occurrences" => "Editor: Select All Occurrences",
    "editor.delete_line" => "Editor: Delete Line",
    "editor.toggle_comment" => "Editor: Toggle Line Comment",
    "php.run" => "PHP: Run Current File",
    "php.lint" => "PHP: Lint Current File (php -l)",
    "lsp.restart" => "Language Server: Restart",
    "view.project_panel" => "View: Toggle Project Panel",
    "view.structure_panel" => "View: Toggle Structure Panel",
    "view.bottom_panel" => "View: Toggle Bottom Panel",
    "view.status_bar" => "View: Toggle Status Bar",
    "view.menu_bar" => "View: Toggle Menu Bar",
    "view.zoom_in" => "View: Zoom In",
    "view.zoom_out" => "View: Zoom Out",
    "view.zoom_reset" => "View: Reset Zoom",
    "view.next_tab" => "View: Next Tab",
    "view.prev_tab" => "View: Previous Tab",
    "settings.open" => "Settings: Open Settings",
    "settings.edit_file" => "Settings: Edit settings.toml",
    "settings.open_themes" => "Settings: Open Themes Folder",
    "settings.reload" => "Settings: Reload Configuration",
    "app.quit" => "Quit",
}

pub fn label(id: &str) -> &'static str {
    COMMANDS.iter().find(|c| c.id == id).map_or("", |c| c.label)
}
