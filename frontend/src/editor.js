// Scriptorium's editor: CodeMirror 6 bound to the file's live room on the server.
//
// The server holds the document (Model layer, src/model/live.rs) and merges every edit; this
// module only shows it and sends local edits. Text, other people's cursors and their names arrive
// through the y-websocket protocol on /projects/{project}/files/{file}/live. Edits made while
// offline stay in the page's copy and merge when the connection comes back.

import { EditorView, basicSetup } from "codemirror";
import { EditorState } from "@codemirror/state";
import { keymap } from "@codemirror/view";
import { indentWithTab } from "@codemirror/commands";
import { StreamLanguage } from "@codemirror/language";
import { stex } from "@codemirror/legacy-modes/mode/stex";
import * as Y from "yjs";
import { WebsocketProvider } from "y-websocket";
import { yCollab } from "y-codemirror.next";

// Syntax modes by name. The server picks the name from the file's toolchain (data-mode); a mode
// that is not listed here shows plain text.
const modes = {
  stex: () => StreamLanguage.define(stex),
};

const theme = EditorView.theme({
  "&": { height: "100%", fontSize: "14px", backgroundColor: "#fff" },
  ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.6" },
  ".cm-content": { padding: "10px 0", caretColor: "var(--ink)" },
  ".cm-line": { padding: "0 16px" },
  ".cm-gutters": { backgroundColor: "#f7f8fa", color: "#98a2b3", borderRight: "1px solid var(--line)" },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 10px 0 14px", minWidth: "34px" },
  ".cm-activeLine": { backgroundColor: "#f4f8f5" },
  ".cm-activeLineGutter": { backgroundColor: "#eaf3ed", color: "var(--ink)" },
  "&.cm-focused": { outline: "none" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#cfe8d7" },
  // Names show while hovering a remote cursor (y-codemirror's default); the avatars in the pane
  // head say who is here, without covering the line above.
  ".cm-ySelectionInfo": { fontFamily: "var(--sans)", fontSize: "11px", fontWeight: "600", padding: "1px 5px", borderRadius: "3px 3px 3px 0" },
});

function start(host) {
  const { liveBase, room, userName, userColor, mode } = host.dataset;
  const state = document.getElementById("save-state");
  const cursor = document.getElementById("cursor-pos");
  const presence = document.getElementById("presence");

  const doc = new Y.Doc();
  const text = doc.getText("content");
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  // The URL is liveBase + "/" + room, i.e. /projects/{project}/files/{file}/live.
  const provider = new WebsocketProvider(`${scheme}//${location.host}${liveBase}`, room, doc, {
    disableBc: true, // every edit goes through the server, also between tabs of one browser
  });
  provider.awareness.setLocalStateField("user", {
    name: userName,
    color: userColor,
    colorLight: `${userColor}33`,
  });

  // Edits typed while disconnected are kept here until the server has them again.
  let pendingOffline = false;
  doc.on("update", (_update, origin) => {
    if (origin !== provider && !provider.wsconnected) {
      pendingOffline = true;
      render();
    }
  });
  provider.on("sync", (synced) => {
    if (synced) pendingOffline = false;
    render();
  });
  provider.on("status", render);
  window.scriptoriumDirty = () => pendingOffline;
  window.addEventListener("beforeunload", (event) => {
    if (pendingOffline) {
      event.preventDefault();
      event.returnValue = "";
    }
  });

  let savedFlash = 0;
  function render() {
    if (!state) return;
    let label;
    let cls = "muted";
    if (provider.wsconnected && provider.synced) {
      label = savedFlash ? "Saved automatically" : "Live · saved automatically";
      cls = "live";
    } else if (pendingOffline) {
      label = "Offline · your edits are kept and sync on reconnect";
      cls = "dirty";
    } else if (provider.wsconnected) {
      label = "Syncing…";
    } else {
      label = "Connecting…";
    }
    state.textContent = label;
    state.className = `small ${cls}`;
  }

  function renderPresence() {
    if (!presence) return;
    const people = [];
    provider.awareness.getStates().forEach((value, clientId) => {
      if (value.user) people.push({ clientId, ...value.user, self: clientId === doc.clientID });
    });
    presence.replaceChildren(
      ...people.map((person) => {
        const avatar = document.createElement("span");
        avatar.className = "avatar avatar-small";
        avatar.style.background = person.color;
        avatar.textContent = (person.name || "?").trim().charAt(0).toUpperCase();
        avatar.title = person.self ? `${person.name} (you)` : `${person.name} is editing this file`;
        return avatar;
      }),
    );
    presence.hidden = people.length < 2;
  }
  provider.awareness.on("change", renderPresence);

  const view = new EditorView({
    parent: host,
    state: EditorState.create({
      doc: text.toString(),
      extensions: [
        basicSetup,
        modes[mode] ? modes[mode]() : [],
        keymap.of([
          indentWithTab,
          {
            // Saving is automatic; keep the browser's "save page" dialog away.
            key: "Mod-s",
            preventDefault: true,
            run: () => {
              savedFlash = 1;
              render();
              setTimeout(() => { savedFlash = 0; render(); }, 1200);
              return true;
            },
          },
        ]),
        theme,
        EditorView.contentAttributes.of({ "aria-label": host.getAttribute("aria-label") || "Editor" }),
        yCollab(text, provider.awareness),
        EditorView.updateListener.of((update) => {
          if (cursor && (update.selectionSet || update.docChanged)) {
            const head = update.state.selection.main.head;
            const line = update.state.doc.lineAt(head);
            cursor.textContent = `Ln ${line.number}, Col ${head - line.from + 1}`;
          }
        }),
      ],
    }),
  });

  // A diagnostic link (?line=N) moves the cursor there once the text has arrived.
  const wanted = Number(new URLSearchParams(location.search).get("line"));
  if (wanted > 0) {
    provider.once("sync", () => {
      const line = view.state.doc.line(Math.min(wanted, view.state.doc.lines));
      view.dispatch({ selection: { anchor: line.from }, scrollIntoView: true });
      view.focus();
    });
  }
  render();
  renderPresence();
}

// Last, so every module-level definition above exists when the editor starts.
const host = document.getElementById("editor");
if (host) start(host);
