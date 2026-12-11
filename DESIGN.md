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
| FOCUS | `#4c9df3` | 2px focus ring, fuzzy-match letters |
| Syntax | Cursor Dark: keyword `#83d6c5`, string `#e394dc`, fn/type `#efb080`, number `#ebc88d`, self `#aa9bf5`, comment `#7a7a7a` italic | |

## Type

Segoe UI 14px (13 secondary, 12 hints). Cascadia Mono 14px on 22px lines. Semibold only for names and section titles.

## Shape and spacing

Rows 30px, popover items 36px, tabs 32px, bars 40px, status 28px. Radius: rows 8, cards 12, popovers 14, composer 16. Sidebar 280px, agent panel 380px. Buttons 32px. Icons Lucide 18px / 1.5 stroke.

## Components

- **Project card** (sidebar top): opens the project popover (terminal, cargo run, reveal, open folder). Arrow keys + Enter, Esc closes, focus ring on the keyboard item.
- **Quick open** (Ctrl P): centred popover over a scrim, typed query, fuzzy matches highlighted in FOCUS, ↑ ↓ Enter Esc.
- **Tabs**: pills; close button visible on the active tab and on hover.
- **Agent panel**: its own card to the right of the editor, hidden by default. Toggle it with Ctrl L, the sparkles button in the top bar, or close it with its x. The composer sits at the bottom of the panel and never covers code. The agent is not built yet and the panel says so.
- **Empty state** teaches the two key shortcuts.

## Keys

Ctrl P quick open · Ctrl B sidebar · Ctrl L agent · Ctrl W close tab · Ctrl = / Ctrl - / Ctrl 0 zoom.

## Logo

Lowercase **ki** wordmark, the i-dot a diamond spark (気). `assets/brand/ki.svg`.
