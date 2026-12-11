# KI Design — v2 "Floating workspace"

Operate-mode desktop app. Colours from **Cursor Dark**; structure after **T3 Code**: a flush sidebar on the canvas, the editor as one rounded card, popovers for actions, and an agent panel that can be shown or hidden. Accessibility first: 14px type, 30px rows, visible focus rings, everything reachable by keyboard, Ctrl +/- zoom.

Tokens: `src/theme.rs`. Spec: `design/ki-ui-v2.src.html` (`node design/build-spec.mjs ki-ui-v2`), frames in `design/v2-frame*.png`.

## Colour (Restrained)

| Token | Value | Use |
|---|---|---|
| CANVAS | `#141414` | window, sidebar |
| CARD | `#1a1a1a` | editor card |
| RAISED | `#222222` | active tab pill, project tile, kbd |
| OVERLAY | `#1e1e1e` | popovers, composer |
| SCRIM | `#00000059` | behind modal popovers (quick open) |
| LINE / LINE_STRONG | `#ffffff0f` / `#ffffff1a` | card / popover borders |
| HOVER / SELECT | `#ffffff0d` / `#ffffff17` | hover / selected rows |
| TEXT / TEXT_STRONG | `#e4e4e7` / `#ffffff` | body / active, headings |
| TEXT_2 / TEXT_3 | `#a1a1aa` / `#8b8b93` | secondary / hints (both ≥4.5:1 on CARD) |
| GUTTER | `#6e6e6e` | line numbers, deliberately dim |
| FOCUS | `#8fa3c4` | Steel, KI's own calm accent: focus ring, switches, fuzzy-match letters, active marks; selection is it at 25% |
| Syntax | Cursor Dark: keyword `#83d6c5`, string `#e394dc`, fn/type `#efb080`, number `#ebc88d`, self `#aa9bf5`, comment `#7a7a7a` italic | |

## Type

Segoe UI 14px (13 secondary, 12 hints). Cascadia Mono 14px on 22px lines. Semibold only for names and section titles.

## Shape and spacing

Rows 30px, popover items 36px, tabs 32px, top bar and status bar 32px. Radius: rows 8, cards 12, popovers 14, composer 16. Sidebar 280px, agent panel 380px. Buttons 32px (28px in the top bar). Icons: Phosphor, regular weight, 18px (15px in the top bar), so KI does not look like the Lucide-based editors.

## Components

- **Project card** (sidebar top): opens the project popover (terminal, cargo run, reveal, open folder). Arrow keys + Enter, Esc closes, focus ring on the keyboard item.
- **Quick open** (Ctrl P): centred popover over a scrim, typed query, fuzzy matches highlighted in FOCUS, ↑ ↓ Enter Esc.
- **Sidebar** (flush on the canvas, no card; 280 px by default, drag its right edge for 200–600 px, double-click the edge to reset; neither VS Code's activity rail nor Cursor's tab strip): above it ☰ menus and the hide-sidebar button. The panel content fills it, and the **dock** floats at its bottom, its lower edge level with the editor card's: a 10 px-radius OVERLAY bar (1 px LINE_STRONG, soft shadow) split evenly into Files, Search, Git (badge for changed files) and Extensions, icons only with tooltips, the open one on a SELECT fill. With the sidebar hidden, ☰ and show-sidebar move to the top bar.
- **Top bar** (32 px, the same as the status bar, so the editor card has equal bands above and below; 28 px buttons with 15 px icons): breadcrumbs; right, go to file, agent, terminal, the profile avatar (opens Profile; tooltip shows the git name) and Settings, then the window buttons.
- **Git footer** (under the dock, level with the status bar): the branch (click for source control), how many files changed and commits to push. The project card holds only the name and folder; its top lines up with the editor card's.
- **Tooltips** on every icon button: the action's name and its first shortcut, from the keymap (so rebinding updates them). Raised fill, 1 px line, small text.
- **Menus** (☰ or Alt + first letter): File, Edit, View, Terminal, Help as a list with each one's items beside it. ↑ ↓ move, → or Enter opens a menu, ← goes back, Esc or a click outside closes. Items show their first shortcut; ones that can't act now (Save with no file, cargo run without Cargo.toml) are greyed.
- **Search** (Ctrl Shift F): find in files, case-insensitive, Enter to search, up to 1000 hits; click a hit to open the file at that line.
- **Source control** (Ctrl Shift G): the git command line underneath. Branch, Push when ahead of upstream, commit message box (Enter commits), Staged changes and Changes with + / − on hover and VS Code's letter colours. Not a repository: Initialize repository.
- **Extensions** and the **GitHub account** part of Profile say plainly that they come later. Profile shows the git name and email commits are made as, and opens the origin remote in the browser.
- Sidebar text boxes take the keyboard when clicked; Esc or clicking elsewhere gives it back to the editor.
- **Command palette** (Ctrl Shift P): the same popover with a leading `>`. Lists every command in the keymap with its first shortcut, fuzzy filtered by label; Enter runs it. Deleting the `>` returns to files, typing `>` in Go to file switches to commands. The list scrolls past 12 rows.
- **Tabs**: pills with the file's language logo; close button visible on the active tab and on hover.
- **File logos** (tree, open editors, tabs, source control, search): the language's real logo from devicon (MIT), 16 px, for about 35 languages and files like Cargo.toml, Dockerfile and .gitignore. Logos that are black or too dark for the canvas (Rust, Markdown, Lua, shell) are drawn in one colour (Rust `#dea584`). Unknown types get the plain file icon.
- **Editor**: 2px white caret, current line `#ffffff08`, selection `#264f78`, current line number brighter. Unsaved tabs show a dot in place of the close x (x on hover); closing them or the window asks Save / Don't save / Cancel. Line endings and the final newline are kept; binary and non-UTF-8 files open read only.
- **Settings** (Ctrl , or the gear): one tab. Left, a 232 px category list (Editor, Appearance, Terminal, Files and git, Keyboard shortcuts) under a "Settings" title; right, a search box over everything and the rows. A row is a name, a one-line description and its control: a switch (FOCUS when on) or a − value + stepper; changed rows show Reset on hover. Searching lists matching settings from every category under their headings, plus matching commands with their keys (click one to edit it); the categories show match counts and dim when empty. Keys: ↓ from the search box into the list, ↑ ↓ move, Space or Enter toggles, ← → step, Esc clears the search. Every change applies at once and is saved to `%APPDATA%\ki\settings.json`. Settings: code font size, tab size, line numbers, current-line highlight, zoom, sidebar width, terminal font size, default shell (installed ones only; not installed is dimmed), follow disk changes, git gutter marks, git tree colours, suggest while typing, hover cards (the last two under Editor).
- **Keyboard shortcuts** (Ctrl K Ctrl S) is the last Settings category: a list of every command, 40px rows, the selected row gets the focus ring; Reset and Remove appear on hover or selection.
- **Agent panel**: its own card to the right of the editor, hidden by default. Toggle it with Ctrl L, the sparkles button in the top bar, or close it with its x. The composer sits at the bottom of the panel and never covers code. The agent is not built yet and the panel says so.
- **Terminal** (Ctrl `, the top-bar button, or View / Terminal): a panel under the editor, Warp style. A real shell on ConPTY with alacritty's emulator, so colours, progress bars, prompts like Read-Host and full-screen programs work. Every command is a block: its own header row with ✓ time or ✗ exit code, a left stripe (blue running, red failed), and copy / rerun buttons on hover. Commands are typed in the input box at the bottom (↑ ↓ history, Ctrl L clears, Ctrl C empties it) above the current folder (home as `~`). While a program runs, keys go straight to it and Ctrl C stops it. Drag the top edge to resize. **Tabs** in the header, each its own shell that keeps running in the background: named after the running command or the folder, a blue dot while busy, + or Ctrl Shift T for a new one, the chevron beside + for a new tab with another shell (PowerShell 7, Windows PowerShell, Command Prompt, Git Bash, WSL; only the installed ones are listed, the default is tagged "Default"), Ctrl PageUp / PageDown to move between them, x or Ctrl Shift W to close (closing the last hides the panel). Palette, quick open, sidebar and zoom keys still reach KI. Blocks come from OSC 133 prompt marks KI sets up in each shell's prompt (a PowerShell prompt function, `prompt` for Command Prompt, `PROMPT_COMMAND` for bash). Command Prompt can't report exit codes, so its blocks show only the time and a neutral stripe. See `design/app-terminal.png`.
- **Find and replace** (Ctrl F, Ctrl H): a floating OVERLAY bar at the top right of the code. Find box with the match count ("2 of 11", red border and "No results" when nothing matches), Match case, previous / next (Shift Enter / Enter, Shift F3 / F3), close (Esc). The chevron or Ctrl H opens the replace row: Replace (Enter) and All, one undo step. Matches get an amber band (`FIND_MATCH`), the selected one a brighter one (`FIND_CURRENT`). Typing jumps to the first match from the cursor; a one-line selection fills the box.
- **Disk changes**: KI watches the project folder. The tree (open folders kept), source control and quick-open list refresh on their own; an open tab without unsaved changes reloads in place (one undo step, cursor kept), one with unsaved changes keeps them and the status bar says the file changed on disk.
- **Syntax colours** come from tree-sitter grammars (Rust, TOML, JSON, JavaScript/JSX, TypeScript/TSX, Python, CSS, HTML, Markdown blocks, shell), mapped onto the Cursor Dark syntax tokens; types share the function colour. Files over 2 MB are shown plain.
- **Git changes in the editor**: beside the line numbers a 3 px bar marks lines changed since the last commit (`GIT_ADDED` green new, `GIT_MODIFIED` amber changed) and a small red pill between lines, centred on the bar column, marks removed ones; it follows unsaved edits. The file tree colours changed files by status with git's letter at the right (M, U, A, D), and folders holding changes get an amber dot.
- **Code intelligence** is built in, nothing to set up: each language's server starts the first time one of its files opens, several at once. A server already on PATH is used; otherwise KI downloads it once into `%LOCALAPPDATA%\ki\servers` (status bar: "Downloading clangd…", then "Starting…"), fetching Node.js or a Java 21 runtime too when the server needs one and the computer has none. Servers: Rust (rust-analyzer), C/C++/Objective-C (clangd), TypeScript/JavaScript/TSX/JSX (TypeScript 7's own server), Python (Pyright), Go (gopls; needs Go installed), Java (Eclipse JDT LS), HTML, CSS/SCSS/Less, JSON, YAML, Bash, Lua, TOML (Taplo), Markdown (Marksman). Problems come pushed or pulled, whichever the server does. A failed or missing server is a status-bar note; nothing else breaks. Servers and terminal shells run inside a Windows job tied to KI, so they close with it even when it is killed. What a server gives: problems get a 2 px underline (`DIAG_ERROR` red, `DIAG_WARN` greyish yellow); unused code is greyed out (`DIAG_FADE` laid over it) and counts with coloured dots in the status bar, beside what the server is busy with ("Indexing"). Resting the mouse on code for ~0.5 s shows a hover card under the word: the problems there first, then the type in the code font and the docs in the UI font. F12 or Ctrl click goes to the definition. Completion opens by itself on typing a name, `.`, `::` or `->` (or Ctrl Space): a 10-row OVERLAY list under the caret, label left and type right, fuzzy filtered as you type, ↑ ↓ Enter / Tab, Esc. F2 renames: a box at the top right holds the name; Enter renames everywhere, open files as one undo step each, others on disk.
- **Empty state** teaches the two key shortcuts.

## Keys

Every command has a shortcut the user can change in Settings → **Keyboard shortcuts** (Ctrl K Ctrl S, or the project popover). A command can have several shortcuts, and a shortcut can be a chord of two presses (Ctrl K then Ctrl S). Click a row (or arrow to it and press Enter) to add one: press the keys, Enter saves, a second press makes a chord, Esc cancels. x removes one shortcut, Backspace removes the last, Reset restores the defaults. The first press needs Ctrl, Alt or Win, or an F key, so typing is never stolen. Keys that clash with another command (the same keys, or the first press of its chord) are moved and the tab says so. After a chord's first press the status bar says it is waiting for the next key. Commands without a default (Run cargo run, Reveal in File Explorer) can be given one. Saved as `command = keys` lines in `%APPDATA%\ki\keybindings.txt`. Every key hint in the UI reads from this keymap.

Every command in the Shortcuts tab has a one-line description under its name.

Defaults: Ctrl P go to file · Ctrl Shift E files · Ctrl Shift F search · Ctrl Shift G source control · Ctrl Shift X extensions · Ctrl Shift P command palette · Ctrl , settings · Ctrl K Ctrl S shortcuts · F12 go to definition · F2 rename · Ctrl Space completions · Ctrl B sidebar · Ctrl L agent · Ctrl S save · Ctrl W close tab · Ctrl Z undo · Ctrl Y or Ctrl Shift Z redo · Ctrl C / X / V / A · Ctrl = (or +) / - / 0 zoom · Ctrl O open folder · Ctrl ` terminal.

Editor keys (fixed): arrows, Ctrl+arrows by word, Shift extends, Home (first non-blank, then column 0), End, Ctrl Home/End, Page Up/Down, Enter keeps indentation, Tab inserts spaces to the next stop of 4, Ctrl Backspace/Delete by word. Mouse: click, Shift click, drag, double click word, triple click line. Long lines scroll sideways with Shift + wheel or a trackpad, and the view follows the cursor. Text arrives through GPUI's input handler, so IMEs (Chinese, Japanese, Korean) and dead keys work; text still being composed is underlined. Right-to-left text (Arabic, Hebrew) inside a line keeps its caret, selection and click positions on the glyphs DirectWrite actually drew, including inside lam-alef ligatures; a selection across a direction change can be several bands. The sideways scroll range uses measured widths, so CJK and Arabic lines scroll exactly to their end.

## Logo

Lowercase **ki** wordmark, the i-dot a diamond spark (気). `assets/brand/ki.svg`.
