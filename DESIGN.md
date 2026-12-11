# KI Design

Operate-mode desktop app. The look is pinned to **Cursor Dark** (colours from Cursor's `cursor-dark.json`). Tokens live in `src/theme.rs`. The visual spec is `design/ki-ui.src.html` (build it with `node design/build-spec.mjs`).

## Colour (Restrained: neutrals + syntax)

| Token | Value | Use |
|---|---|---|
| CHROME | `#141414` | title bar, sidebar, panels, status bar |
| EDITOR | `#1a1a1a` | editor, active tab, composer |
| LINE | `#ffffff0d` | every 1px divider |
| HOVER / SELECT | `#2a2a2a99` / `#ffffff1d` | hover, selected tree row |
| TEXT / TEXT_STRONG | `#d6d6dd` / `#ffffff` | code / active and selected |
| TEXT_CHROME / TEXT_DIM | `#cccccc99` / `#cccccc82` | sidebar, menus / title and status bar |
| TEXT_FAINT | `#858585` | inactive tabs, placeholders (Cursor uses `#505050`; raised to pass 4.5:1) |
| GUTTER | `#6e6e6e` | line numbers (3.4:1, deliberately dim; current line will be white) |
| Syntax | keyword `#83d6c5`, string `#e394dc`, function/type `#efb080`, number `#ebc88d`, self `#aa9bf5`, comment `#6d6d6d` italic | |

No accent colour in chrome. Colour comes from code. A blue (`#4c9df3`) is reserved for the primary button when one exists.

## Type

- UI: Segoe UI 13px; small 12px (status, breadcrumbs); labels 11px semibold uppercase (section headers).
- Code: Cascadia Mono 13px on a 20px line.

## Layout

- Bars 35px (title, tabs, sidebar actions, panel headers). Rows 22px (tree, breadcrumbs, status).
- Sidebar 260px, agent panel 360px, gutter 64px. Tree indent 12px per level.
- Icons: Lucide at 16px, 1.5 stroke, tinted with the text colour. Icon buttons 28px, 6px radius.
- Custom title bar: wordmark, menu, centred command box (480px), panel toggles, Windows controls (46px each, close hovers `#e81123`).

## Logo

Lowercase **ki** wordmark; the i-dot is a diamond spark (気, energy). `assets/brand/ki.svg`; concepts in `brand/wordmark/`.
