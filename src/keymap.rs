//! Commands and their user-editable shortcuts.
//!
//! A binding is one or two key presses: "ctrl-s", or a chord like "ctrl-k ctrl-s".
//! A command can have any number of bindings. Saved as `command = keys` lines in
//! %APPDATA%\ki\keybindings.txt, one line per binding; `command =` means none.

use std::path::PathBuf;

use gpui::Keystroke;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    /// An installed extension's command, by its place in the list the extensions declare.
    Ext(u16),
    QuickOpen,
    Palette,
    Shortcuts,
    Settings,
    SettingsJson,
    ProjectSettings,
    ToggleSidebar,
    ToggleAgent,
    Save,
    CloseTab,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenFolder,
    AddFolder,
    Terminal,
    NewTerminal,
    SplitTerminal,
    Find,
    Replace,
    FindNext,
    FindPrev,
    GoToDefinition,
    GoToImplementation,
    GoToTypeDefinition,
    ShowCallers,
    RunTest,
    UserSnippets,
    FindReferences,
    FileHistory,
    Format,
    AddNextOccurrence,
    ToggleWordWrap,
    MarkdownPreview,
    SplitEditor,
    SingleEditor,
    SwitchBranch,
    StartDebug,
    CheckUpdates,
    StopDebug,
    PauseDebug,
    StepOver,
    StepInto,
    StepOut,
    ToggleBreakpoint,
    ShowDebug,
    SelectAllOccurrences,
    CaretAbove,
    CaretBelow,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    QuickFix,
    GoToSymbol,
    ProjectSymbol,
    SignatureHelp,
    Problems,
    Complete,
    Rename,
    NextTerminal,
    NextTab,
    PrevTab,
    PrevTerminal,
    CloseTerminal,
    ExternalTerminal,
    CargoRun,
    Reveal,
    Quit,
    ShowFiles,
    ShowSearch,
    ShowGit,
    ShowExtensions,
    Browser,
    NewFile,
    OpenFile,
    NewWindow,
    OpenRecent,
    SaveAs,
    SaveAll,
    RevertFile,
    ReopenWith,
    ReopenClosed,
    NavBack,
    NavForward,
    CloseAll,
    ToggleComment,
    DeleteLine,
    CopilotSignIn,
    CopilotSignOut,
    CopilotToggle,
    AiEdit,
    MoveLineUp,
    MoveLineDown,
    CopyLineUp,
    CopyLineDown,
    Duplicate,
    GoToLine,
    NextProblem,
    PrevProblem,
    About,
    SaveWorkspace,
    OpenWorkspace,
    RemoteWsl,
    RemoteClone,
    RemoteSsh,
    RemoteContainer,
    RemoteCodespace,
}

/// (command, id in the file, label, default bindings, description).
#[rustfmt::skip]
pub const COMMANDS: &[(Cmd, &str, &str, &[&str], &str)] = &[
    (Cmd::QuickOpen, "quick_open", "Go to file", &["ctrl-p"], "Find a file in the project by typing part of its name"),
    (Cmd::Palette, "command_palette", "Show all commands", &["ctrl-shift-p"], "Search every command by name and run it"),
    (Cmd::Settings, "settings", "Settings", &["ctrl-,"], "Open the settings: editor, appearance, terminal, files, code intelligence and shortcuts"),
    (Cmd::Shortcuts, "shortcuts", "Keyboard shortcuts", &["ctrl-k ctrl-s"], "Open this list to view and change shortcuts"),
    (Cmd::SettingsJson, "settings_json", "Open settings file (JSON)", &[], "Edit your settings.json directly"),
    (Cmd::ProjectSettings, "project_settings", "Open project settings (JSON)", &[], "This project's .ki/settings.json: values in it win over your own, for this folder only"),
    (Cmd::ToggleSidebar, "toggle_sidebar", "Toggle sidebar", &["ctrl-b"], "Show or hide the file list on the left"),
    (Cmd::ToggleAgent, "toggle_agent", "Toggle agent panel", &["ctrl-l"], "Show or hide the AI agent panel on the right"),
    (Cmd::Save, "save", "Save file", &["ctrl-s"], "Write the open file to disk"),
    (Cmd::CloseTab, "close_tab", "Close tab", &["ctrl-w"], "Close the open tab, asking first if it has unsaved changes"),
    (Cmd::Undo, "undo", "Undo", &["ctrl-z"], "Take back the last edit"),
    (Cmd::Redo, "redo", "Redo", &["ctrl-y", "ctrl-shift-z"], "Put back an edit you undid"),
    (Cmd::Copy, "copy", "Copy", &["ctrl-c"], "Copy the selection, or the whole line when nothing is selected"),
    (Cmd::Cut, "cut", "Cut", &["ctrl-x"], "Cut the selection, or the whole line when nothing is selected"),
    (Cmd::Paste, "paste", "Paste", &["ctrl-v"], "Insert the clipboard text at the cursor"),
    (Cmd::SelectAll, "select_all", "Select all", &["ctrl-a"], "Select the whole file"),
    (Cmd::ZoomIn, "zoom_in", "Zoom in", &["ctrl-=", "ctrl-+"], "Make text and the interface larger"),
    (Cmd::ZoomOut, "zoom_out", "Zoom out", &["ctrl--"], "Make text and the interface smaller"),
    (Cmd::ZoomReset, "zoom_reset", "Reset zoom", &["ctrl-0"], "Go back to the normal size"),
    (Cmd::OpenFolder, "open_folder", "Open folder", &["ctrl-o"], "Choose another project folder to work in"),
    (Cmd::AddFolder, "add_folder", "Add folder to workspace", &[], "Show another folder in the file tree, beside this project"),
    (Cmd::Terminal, "terminal", "Toggle terminal", &["ctrl-`"], "Show or hide the terminal under the editor"),
    (Cmd::Find, "find", "Find", &["ctrl-f"], "Find text in the open file"),
    (Cmd::Replace, "replace", "Replace", &["ctrl-h"], "Find text in the open file and replace it"),
    (Cmd::FindNext, "find_next", "Find next", &["f3"], "Go to the next match of the find bar's text"),
    (Cmd::FindPrev, "find_previous", "Find previous", &["shift-f3"], "Go to the previous match of the find bar's text"),
    (Cmd::GoToDefinition, "go_to_definition", "Go to definition", &["f12"], "Open the place where the name under the cursor is defined"),
    (Cmd::GoToImplementation, "go_to_implementation", "Go to implementations", &["ctrl-f12"], "The places that implement the trait, interface or method under the cursor"),
    (Cmd::GoToTypeDefinition, "go_to_type_definition", "Go to type definition", &[], "Open the definition of the type of the name under the cursor"),
    (Cmd::UserSnippets, "user_snippets", "Snippets: Edit your snippets", &[], "Open your snippets for this file's language: what you type and what it becomes"),
    (Cmd::RunTest, "run_test", "Run the test at the cursor", &[], "Run the test the cursor is in, in the terminal"),
    (Cmd::ShowCallers, "show_callers", "Show callers", &[], "Every function that calls the one under the cursor"),
    (Cmd::FindReferences, "find_references", "Find all references", &["shift-f12"], "List every place the name under the cursor is used"),
    (Cmd::FileHistory, "file_history", "Git: File history", &[], "List the commits that changed the open file"),
    (Cmd::SignatureHelp, "signature_help", "Parameter hints", &["ctrl-shift-space"], "Show the parameters of the call the cursor is in"),
    (Cmd::GoToSymbol, "go_to_symbol", "Go to symbol in file", &["ctrl-shift-o"], "Jump to a function, type or other name defined in the open file"),
    (Cmd::ProjectSymbol, "project_symbol", "Go to symbol in project", &["ctrl-t"], "Find a function, type or other name anywhere in the project"),
    (Cmd::QuickFix, "quick_fix", "Quick fix", &["ctrl-."], "Show fixes and refactors the language server offers at the cursor"),
    (Cmd::Fold, "fold", "Fold", &["ctrl-shift-["], "Hide the block the cursor is in"),
    (Cmd::Unfold, "unfold", "Unfold", &["ctrl-shift-]"], "Show the folded block at the cursor again"),
    (Cmd::FoldAll, "fold_all", "Fold all", &["ctrl-k ctrl-0"], "Fold every top-level block of the file"),
    (Cmd::UnfoldAll, "unfold_all", "Unfold all", &["ctrl-k ctrl-j"], "Show every folded block again"),
    (Cmd::CheckUpdates, "check_updates", "Check for updates", &[], "Look for a newer KI release"),
    (Cmd::StartDebug, "start_debug", "Start debugging / continue", &["f5"], "Debug this Cargo project, Python, JavaScript or TypeScript file, or launch.json; when paused, continue"),
    (Cmd::StopDebug, "stop_debug", "Stop debugging", &["shift-f5"], "End the program being debugged"),
    (Cmd::PauseDebug, "pause_debug", "Pause", &["f6"], "Pause the program being debugged"),
    (Cmd::StepOver, "step_over", "Step over", &["f10"], "Run the current line and pause on the next"),
    (Cmd::StepInto, "step_into", "Step into", &["f11"], "Go into the function called on this line"),
    (Cmd::StepOut, "step_out", "Step out", &["shift-f11"], "Run to the end of this function"),
    (Cmd::ToggleBreakpoint, "toggle_breakpoint", "Toggle breakpoint", &["f9"], "Pause here when debugging"),
    (Cmd::ShowDebug, "show_debug", "Run and debug", &["ctrl-shift-d"], "The debugger: call stack, variables, breakpoints, output"),
    (Cmd::SwitchBranch, "switch_branch", "Switch branch", &[], "Check out another git branch, or make a new one"),
    (Cmd::SplitEditor, "split_editor", "Split editor right", &["ctrl-\\"], "Open another file in a new pane to the right; split again for more"),
    (Cmd::SingleEditor, "single_editor", "Close other editor panes", &[], "Back to one editor pane (the files stay open as tabs)"),
    (Cmd::MarkdownPreview, "markdown_preview", "Markdown: Toggle preview", &["ctrl-shift-v"], "Show a markdown file rendered, or as text again"),
    (Cmd::ToggleWordWrap, "toggle_word_wrap", "Toggle word wrap", &["alt-z"], "Wrap long lines onto the next row, or let them run off the side"),
    (Cmd::AddNextOccurrence, "add_next_occurrence", "Add next occurrence", &["ctrl-d"], "Select the word, then add a cursor at each next place it appears"),
    (Cmd::SelectAllOccurrences, "select_all_occurrences", "Select all occurrences", &["ctrl-shift-l"], "Put a cursor on every place the selected text appears"),
    (Cmd::CaretAbove, "caret_above", "Add cursor above", &["ctrl-alt-up"], "Add a cursor on the line above"),
    (Cmd::CaretBelow, "caret_below", "Add cursor below", &["ctrl-alt-down"], "Add a cursor on the line below"),
    (Cmd::Format, "format", "Format document", &["shift-alt-f"], "Let the language server or a formatter extension tidy the open file"),
    (Cmd::Problems, "problems", "Problems", &["ctrl-shift-m"], "List the errors and warnings of the project"),
    (Cmd::Complete, "complete", "Suggest completions", &["ctrl-space"], "List names that can finish the word at the cursor"),
    (Cmd::Rename, "rename", "Rename symbol", &["f2"], "Rename the name under the cursor everywhere it is used"),
    (Cmd::SplitTerminal, "split_terminal", "Split terminal", &["ctrl-shift-5"], "Show two terminals side by side; click one to type in it"),
    (Cmd::NewTerminal, "new_terminal", "New terminal tab", &["ctrl-shift-`"], "Open another shell in a new tab of the terminal panel"),
    (Cmd::NextTab, "next_tab", "Next tab", &["ctrl-tab"], "Show the tab to the right in this pane"),
    (Cmd::PrevTab, "previous_tab", "Previous tab", &["ctrl-shift-tab"], "Show the tab to the left in this pane"),
    (Cmd::NextTerminal, "next_terminal", "Next terminal tab", &["ctrl-pagedown"], "Show the terminal tab to the right"),
    (Cmd::PrevTerminal, "prev_terminal", "Previous terminal tab", &["ctrl-pageup"], "Show the terminal tab to the left"),
    (Cmd::CloseTerminal, "close_terminal", "Close terminal tab", &["ctrl-shift-w"], "Stop the shell in the current terminal tab and close it"),
    (Cmd::ExternalTerminal, "external_terminal", "Open external terminal", &[], "Open a separate PowerShell window in the project folder"),
    (Cmd::CargoRun, "cargo_run", "Run cargo run", &[], "Build and run this Rust project in the terminal"),
    (Cmd::Reveal, "reveal", "Reveal in File Explorer", &[], "Show the project folder in File Explorer"),
    (Cmd::Quit, "quit", "Exit", &[], "Close KI, asking first about unsaved changes"),
    (Cmd::ShowFiles, "show_files", "Show files", &["ctrl-shift-e"], "Open the file list in the sidebar"),
    (Cmd::ShowSearch, "show_search", "Search in files", &["ctrl-shift-f"], "Find text in every file of the project"),
    (Cmd::ShowGit, "show_git", "Source control", &["ctrl-shift-g"], "See changed files, stage them, commit and push"),
    (Cmd::ShowExtensions, "show_extensions", "Extensions", &["ctrl-shift-x"], "Colour themes, icon themes and language support"),
    (Cmd::Browser, "open_browser", "Open browser", &[], "A browser tab for localhost and dev pages, beside your code"),
    (Cmd::NewFile, "new_file", "New file…", &["ctrl-n"], "Make a new file in the project and open it"),
    (Cmd::OpenFile, "open_file", "Open file…", &[], "Choose files to open in tabs"),
    (Cmd::NewWindow, "new_window", "New window", &["ctrl-shift-n"], "Open another KI window"),
    (Cmd::OpenRecent, "open_recent", "Open recent", &["ctrl-r"], "Switch to a folder you worked in before"),
    (Cmd::SaveAs, "save_as", "Save as…", &["ctrl-shift-s"], "Write the open file to a new name and open that"),
    (Cmd::SaveAll, "save_all", "Save all", &["ctrl-k s"], "Write every changed file to disk"),
    (Cmd::RevertFile, "revert_file", "Revert file", &[], "Throw away unsaved changes and read the file from disk again"),
    (Cmd::ReopenClosed, "reopen_closed", "Reopen closed tab", &["ctrl-shift-t"], "Open the tab closed last again, where its cursor was"),
    (Cmd::NavBack, "go_back", "Go back", &["alt-left"], "Back to where the cursor was before the last jump"),
    (Cmd::NavForward, "go_forward", "Go forward", &["alt-right"], "Forward again after going back"),
    (Cmd::ReopenWith, "reopen_with", "Reopen editor with…", &[], "Show the file in KI's text editor or an extension's editor"),
    (Cmd::CloseAll, "close_all", "Close all tabs", &["ctrl-k ctrl-w"], "Close every tab, asking first about unsaved changes"),
    (Cmd::ToggleComment, "toggle_comment", "Toggle line comment", &["ctrl-/"], "Comment the selected lines out, or back in"),
    (Cmd::CopilotSignIn, "copilot_sign_in", "Copilot: Sign in", &[], "Turn on AI completions with your GitHub account (Copilot Free works)"),
    (Cmd::CopilotSignOut, "copilot_sign_out", "Copilot: Sign out", &[], "Sign out of GitHub Copilot"),
    (Cmd::AiEdit, "ai_edit", "AI: Edit selection", &["ctrl-i"], "Describe a change: your coding agent rewrites the selection, or writes code at the cursor"),
    (Cmd::CopilotToggle, "copilot_toggle", "Copilot: Turn AI completions on or off", &[], "Stop or start GitHub Copilot's suggestions"),
    (Cmd::DeleteLine, "delete_line", "Delete line", &["ctrl-shift-k"], "Delete the selected lines, or the caret's"),
    (Cmd::MoveLineUp, "move_line_up", "Move line up", &["alt-up"], "Move the selected lines up one row"),
    (Cmd::MoveLineDown, "move_line_down", "Move line down", &["alt-down"], "Move the selected lines down one row"),
    (Cmd::CopyLineUp, "copy_line_up", "Copy line up", &["shift-alt-up"], "Copy the selected lines above themselves"),
    (Cmd::CopyLineDown, "copy_line_down", "Copy line down", &["shift-alt-down"], "Copy the selected lines below themselves"),
    (Cmd::Duplicate, "duplicate_selection", "Duplicate selection", &[], "Copy the selection right after itself, or the line below"),
    (Cmd::GoToLine, "go_to_line", "Go to line…", &["ctrl-g"], "Jump to a line (and column) of the open file"),
    (Cmd::NextProblem, "next_problem", "Next problem", &["f8"], "Jump to the next error or warning"),
    (Cmd::PrevProblem, "previous_problem", "Previous problem", &["shift-f8"], "Jump to the previous error or warning"),
    (Cmd::About, "about", "About KI", &[], "Which KI version this is"),
    (Cmd::SaveWorkspace, "save_workspace", "Save workspace as…", &[], "Write the project and its added folders to a .code-workspace file (VS Code reads it too)"),
    (Cmd::RemoteWsl, "remote_wsl", "Remote: Open folder in WSL…", &[], "Work in a WSL distribution's files, with its shell in the terminal"),
    (Cmd::RemoteClone, "remote_clone", "Remote: Clone repository…", &[], "git clone a repository from a URL and open it"),
    (Cmd::RemoteSsh, "remote_ssh", "Remote: Connect to host via SSH…", &[], "Open an SSH session to a host; with SSHFS-Win installed, its files too"),
    (Cmd::RemoteContainer, "remote_container", "Remote: Reopen in dev container", &[], "Start this project's .devcontainer and open a shell inside it"),
    (Cmd::RemoteCodespace, "remote_codespace", "Remote: Connect to codespace…", &[], "Open a shell in one of your GitHub codespaces (needs the gh CLI)"),
    (Cmd::OpenWorkspace, "open_workspace", "Open workspace from file…", &[], "Open a .code-workspace file: its first folder as the project, the rest added beside it"),
];

const MODS: &[(&str, &str)] = &[
    ("ctrl-", "Ctrl"),
    ("alt-", "Alt"),
    ("shift-", "Shift"),
    ("win-", "Win"),
];

/// Bindings per command, indexed like COMMANDS.
#[derive(Clone, PartialEq, Debug)]
pub struct Keymap {
    keys: Vec<Vec<String>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            keys: COMMANDS
                .iter()
                .map(|c| c.3.iter().map(|k| canon(k)).collect())
                .collect(),
        }
    }
}

/// A binding with each press's modifiers in the order a key press is written in
/// (`stroke`): "shift-alt-f" becomes "alt-shift-f", so it matches when pressed.
pub fn canon(keys: &str) -> String {
    keys.split_whitespace()
        .map(|press| {
            let (mut mods, key) = split(press);
            // A shifted symbol (Windows sends Ctrl Shift 5 as Ctrl %) is Shift and its key.
            const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
            const BASE: &str = "`1234567890-=[]\\;',./";
            let key = match SHIFTED.chars().position(|c| key.len() == 1 && key.starts_with(c)) {
                Some(i) => {
                    if !mods.contains(&"shift-") {
                        mods.push("shift-");
                    }
                    BASE.chars().nth(i).unwrap().to_string()
                }
                None => key.to_string(),
            };
            mods.sort_by_key(|m| MODS.iter().position(|(p, _)| p == m));
            mods.concat() + &key
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// True when one binding would shadow the other: equal, or one is the
/// first press of the other's chord.
fn clash(a: &str, b: &str) -> bool {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    long == short || long.starts_with(&format!("{short} "))
}

impl Keymap {
    pub fn file() -> PathBuf {
        crate::settings::config_dir().join("keybindings.txt")
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::file()).unwrap_or_default())
    }

    pub fn save(&self) -> std::io::Result<()> {
        let f = Self::file();
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(f, self.to_text())
    }

    /// Defaults, replaced per command by its `id = keys` lines.
    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        let mut seen = vec![false; COMMANDS.len()];
        for line in text.lines() {
            let Some((id, keys)) = line.split_once('=') else {
                continue;
            };
            let Some(i) = COMMANDS.iter().position(|c| c.1 == id.trim()) else {
                continue;
            };
            if !std::mem::replace(&mut seen[i], true) {
                m.keys[i].clear();
            }
            let keys = canon(&keys.to_lowercase());
            if !keys.is_empty() {
                m.keys[i].push(keys);
            }
        }
        m
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from(
            "# KI keyboard shortcuts. Edit in the app (Keyboard shortcuts) or here.\n\
             # One line per shortcut; a chord is two presses: ctrl-k ctrl-s\n",
        );
        for (c, keys) in COMMANDS.iter().zip(&self.keys) {
            if keys.is_empty() {
                s += &format!("{} =\n", c.1);
            }
            for k in keys {
                s += &format!("{} = {}\n", c.1, k);
            }
        }
        s
    }

    fn ix(cmd: Cmd) -> usize {
        COMMANDS.iter().position(|c| c.0 == cmd).unwrap()
    }

    pub fn get(&self, cmd: Cmd) -> &[String] {
        // Extension commands (Cmd::Ext) have no row of their own.
        match COMMANDS.iter().position(|c| c.0 == cmd) {
            Some(i) => &self.keys[i],
            None => &[],
        }
    }

    pub fn is_default(&self, cmd: Cmd) -> bool {
        self.get(cmd)
            .iter()
            .cloned()
            .eq(COMMANDS[Self::ix(cmd)].3.iter().map(|k| canon(k)))
    }

    /// Adds `keys` to `cmd`, taking them from any command they clash with.
    /// Returns the other commands that lost a binding.
    pub fn add(&mut self, cmd: Cmd, keys: &str) -> Vec<Cmd> {
        let keys = &canon(keys);
        let mut lost = vec![];
        for (i, list) in self.keys.iter_mut().enumerate() {
            let before = list.len();
            list.retain(|k| !clash(k, keys));
            if list.len() < before && COMMANDS[i].0 != cmd {
                lost.push(COMMANDS[i].0);
            }
        }
        self.keys[Self::ix(cmd)].push(keys.to_string());
        lost
    }

    pub fn remove(&mut self, cmd: Cmd, keys: &str) {
        let keys = canon(keys);
        self.keys[Self::ix(cmd)].retain(|k| *k != keys);
    }

    pub fn reset(&mut self, cmd: Cmd) -> Vec<Cmd> {
        let i = Self::ix(cmd);
        self.keys[i].clear();
        COMMANDS[i]
            .3
            .iter()
            .flat_map(|k| self.add(cmd, k))
            .collect()
    }

    pub fn lookup(&self, keys: &str) -> Option<Cmd> {
        self.keys
            .iter()
            .position(|list| list.iter().any(|k| k == keys))
            .map(|i| COMMANDS[i].0)
    }

    /// True when `keys` is the first press of some chord.
    pub fn is_prefix(&self, keys: &str) -> bool {
        let p = format!("{keys} ");
        self.keys.iter().flatten().any(|k| k.starts_with(&p))
    }
}

/// "ctrl-shift-p" style text for a key press, or None for a bare modifier.
pub fn stroke(k: &Keystroke) -> Option<String> {
    if matches!(
        k.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function" | ""
    ) {
        return None;
    }
    let m = &k.modifiers;
    let mut s = String::new();
    for (on, p) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.shift, "shift-"),
        (m.platform, "win-"),
    ] {
        if on {
            s += p;
        }
    }
    Some(canon(&(s + &k.key)))
}

/// True when a press can start a shortcut without stealing normal typing.
pub fn bindable(stroke: &str) -> bool {
    let (mods, key) = split(stroke);
    let fkey = key.len() > 1 && key.starts_with('f') && key[1..].parse::<u8>().is_ok();
    fkey || mods
        .iter()
        .any(|&m| m == "ctrl-" || m == "alt-" || m == "win-")
}

fn split(keys: &str) -> (Vec<&'static str>, &str) {
    let mut rest = keys;
    let mut mods = vec![];
    'outer: loop {
        for (p, _) in MODS {
            if rest.len() > p.len() && rest.starts_with(p) {
                mods.push(*p);
                rest = &rest[p.len()..];
                continue 'outer;
            }
        }
        return (mods, rest);
    }
}

/// "ctrl-shift-p" -> ["Ctrl", "Shift", "P"].
pub fn pretty_stroke(keys: &str) -> Vec<String> {
    let (mods, key) = split(keys);
    let mut v: Vec<String> = mods
        .iter()
        .map(|m| MODS.iter().find(|x| x.0 == *m).unwrap().1.to_string())
        .collect();
    let key = match key {
        "" => return vec![],
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    };
    v.push(key);
    v
}

/// "ctrl-k ctrl-s" -> "Ctrl K, Ctrl S".
pub fn pretty(binding: &str) -> String {
    binding
        .split(' ')
        .map(|s| pretty_stroke(s).join(" "))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_match_however_modifiers_are_written() {
        assert_eq!(canon("shift-alt-f"), "alt-shift-f");
        assert_eq!(canon("shift-ctrl-k  ctrl-s"), "ctrl-shift-k ctrl-s");
        let m = Keymap::default();
        assert_eq!(m.lookup("alt-shift-f"), Some(Cmd::Format));
        assert_eq!(m.lookup("alt-shift-up"), Some(Cmd::CopyLineUp));
        assert!(Keymap::parse("format = shift-alt-g").lookup("alt-shift-g") == Some(Cmd::Format));
        assert!(m.is_default(Cmd::Format));
    }

    #[test]
    fn file_round_trips_and_overrides_defaults() {
        let mut m = Keymap::default();
        m.add(Cmd::CargoRun, "f5");
        m.add(Cmd::CargoRun, "ctrl-k r");
        m.remove(Cmd::Undo, "ctrl-z");
        let back = Keymap::parse(&m.to_text());
        assert_eq!(back, m);
        assert_eq!(back.get(Cmd::CargoRun), ["f5", "ctrl-k r"]);
        assert_eq!(back.lookup("ctrl-z"), None);
        let one = Keymap::parse("save = ctrl-shift-s\nsave = f2\n");
        assert_eq!(one.get(Cmd::Save), ["ctrl-shift-s", "f2"]);
        assert_eq!(one.get(Cmd::Redo), ["ctrl-y", "ctrl-shift-z"]);
    }

    #[test]
    fn adding_takes_clashing_keys_from_others() {
        let mut m = Keymap::default();
        assert_eq!(m.add(Cmd::CargoRun, "ctrl-p"), [Cmd::QuickOpen]);
        assert!(m.get(Cmd::QuickOpen).is_empty());
        assert_eq!(m.lookup("ctrl-p"), Some(Cmd::CargoRun));
        // A plain ctrl-k would make the ctrl-k ctrl-s chord unreachable.
        assert!(m.add(Cmd::Reveal, "ctrl-k").contains(&Cmd::Shortcuts));
        assert!(m.get(Cmd::Shortcuts).is_empty());
        assert!(m.reset(Cmd::Shortcuts).contains(&Cmd::Reveal));
        assert!(m.is_default(Cmd::Shortcuts));
    }

    #[test]
    fn chords() {
        let m = Keymap::default();
        assert!(m.is_prefix("ctrl-k"));
        assert!(!m.is_prefix("ctrl-p"));
        assert_eq!(m.lookup("ctrl-k ctrl-s"), Some(Cmd::Shortcuts));
        assert_eq!(pretty("ctrl-k ctrl-s"), "Ctrl K, Ctrl S");
    }

    #[test]
    fn names_and_rules() {
        assert_eq!(pretty_stroke("ctrl--"), ["Ctrl", "-"]);
        assert_eq!(
            pretty_stroke("ctrl-shift-pageup"),
            ["Ctrl", "Shift", "Page Up"]
        );
        assert_eq!(pretty_stroke("f5"), ["F5"]);
        assert!(bindable("ctrl-k") && bindable("f12") && bindable("alt-left"));
        assert!(!bindable("k") && !bindable("shift-k") && !bindable("f"));
    }
}

#[test]
fn shifted_digits_match_their_digit() {
    let k = Keystroke::parse("ctrl-%").unwrap();
    assert_eq!(stroke(&k).as_deref(), Some("ctrl-shift-5"));
    assert_eq!(canon("ctrl-+"), "ctrl-shift-=");
    assert_eq!(canon("ctrl-~"), "ctrl-shift-`");
    assert_eq!(canon("ctrl-shift-p"), "ctrl-shift-p");
}
