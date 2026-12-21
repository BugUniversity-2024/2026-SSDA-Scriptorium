# Scriptorium

Course project for Software Architecture and Design, Group 1.

A multi-file LaTeX workspace in the browser: real-time collaborative editing (character-level sync with live cursors), immutable revision history with restore, queued background builds, PDF preview and download, and diagnostics written to be read.

**Architecture: an MVC monolith.** One process, one database — SQLite by default, PostgreSQL and MySQL behind compile-time features. Users register, create projects, and invite collaborators by username; each project has exactly two roles, owner and editor.

## Run

Requires Rust 1.95+ and [Tectonic](https://tectonic-typesetting.github.io/) (`brew install tectonic`).

```bash
cargo run --release
# open http://127.0.0.1:8080 and register an account
```

The first start writes an annotated `config.toml` into the working directory (template: `config.example.toml`). Set `SCRIPTORIUM_CONFIG` to use another file; relative paths inside it resolve against its own directory. Any key can be overridden with `SCRIPTORIUM__<SECTION>__<KEY>`, e.g. `SCRIPTORIUM__SERVER__PORT=9000`. Configuration is validated as a whole at startup: a wrong key, an out-of-range value, or a database URL for a backend that was not compiled in fails fast and names the offending item.

Selected keys (full defaults in the generated file):

| Key | Default | Purpose |
| --- | --- | --- |
| `server.host` / `port` | `127.0.0.1` / `8080` | Listen address. Set a LAN address to co-edit across machines; the server is plain HTTP, so only on a trusted network |
| `storage.data_dir` | `data` | File contents (`objects/`), live-editing state (`live/`), artifacts (`artifacts/`); the SQLite file lives here too |
| `database.url` | unset = SQLite in `data_dir` | `sqlite://`, `postgres://`, or `mysql://`; passwords with special characters can use `{ base_url, username, password }` |
| `compiler.timeout_secs` / `only_cached` | `120` / `false` | Per-build time limit (1–3600); `only_cached` disables network fetches for offline demos |
| `auth.password_hash_max_concurrency` | `2` | Concurrent Argon2id computations, 64 MiB each |

### Database backends

| Backend | Build | Notes |
| --- | --- | --- |
| SQLite | default | Single file, zero configuration |
| PostgreSQL | `--features postgres` | Plaintext by default; add `--features tls` for encryption |
| MySQL 8 | `--features mysql` | Implies `tls`: `caching_sha2_password` only sends passwords over TLS |

All three share one migration set (SeaQuery builders, no hand-written DDL) and one Model codebase. Create the database yourself; startup migrations create the tables.

## Where MVC lives

```text
browser ──HTTP──▶ Controller ──calls──▶ Model ──SeaORM──▶ database (metadata)
   ▲                 │                   ├──files──▶ object store (content, SHA-256 addressed)
   │                 └─selects & fills──▶ View    └──spawn──▶ Tectonic (build executor)
   └──WebSocket (editor)──▶ live controller ──▶ live model (rooms merge edits, push to all)
```

| Layer | Directory | Owns | Never does |
| --- | --- | --- | --- |
| **Model** | `src/model/` | Entities and migrations; all business rules: accounts and sessions (`account`), membership and invitations (`membership`), live rooms (`live`), content storage (`objects`), document formats (`toolchain`: LaTeX built by Tectonic, with log parsing), path validation, revision snapshots and restore, the build-queue state machine, compilation | HTTP, HTML |
| **View** | `src/view/` (`templates/*.html`, `static/`); editor source in `frontend/` | Turning Model data into pages: presentation structs, date/size formatting, templates; the browser editor (CodeMirror 6) only displays text and sends local edits | Touch the database, decide anything, merge edits |
| **Controller** | `src/controller/` | Routing; a `Viewer` extractor resolves the account from the session cookie; checks `membership` before calling the Model; renders or redirects; `live` only relays over WebSocket; maps Model errors to HTTP status | Write SQL, hold business rules |
| Wiring | `src/app.rs`, `src/config.rs` | Read config, open and migrate the database, start the build executor, object GC and HTTP server; shut down in dependency order | |

Dependencies run only `Controller → Model`, `Controller → View`, `View → Model types (read-only)`. The Model depends on neither of the other layers.

### Life of a build (the demo path)

1. **Build** in the browser → `POST /projects/{id}/builds` → `controller::builds::submit`
2. `model::build::submit` freezes the working copy into an immutable revision in one transaction (reusing the last revision if sources are unchanged) and inserts `build(status=queued)`
3. The controller wakes the executor and answers 303 — the request ends in milliseconds, editing is never blocked
4. The in-process `BuildExecutor` takes jobs FIFO: `queued → running`, writes the revision into a temp dir, and runs Tectonic with `--untrusted`, a timeout, and output caps
5. PDF and log are stored with their SHA-256, diagnostics parsed to file and line, `running → succeeded / failed`
6. The page polls `GET /builds/{id}/status`, refreshes, and the View shows the PDF or the diagnostics

Traceability: `artifact / diagnostic → build → revision → project`. If the process dies mid-build, interrupted `running` builds are requeued at startup (`build::recover_interrupted`).

## Self-hosted, and easy to change

- **Data stays local.** One process plus one data directory (plus a SQLite file by default). No Docker, MongoDB, or Redis, and no preinstalled TeX Live — all of which a self-hosted Overleaf wants. Backup is copying the directory (plus a database dump for PostgreSQL/MySQL). File contents are ordinary files named by SHA-256. Tectonic caches only the packages a document uses; flip on `[compiler] only_cached` for fully offline builds.
- **Small code, one place per change.** Roughly 8,500 lines of Rust in three MVC directories. Everything format-specific hides behind the `Toolchain` trait in `src/model/toolchain/`: source file types, the sample project for new documents, initial content, the compile command, where the PDF and log land, how logs become diagnostics, which highlighting the editor uses. The main document's extension picks the toolchain; the queue, revisions, live editing, sharing, and storage never look at formats.

### Adding a format (Typst, say)

1. Add `src/model/toolchain/typst/` implementing `Toolchain`: `main_extension` returns `"typ"`, `invocation` builds `typst compile <main> <out>/<stem>.pdf`, `diagnostics` parses its output, plus a sample project and an editor mode name.
2. Register it in `TOOLCHAINS` and give the `typst` binary a path in `config.rs`.
3. For highlighting, add the same-named mode to `modes` in `frontend/src/editor.js` and `npm run build`.

Projects whose main document is `.typ` then build through it; the database, queue, revisions, live rooms, and permissions are untouched.

## Accounts and collaboration

- **Credentials.** Usernames of 3–32 case-insensitive characters; passwords of at least 8, stored only as Argon2id hashes computed on a bounded blocking pool. Logging in with a nonexistent username still costs one hash computation, so timing does not reveal whether a name exists; the error is always "Wrong username or password."
- **Sessions.** A random token in an `HttpOnly`, `SameSite=Lax` cookie; the database keeps only its SHA-256, expiring after 14 days. Logout deletes the server-side record, killing the old cookie. Signed-out page requests redirect to login; editor saves get 401.
- **Roles.** The creator owns the project; an accepted invitee is an editor. Editors edit, build, snapshot, restore, and may leave; only the owner invites, revokes invites, removes members, and deletes the project.
- **Invitations.** The owner invites by username from the workspace's **Share** dialog; the invitee accepts or declines at the top of their project list.
- **Access control.** Non-members get 404 for projects, builds, PDFs, and revisions — existence is not disclosed.
- **Attribution.** Revisions record their author, builds their requester; history and build pages show the names.

## Real-time collaborative editing

- **Usage.** Open the same file and type together; edits and cursors (hover for names) appear instantly, avatars in the corner show who is present. No save button: the status bar reads `Live · saved automatically`.
- **One merge point.** The Model's `live` module keeps a room per open file holding a CRDT document (Yjs's Rust port, `yrs`). Browsers speak the y-websocket protocol over `GET /projects/{id}/files/{file_id}/live`; the room merges and relays.
- **Write-back.** After 0.8 s idle, when the last person leaves, and before any build, snapshot, or restore, the room writes the text back to the working copy. Write-back compares on `project_file.version`: if another writer got there first (a restore, the JSON save API), the stored content wins and the room applies it as a minimal diff everyone sees.
- **Disconnects and restarts.** Offline edits wait in the page and merge on reconnect. Room state persists in `<data_dir>/live/<file id>.ystate`, so browsers reconnecting after a server restart share the same document history — no duplicated text.
- **Safety.** The WebSocket handshake checks the session, membership (404 for non-members), and `Origin` (403 unless same-site, so other sites cannot borrow a user's cookie). Removing or ejecting a member drops their connections; deleting a file or project closes the room.
- **Limit.** Rooms live in process memory, so collaborative editing is single-process only; multiple app processes on one database are not supported.
- The editor is built from `frontend/` into `src/view/static/editor.js` and committed with third-party licenses, so building the server needs no Node. To change the editor: `cd frontend && npm ci && npm run build`. The JSON save API (optimistic concurrency, 409 on conflict) remains for API clients and tests; the UI no longer uses it.

## Database (11 tables) and file storage

`account`, `session`, `project`, `project_file` (working copy: path, version, content SHA-256), `project_member` (accounts ↔ projects with a role), `invitation` (pending invites only), `revision` + `revision_file` (immutable snapshots, hashes again), `build` (doubles as the persistent queue), `artifact`, `diagnostic`. `revision.author_id` and `build.requested_by` are `NOT NULL` foreign keys to `account` with `RESTRICT` deletes: an account that wrote history cannot be deleted, so history never loses its author; every other foreign key cascades, and one statement removes a project's whole subtree. One migration (`m20261207_000001_initial_schema` in `src/model/migration/`) creates the schema, under a cross-process migration lock at startup.

File contents live outside the database in a content-addressed store, `<data_dir>/objects/ab/cdef…`, the name being the SHA-256 of the bytes. Objects are written once, never modified, and shared across revisions that did not change the file. A save writes the object first (temp file + atomic rename), then updates the hash in a transaction. A background `object_gc` runs at startup and every 6 hours, removing objects no working copy or revision references and older than an hour.

## Five-minute demo

0. Two browser windows (one normal, one private), registered as `alice` and `bob`
1. alice: **New project** → the dialog creates two files and revision #1 → **Share** invites `bob`; bob refreshes, accepts, opens the same project
2. Edit `sections/introduction.tex` (autosaves) → **Build** → Queued/Running → the PDF appears on the right
3. Change `\usepackage{booktabs}` to `\usepackage{booktabss}` → Build fails; the diagnostic points at `main.tex:3` and names the package; the right pane still shows the last good PDF, labeled with its build and revision
4. alice and bob type in the same file → each sees the other's edits and cursor at once; bob refreshes and the content is still there
5. Right-click `sections/introduction.tex` → Rename… to `chapters/intro.tex`; right-click the main file to see delete is disabled; the + button in the tree header opens the new-file dialog
6. History → every revision shows its author → restore revision #1 → a new revision appears, history is not rewritten → Build succeeds again
7. The build detail page: revision, duration, SHA-256 of PDF and log — the traceability chain on display

## Tests

```bash
cargo test                    # 33 unit + 17 integration tests (real database, real Tectonic, HTTP controllers, live rooms, WebSocket), SQLite by default
cargo clippy --all-targets    # clippy.toml forbids bypassing the transaction and migration wrappers
cargo deny check              # license, advisory and source audit across all features
```

The same integration suite runs on PostgreSQL and MySQL. Point `SCRIPTORIUM_TEST_DATABASE_URL` at a server's admin database; each test creates its own database there:

```bash
docker run -d --rm --name scr-pg -e POSTGRES_PASSWORD=pw -p 127.0.0.1:55432:5432 postgres:16
SCRIPTORIUM_TEST_DATABASE_URL=postgres://postgres:pw@127.0.0.1:55432/postgres \
  cargo test --features postgres --test workflow

docker run -d --rm --name scr-my -e MYSQL_ROOT_PASSWORD=pw -p 127.0.0.1:53306:3306 mysql:8.4
SCRIPTORIUM_TEST_DATABASE_URL=mysql://root:pw@127.0.0.1:53306/mysql \
  cargo test --features mysql --test workflow
```

## Interface

An online-LaTeX-editor look: dark top bar, file tree, a CodeMirror editor with LaTeX highlighting, PDF preview. Design conventions in `DESIGN.md`, product conventions in `PRODUCT.md`. IBM Plex Sans and JetBrains Mono (SIL OFL) and the editor script are embedded in the binary, so an offline demo machine renders and edits normally. Static assets carry ETags; browsers re-download only when content changes.

## Scope

Not included: comments, email notification and password recovery, third-party login, admin roles, TLS in front of the app server, live editing across multiple processes, pluggable object stores, non-LaTeX formats, arbitrary shell commands.

Infrastructure dependencies (runtime, database driver, migrations, subprocess handling, password hashing, logging) are pinned to one git commit in `Cargo.toml`; move the pin as one step and re-copy the managed block in `clippy.toml`.
