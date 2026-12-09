# KI — Starting Plan

A code editor/IDE written in **pure Rust**. **Look:** Cursor (dark, minimal, rounded panels).
**Behavior:** VS Code (file explorer, tabs, command palette, LSP, integrated terminal, git, search, JSON settings).

- UI mockup: [`design/mockup.html`](../design/mockup.html)
- Logo concepts: [`brand/concepts/`](../brand/concepts/)

---

## 1. Decision: UI stack — GPUI (pure Rust)

**Chosen:** [GPUI](https://www.gpui.rs/), the GPU-rendered UI framework from the Zed editor. No webview, no JS.

| Why | Cost |
|---|---|
| Fastest possible rendering (GPU, 120 fps), tiny memory | We build the editor widget ourselves (text layout, cursors, selection, scrolling) |
| 100% Rust, one language, one build | Docs are thin; Zed's source is the real documentation |
| Proven: Zed is built on it | API still changes; pin a git revision |

Rejected: Tauri + Monaco (fast to build, but webview, not pure Rust). Floem/iced/egui (smaller editor ecosystems than GPUI).

---

## 2. Architecture

```
┌──────────────── UI (GPUI) ─────────────────────────┐
│ title bar · activity rail · explorer · tabs        │
│ editor view · terminal panel · command palette     │
│ theme.rs (Cursor-style tokens)                     │
└───────────────▲────────────────────────────────────┘
                │ entities / events (GPUI)
┌───────────────┴──────────── core ──────────────────┐
│ buffer    – text storage         (ropey)           │
│ syntax    – highlighting         (tree-sitter)     │
│ fs        – open/save/watch      (std, notify)     │
│ search    – file + text search   (ignore, grep)    │
│ lsp       – language servers     (lsp-types)       │
│ terminal  – shell in a PTY       (portable-pty, alacritty_terminal) │
│ git       – status/diff/commit   (gix)             │
│ settings  – settings.json / keybindings.json (serde_json) │
└────────────────────────────────────────────────────┘
```

One Cargo crate with modules until something needs splitting.

---

## 3. Roadmap

### Phase 0 — Setup
- Install Rust (`rustup`) + Visual Studio C++ Build Tools (Windows).
- `cargo new ki`, add `gpui` (git dependency, pinned rev).
- A dark window opens with the KI layout skeleton.

### Phase 1 — Usable editor (MVP)
- Text buffer on `ropey`; editor view: render lines, cursor, selection, scroll, keyboard input, undo/redo.
- Open folder → file tree; click file → tab; `Ctrl+S` saves.
- Syntax highlighting via tree-sitter (Rust first).
- Cursor-style theme.
- **Done when:** you can edit KI's own source in KI.

### Phase 2 — VS Code core features
- Command palette (`Ctrl+Shift+P`), quick open (`Ctrl+P`).
- Find in file / find in files.
- Integrated terminal.
- File watcher; `settings.json` + `keybindings.json`.
- Multi-cursor.

### Phase 3 — Language intelligence
- LSP client: completion, hover, go-to-definition, diagnostics, rename (rust-analyzer first).

### Phase 4 — Git
- Status in tree, gutter diff, source-control panel, commit.

### Phase 5 — Later (don't build yet)
- AI assistant panel (the "Cursor" part).
- Extensions. VS Code extensions need a Node host, which doesn't fit "pure Rust". A WASM plugin API is the likely route. Decide later.

---

## 4. Design tokens (Cursor-style)

| Token | Value | Use |
|---|---|---|
| bg | `#141414` | window |
| panel | `#1b1b1b` | sidebar, editor, panels |
| raised | `#222222` | inputs, chat bubbles |
| border | `#2a2a2a` | 1px dividers |
| text / dim | `#d6d6d6` / `#7c7c7c` | |
| accent | `#f26b3a` | caret, active tab, selection marker (rust orange) |

Panels are rounded (8px) with 6px gaps. UI font Inter, editor font JetBrains Mono.

---

## 5. Open questions
1. Windows only at first, or Windows + macOS + Linux? (GPUI's Windows support is the newest; test it early.)
2. AI integration in v1, or after the editor works?
3. Logo: pick A, B or C in `brand/concepts/`.
