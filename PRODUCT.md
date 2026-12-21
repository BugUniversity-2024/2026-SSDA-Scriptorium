# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users
Small writing teams (students and technical writers) working on multi-file LaTeX documents such as reports, theses and course material, on laptops over a campus or local network. They know basic LaTeX and do not want to install or maintain a TeX toolchain.

## Product Purpose
Edit a LaTeX project in the browser together with other members in real time, freeze revisions, and build the document in the background, then read the PDF or a readable explanation of what failed. Success: a build is one click, never blocks editing, and every PDF can be traced to the exact revision that produced it.

## Positioning
Self-hosted single-process workspace (one SQLite database) whose builds are queued, isolated and traceable: artifact → build → revision → project.

## Operating Context
Used during writing sessions and demonstrated on a projector at the course defence on 2026-12-07. Main loop: open project → edit file → Build → read PDF or diagnostics → fix → rebuild; occasionally restore an older revision.

## Capabilities and Constraints
Accounts with per-project owner/editor membership and invitations; projects, multi-file working copy, main-file choice, real-time co-editing (one live room per open file, remote cursors, automatic saving, offline edits merge on reconnect), immutable revisions and restore, FIFO build queue with an in-process executor running Tectonic, PDF preview/download, logs, diagnostics with file, line and hint. File contents live in a content-addressed object store; the database holds metadata. Architecture is MVC: only `src/view/` (templates, CSS, JS) and `frontend/` (the editor bundle) may change for visual work; routes, form fields and the element ids used by `app.js` and `editor.js` are fixed.

## Brand Commitments
Name "Scriptorium". The interface should feel like an established online LaTeX editor SaaS (user's stated reference: Overleaf), not a decorative concept.

## Evidence on Hand
No logos, screenshots, customers or metrics beyond the running app. Do not invent usage claims.

## Product Principles
1. Writing never waits on the typesetter.
2. Every output is traceable to its source revision.
3. Errors explain themselves: file, line and what to do.
4. Familiar beats novel: patterns users know from online LaTeX editors.
