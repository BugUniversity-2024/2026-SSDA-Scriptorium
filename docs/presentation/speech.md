# Scriptorium: presentation script

Chinese reference versions live in `speech_zh.md` (the full script) and `speech_qa_zh.md` (the question round); this file is the source of truth.

Group 1. About 14 minutes: 11 minutes of talk and a 3-minute live demo, at a relaxed 130 words per minute. The limit is 15; this leaves a minute of slack.

Speakers go in sequence, Member A through Member E, and each owns one continuous block of slides; nobody comes back. Every member must speak for at least 2 minutes.

| Slides | Speaker | Time |
| --- | --- | --- |
| 1-4 Opening, problem, features, architecture | Member A | 2:45 |
| 5-8 Layers, build flow, Model rules, diagnostics | Member B | 3:00 |
| 9-11 Accounts, real-time editing, data model | Member C | 2:35 |
| 12, 14, 15, 16 Views, self-hosting, testing, team | Member D | 2:25 |
| 17-18 Live demo and summary | Member E | 3:30 |

Per-member totals: Member A 2:45, Member B 3:00, Member C 2:35, Member D 2:25, Member E 3:30; everyone clears the 2-minute rule, and the page-by-page sum is 14:15, leaving 45 seconds under the limit. Slide 13 stays in the deck for the question round; so does demo step 3 if there is time. If the room is running behind, drop demo steps 2 and 6; if it is running long before the demo, shorten the slide-10 walkthrough rather than the demo itself.

---

## Slide 1: Title (Member A, 0:30)

Good morning, everyone. We are Group 1, and our project is Scriptorium.

Scriptorium is a web workspace where a team writes one LaTeX document together, builds it into a PDF, and gets error messages a person can act on.

We built it as a Model-View-Controller application: one process, one database, and every source file in exactly one of the three layers.

## Slide 2: The problem (Member A, 0:40)

We started from our own group reports, where four things kept going wrong.

A build freezes the tool while it runs. One typo in a package name gives you a long log, and the line that matters doesn't say which file it came from. When two people save the same file, the second save silently deletes the first person's work. And after a bad edit, nobody can say what the last working version looked like.

Each became a rule in our Model layer; we'll point them out as we go.

## Slide 3: What Scriptorium does (Member A, 0:35)

This is the workspace: files on the left, the editor in the middle, the PDF on the right.

When a teammate opens the same file, you see their cursor and their typing right away, and nobody saves by hand. Builds run in the background. Errors point to a file and a line. Every build keeps a revision you can go back to, and you invite teammates by username.

## Slide 4: Architecture (Member A, 1:00)

Scriptorium uses MVC in its web form, sometimes called Model 2: the server renders HTML pages.

Follow the numbers. One: the browser sends a request. The Controller finds out who is signed in and whether they belong to this project. Two: the Controller calls the Model. The Model holds every business rule; only it touches the database, the stored files or the compiler. Three: the Controller picks a View and hands it the data. Four: the View renders the page.

Dependencies point one way. The Model doesn't know the other two layers exist.

The dashed arrow is the one exception: the Model pushes live edits straight to the open editors. Member B will take you inside the folders.

## Slide 5: Layers and folders (Member B, 0:45)

The three layers are three folders, so you can see the architecture by opening the source tree.

`src/model` has ten modules, plus the entities and the database migration. `src/view` has the templates and small structs that format data for display. `src/controller` has one module per area: projects, files, builds, revisions, accounts, sharing and live editing.

The View never queries the database, and the Controller contains no SQL. Our lint rules also reject database calls that skip the Model's transaction helpers, so nobody can break this by accident.

## Slide 6: Pressing Build (Member B, 0:55)

This is what happens when you press Build. The colours match the layers.

First, the Controller checks your session and your membership, and asks the live rooms to write back unsaved edits. Second, the Model runs one transaction: it freezes the files as a revision and adds a build with the status "queued". Third, the Controller wakes the build executor and sends you back to the workspace.

The HTTP request ends there, a few milliseconds after you clicked, and you can keep typing.

Fourth, the executor, which belongs to the Model, takes the oldest queued build and runs the Tectonic compiler. Fifth, the page checks the build status every second and shows the PDF or the errors when the build finishes.

## Slide 7: Rules in the Model (Member B, 0:50)

All of these rules live in the Model, which keeps the Controller small.

The build table is also our queue. A build goes from queued to running, then to succeeded or failed. If the server restarts in the middle of a build, that build goes back to queued, so no build is lost.

The other three boxes answer slide 2. Each open file has one shared document on the server, a CRDT, so two people typing at once keep both of their changes. Restoring an old revision adds a new revision, so history is never rewritten. And the compiler log becomes rows with a file, a line, a message and a hint.

## Slide 8: Readable errors (Member B, 0:30)

Here a teammate misspelled `booktabs`.

The panel says `main.tex`, line 3, explains the problem and suggests a fix. Click the error and the editor jumps to that line. The preview keeps the last PDF that did build, labelled as older, so you're never left with a blank page. The Model parses the log, the Controller checks membership, and the View turns every error into a link.

Member C will cover working together.

## Slide 9: Accounts and sharing (Member C, 0:45)

Sharing a project needs accounts.

Passwords are stored only as Argon2id hashes. The session cookie can't be read by JavaScript. And the database keeps only a hash of the session's token, so a stolen copy of the database doesn't let anyone sign in.

There are two roles: the owner invites people by username, removes them and can delete the project. Editors can edit, build, take snapshots and restore. If you aren't a member, the project answers "not found", so you can't even learn that it exists.

In MVC terms this took two new Model modules and two new controllers. We didn't touch the build or revision code.

## Slide 10: Real-time co-editing (Member C, 1:05)

This slide is the dashed arrow from slide 4.

Classic MVC says the Model notifies its Views when it changes. A normal web page can't do that, because the server only answers requests. So we added a WebSocket.

Alice types. Her editor, which is a View, sends the change on the WebSocket. The live controller already checked her session, her membership and the page's origin when the connection opened; from then on it only passes bytes along. The Model keeps one room per open file. The room merges Alice's change into the shared document, does the same with Bob's, and pushes each change to every other editor. Bob's screen updates without him sending a request.

About a second after the typing stops, the room saves the text. If someone restored an older revision in the meantime, the stored version wins and every open editor switches to it.

## Slide 11: Data model (Member C, 0:45)

Everything we keep is in one database, eleven tables in four groups. Content is the working copy, and History holds the frozen revisions. Builds holds the queue and its results, and People holds accounts, sessions, memberships and pending invitations.

File contents are kept outside the database, as files named by their SHA-256 hash. A row stores the hash, so a file that doesn't change shares one copy across every revision.

The arrows at the bottom are the traceability chain. Any PDF or error leads back to its build, the frozen revision behind it and the project.

## Slide 12: One Model, many Views (Member D, 0:30)

We used this part of MVC the most.

One build record in the Model is shown by four Views: the panel in the workspace, the build page, the badge in the project list, and the small JSON status the page checks while a build runs.

Halfway through the project we replaced the whole visual design. Only files under `src/view` changed; the Model and the Controllers didn't.

## Slide 13: Adapting MVC to the web (Member D, 0:45; skipped in the 14-minute run)

Not presented; go back to this slide in the question round, especially for "isn't the browser code a controller?".

Classic MVC comes from desktop programs, so on the web we had to adapt it in three places.

The Model can't call a web page back, so live edits travel over the WebSocket you just saw; build status is still checked by polling.

Some interaction logic runs in the browser. Our editor code sends edits and shows the connection state, which looks a bit like a controller. We kept every rule on the server, so that code only displays data and sends requests.

And compiling is too slow for a request, so the Model runs it in the background.

## Slide 14: Self-hosted and hackable (Member D, 0:55)

Two more reasons we built this ourselves.

First, the documents stay with the team. Online editors keep your files on their servers. Overleaf does have a self-hosted edition, but it needs Docker, MongoDB, Redis and a large TeX Live installation. Scriptorium is one program and one data folder. A backup is a copy of that folder, and once the LaTeX packages are cached, builds work offline.

Second, it's small enough to change: about 8,500 lines of Rust, in three folders. The queue, the history, live editing and sharing don't know the documents are LaTeX. Everything specific to LaTeX sits behind one Toolchain interface, and the main file's extension chooses the toolchain. Adding Typst would mean writing one more toolchain.

## Slide 15: Testing (Member D, 0:40)

We have 50 automated tests, and the integration tests use the real compiler, a real database and real HTTP and WebSocket connections. The same suite passes on SQLite, PostgreSQL and MySQL.

The Model takes the current time as an input, so the tests can move a fake clock forward and check that sessions expire without waiting fourteen days.

Lint rules block shortcuts around transactions and the clock, and a dependency audit checks every third-party library for licences and security advisories.

## Slide 16: Team (Member D, 0:20)

The team is split along the same lines as the code: each of us owns one area of the layers, and you have just heard each area in turn.

Now let's see it running. Member E will drive the demo.

## Slide 17: Live demo (Member E, 3:00)

E drives and narrates all five steps.

Two browser windows: Alice on the left in a normal window, Bob on the right in a private window, so they sign in separately.

1. **Alice creates a project and presses Build.** "The page comes back straight away. The build is waiting in the queue... and here is the PDF."
2. **Alice opens Share and invites `bob`. Bob accepts on his project list.** "Bob only sees the project after he accepts. Before that, its address gives him 'not found'."
3. **Bob edits `introduction.tex` and presses Build.** (SKIPPED in the 14-minute run; the History view showing "written by Bob" is on slide 9 if asked.) "In History, the new revision says it was written by Bob."
4. **Both type in `main.tex` at the same time.** "Each of them sees the other's text and cursor as they type, and the avatars show who is in the file. Nobody pressed Save."
5. **Alice changes `booktabs` to `booktab` and builds.** "The error points at `main.tex`, line 3, with a hint. The old PDF stays on screen. I click the error and the editor jumps to the line."
6. **Alice restores the revision from before the typo.** "Restoring adds a new revision at the top. The broken one is still in the history."

Setup before the talk: we demo on the deployed instance, https://scriptorium-test-platform.esaps.net (`alice` and `bob` are registered there). Check the URL from the room's network an hour ahead; it answers 418 to requests without a browser User-Agent, so a bare `curl` check will look like a failure when the site is fine.

Fallback if the network is down: run the local build instead, `SCRIPTORIUM__STORAGE__DATA_DIR=demo-data ./target/release/scriptorium`, register `alice` and `bob`, and run one build so the TeX packages are cached; fully offline, set `only_cached = true` under `[compiler]` in `config.toml`. Prepare this fallback environment in advance — there is no time to set it up during the talk.

Backup chain for the demo, in order: play the pre-recorded demo video (with voice-over, ~3 minutes) → run the local build → switch to slides 7, 8 and 10, whose screenshots show the same steps. The video is recorded on the same deployed instance, following the six steps above.

If something fails during the demo, switch to slides 7, 8 and 10; their screenshots show the same steps.

## Slide 18: Summary (Member E, 0:30)

Scriptorium is an MVC application, and the folders show it. The rules live in the Model, so we could redesign the whole interface by changing only the View. For a team, that means real-time editing, background builds, readable errors and a history nobody can overwrite, all running on our own machine.

Thank you. We're happy to take your questions.

---

## Likely questions

**Why MVC and not microservices?** One small team, one machine. Services would add network calls and deployments without any load that needs them. Freezing a revision and queuing its build is one transaction in one database, which separate services would have to coordinate.

**Isn't the browser code a controller?** Partly, which is why slide 13 exists. It handles input and connection state, but every rule (who may edit, how edits merge, what a build means) runs on the server.

**What happens if two people edit the same line?** The CRDT merges both edits character by character, and every editor ends up with the same text. Neither edit is lost; the result may need tidying, as with any shared document.

**Can a document attack the server?** Tectonic runs in untrusted mode, so a document can't run shell commands. Each build runs in its own temporary folder, with a time limit and an output size limit.

**Can it run on several servers?** Not with live editing as it is: each file's room lives in one process. For a team on one machine that is enough, and we listed it as out of scope.

**Why Rust?** The team already writes Rust, and the compiler catches many mistakes before the program runs. We also used Actix Web for HTTP and SeaORM for the database.

## Architecture questions a teacher will ask

**Is this MVC or a layered architecture?** MVC is how we split responsibilities: the Model holds state and rules, Views render it, Controllers handle input. Layering is about dependency direction, and inside each of our layers there is further layering: the Model has entities, rules and persistence helpers, and the View has templates and small formatting structs. The layers never point backwards, which is what makes the MVC split hold.

**Where is the Observer pattern from classic MVC?** Split across two mechanisms, because a web page can't hold a live object reference to the Model. Live edits are a real push: the Model's room sends every change over the WebSocket. Build status is pull: the page polls a small JSON endpoint every second. That is the adaptation slide 13 was going to cover.

**Why not use a framework that ships MVC?** Rust has no full-stack MVC framework; Actix Web is a toolkit, so we imposed MVC ourselves: three folders with fixed roles, plus lint rules that reject database calls outside the Model's transaction helpers. That makes the architecture a checkable constraint instead of a comment.

**What are the limits of this architecture?** One process, one machine. A file's editing room lives inside the process, so a second server can't serve the same document, and SQLite has a single writer. For a small team on one machine that is fine, and we say so instead of promising horizontal scaling.

**You added accounts and live editing mid-project. How did the architecture take that?** By adding files, not rewriting them. Accounts and sharing were two new Model modules and two new controllers; the build and revision code didn't change. Live editing was one new Model module and one controller with a WebSocket route. That is the test of the architecture: a feature lands inside one layer's boundary.

## Questions classmates will ask

**Why not just use Overleaf?** Overleaf is the better-known product and it does have a self-hosted edition, but that edition wants Docker, MongoDB, Redis and a full TeX Live install. Scriptorium is one program and one data folder, and the LaTeX-specific part sits behind one Toolchain interface, so it is small enough to read and change.

**What happens to my typing if the network drops?** The editor shows the connection state, and everything already debounced to the server is saved. What can be lost is the last fraction of a second before the drop, before the room wrote it back; a refresh brings you back to the last saved text. No silent divergence: the server copy is the truth, and every editor follows it.

**What if two people press Build at the same time?** Both requests end in a few milliseconds: each transaction freezes its own revision and inserts a queued build. The executor claims builds one at a time, oldest first, so the second build simply runs after the first. Nobody's build is dropped and neither request waits on the compiler.

**What was the hardest technical problem?** Writing live edits back safely. The room saves on a debounce, and the save is a compare-and-swap: if someone restored an older revision in the meantime, the stored version wins and we apply the missed edits as a minimal diff on top of it instead of overwriting history. Builds and snapshots flush the room first, so a build always sees what the editors see.

**What about XSS and CSRF?** Every template runs with HTML auto-escaping on, and there is a test that fails if an error page leaks raw HTML. The session cookie is http-only, so page JavaScript can't read it. The WebSocket handshake checks the Origin header names this server, so a page hosted elsewhere can't open an editing session.

**How do you deploy it?** One binary and one data directory; a Docker image would wrap exactly those two things. For the demo we run it directly: `cargo run --release`, one port, and the TeX package cache is just files in the data folder.

**Why is file content not stored in the database?** Content lives in an object store keyed by its SHA-256 hash. Two reasons: a file that never changes is stored once and shared by every revision, and large PDFs and sources never inflate database backups. Rows keep the hash, and a garbage collector reclaims objects no row points to, after a grace period.

**Why a single database when you studied SOA?** We did build it service-first and collapsed it deliberately: with one team and one machine, five services would have added network calls and deployment work without any load that needs them. The service boundaries became Model modules. Freezing a revision and queuing its build is one transaction in one database; separate services would have to coordinate exactly that.
