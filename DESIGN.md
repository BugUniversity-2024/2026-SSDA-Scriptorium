# Design

Visual world: an online LaTeX editor SaaS, in the classic Overleaf mould. Tool first, quiet chrome, one accent.

## Surfaces
- Dark app bar (slate `#1f2630`) across every page: logo mark, project crumb, primary actions on the right.
- Workspace: light-grey file tree (`#f5f6f8`) | white CodeMirror editor (JetBrains Mono, LaTeX highlighting, `#f7f8fa` line-number gutter, active line `#f4f8f5`) | grey PDF pane (`#e4e7eb`) holding the page as white paper with a soft shadow, logs/diagnostics above it.
- Collaborators: each account has a stable cursor colour from an eight-colour set kept away from the brand green (`#2563eb`, `#c2410c`, `#7c3aed`, `#0f766e`, `#be185d`, `#a16207`, `#4f46e5`, `#b91c1c`); remote carets show the name on hover, and overlapping 22px avatars in the editor head list who is in the file.
- Dashboard, build record and history: white panels on a light-grey page, tables for lists.

## Colour
- Accent green `#1f7a43` (white text 5.3:1) for the primary action (Create, Build) and success; hover `#18653a`.
- Error red `#b42318`, warning amber `#b54708`, running blue `#175cd3`, each with a pale tint for rows and pills.
- Ink `#1d2939`, secondary `#475467`, muted `#667085` (≥4.5:1 on white), borders `#e4e7ec`.

## Type
- UI: IBM Plex Sans 400/500/600, 14px base. Headings by size and weight only.
- Code and paths: JetBrains Mono, 13px, line height 1.6. Never used as decoration.
- Tabular numerals in tables, timings and line numbers.

## Components
- Buttons: 32px high, 6px radius; primary green, secondary white with border, ghost for low-priority, danger red text.
- Status pills: rounded, tinted background, icon + label (Queued, Running, Succeeded, Failed).
- Icons: inline SVG line icons, 1.75 stroke, `currentColor`, 16px (macro `icon` in `macros.html`). No Unicode glyphs as icons.
- Diagnostics: rows with severity icon, file:line link, message and hint; tinted background with 1px border.
- Focus: 2px green ring. Selection, caret and scrollbars themed from the palette.
