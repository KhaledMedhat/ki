# Product

<!-- impeccable:product-schema 1 -->

## Platform

web
<!-- Native desktop app (Windows first), rendered with GPUI. No iOS/Android. Recorded as "web" only because the schema has no desktop value; design rules follow desktop app conventions, not web pages. -->

## Stack

Rust + GPUI 0.3 (pure Rust, GPU-rendered, no webview). Decided by the user.

## Users

The author and other solo developers who code all day and want an editor that opens instantly and never lags.

## Product Purpose

KI is a code editor with VS Code's working model (explorer, tabs, command palette, terminal, LSP, git) in a native, pure-Rust app. Success: the author uses KI as their daily editor.

## Positioning

Speed + AI: a Cursor-style AI agent built in, inside a native GPU-rendered editor that is much faster than Electron-based editors.

## Capabilities and Constraints

- Today: folder explorer, tabs, read-only editor with line numbers, status bar.
- Planned: editing, syntax highlighting, command palette, terminal, LSP, git, AI agent panel.
- Undecided: AI provider, extension model, platforms beyond Windows.

## Brand Commitments

- Name: KI (気, "energy / spirit"). Written "KI".
- Logo: a custom KI wordmark (user's choice).
- Look: Cursor's dark theme colours (user's choice).

## Evidence on Hand

No users, benchmarks or testimonials yet. Never claim speed numbers that were not measured.

## Product Principles

1. Fast is a feature: nothing in the UI may cost a frame.
2. Familiar first: VS Code users find everything where they expect it.
3. Quiet chrome, loud code: the editor content is the brightest thing on screen.
4. AI is a collaborator in a panel, never a pop-up interrupting typing.
