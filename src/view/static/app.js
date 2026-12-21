// Scriptorium client behaviour: dialogs, the file context menu, confirmation prompts and build
// progress polling. Rendering stays on the server; the editor is its own module (editor.js).
"use strict";

document.addEventListener("DOMContentLoaded", () => {
  setUpDialogs();
  setUpConfirmations();
  setUpFileMenu();

  const progress = document.querySelector("[data-build-status-url]");
  if (progress) pollBuild(progress.dataset.buildStatusUrl);
});

// ---------- Dialogs ----------
function openDialog(dialog, value) {
  if (!dialog) return;
  const input = dialog.querySelector("input[type=text]");
  if (input && value !== undefined) input.value = value;
  dialog.showModal();
  if (input) {
    input.focus();
    const end = input.value.length;
    const dot = input.value.lastIndexOf(".");
    const slash = input.value.lastIndexOf("/");
    // Select the base name (without folder and extension), as file managers do.
    if (end > 0) input.setSelectionRange(slash + 1, dot > slash ? dot : end);
  }
}

function setUpDialogs() {
  document.querySelectorAll("[data-open-dialog]").forEach((button) => {
    button.addEventListener("click", () => openDialog(document.getElementById(button.dataset.openDialog), ""));
  });
  document.querySelectorAll("dialog").forEach((dialog) => {
    dialog.querySelectorAll("[data-close-dialog]").forEach((button) => button.addEventListener("click", () => dialog.close()));
    // Clicking the backdrop closes the dialog.
    dialog.addEventListener("click", (event) => { if (event.target === dialog) dialog.close(); });
  });
  // After an invitation change the server redirects back with the dialog marked to reopen.
  const reopen = document.querySelector("[data-open-on-load]");
  if (reopen) openDialog(document.getElementById(reopen.dataset.openDialog));
}

function confirmAction(message, acceptLabel) {
  const dialog = document.getElementById("confirm-dialog");
  if (!dialog || typeof dialog.showModal !== "function") return Promise.resolve(window.confirm(message));
  document.getElementById("confirm-message").textContent = message;
  document.getElementById("confirm-accept").textContent = acceptLabel || "Delete";
  dialog.returnValue = "";
  dialog.showModal();
  document.getElementById("confirm-accept").focus();
  return new Promise((resolve) => {
    dialog.addEventListener("close", () => resolve(dialog.returnValue === "confirm"), { once: true });
  });
}

function setUpConfirmations() {
  document.querySelectorAll("form[data-confirm]").forEach((form) => {
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const label = form.dataset.confirmLabel || (form.action.includes("/restore") ? "Restore" : "Delete");
      if (await confirmAction(form.dataset.confirm, label)) form.submit();
    });
  });
}

// ---------- File context menu ----------
function setUpFileMenu() {
  const list = document.getElementById("file-list");
  const menu = document.getElementById("file-menu");
  if (!list || !menu) return;
  const projectId = list.dataset.projectId;
  const actionForm = document.getElementById("file-action-form");
  const item = (name) => menu.querySelector(`[data-action="${name}"]`);
  let target = null;

  function close() {
    if (menu.hidden) return;
    menu.hidden = true;
    if (target && target !== list) target.classList.remove("menu-target");
    target = null;
  }

  function open(li, x, y) {
    close();
    target = li;
    if (li !== list) li.classList.add("menu-target");
    const isFile = Boolean(li.dataset.fileId);
    const isMain = li.dataset.main === "1";
    item("open").hidden = !isFile;
    item("rename").hidden = !isFile;
    item("main").hidden = !isFile || li.dataset.buildable !== "1";
    item("main").disabled = isMain;
    item("delete").hidden = !isFile;
    item("delete").disabled = isMain;
    item("new-here").hidden = isFile;
    menu.querySelector("[data-sep]").hidden = !isFile;
    menu.querySelector("[data-note]").textContent = isMain ? "This is the main document; choose another before deleting it." : "";
    menu.hidden = false;
    const rect = menu.getBoundingClientRect();
    menu.style.left = `${Math.min(x, window.innerWidth - rect.width - 8)}px`;
    menu.style.top = `${Math.min(y, window.innerHeight - rect.height - 8)}px`;
    const first = [...menu.querySelectorAll("button")].find((b) => !b.hidden && !b.disabled);
    if (first) first.focus();
  }

  function submit(action, path) {
    actionForm.action = action;
    actionForm.querySelector("input[name=path]").value = path || "";
    actionForm.submit();
  }

  // The whole file sidebar answers right-clicks; text fields keep the browser's own menu.
  const sidebar = list.closest(".files") || list;
  list.dataset.folder = "";
  sidebar.addEventListener("contextmenu", (event) => {
    if (event.target.closest("input, select, textarea")) return;
    event.preventDefault();
    const li = event.target.closest("li[data-file-id], li[data-folder]");
    open(li || list, event.clientX, event.clientY);
  });
  list.addEventListener("keydown", (event) => {
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      const li = event.target.closest("li[data-file-id], li[data-folder]");
      if (!li) return;
      event.preventDefault();
      const r = li.getBoundingClientRect();
      open(li, r.left + 24, r.bottom);
    }
  });

  menu.addEventListener("click", async (event) => {
    const button = event.target.closest("button[data-action]");
    if (!button || !target) return;
    const li = target;
    const path = li.dataset.path;
    const fileUrl = `/projects/${projectId}/files/${li.dataset.fileId}`;
    close();
    switch (button.dataset.action) {
      case "open":
        window.location.href = `/projects/${projectId}?file=${li.dataset.fileId}`;
        break;
      case "rename": {
        const dialog = document.getElementById("rename-dialog");
        dialog.querySelector("form").action = `${fileUrl}/rename`;
        openDialog(dialog, path);
        break;
      }
      case "main":
        submit(`/projects/${projectId}/main-file`, path);
        break;
      case "new-here":
        openDialog(document.getElementById("new-file-dialog"), li.dataset.folder);
        break;
      case "delete":
        if (await confirmAction(`Delete ${path}? Earlier revisions keep their copy.`, "Delete")) submit(`${fileUrl}/delete`);
        break;
      default:
        break;
    }
  });
  menu.addEventListener("keydown", (event) => {
    const buttons = [...menu.querySelectorAll("button")].filter((b) => !b.hidden && !b.disabled);
    const index = buttons.indexOf(document.activeElement);
    if (event.key === "Escape") { event.preventDefault(); const t = target; close(); if (t) (t.querySelector("a") || t).focus(); }
    else if (event.key === "ArrowDown") { event.preventDefault(); buttons[(index + 1) % buttons.length].focus(); }
    else if (event.key === "ArrowUp") { event.preventDefault(); buttons[(index - 1 + buttons.length) % buttons.length].focus(); }
  });
  document.addEventListener("click", (event) => { if (!menu.contains(event.target)) close(); });
  document.addEventListener("scroll", close, true);
  window.addEventListener("resize", close);
  window.addEventListener("blur", close);
}

function pollBuild(url) {
  const tick = async () => {
    try {
      const response = await fetch(url, { headers: { Accept: "application/json" } });
      if (response.ok) {
        const body = await response.json();
        if (body.finished) {
          if (!window.scriptoriumDirty || !window.scriptoriumDirty()) window.location.reload();
          else document.querySelector("[data-build-status-url]").textContent =
            "Build finished. Reconnect to save your offline edits, then reload to see the result.";
          return;
        }
      }
    } catch (_) { /* retry on the next tick */ }
    setTimeout(tick, 1000);
  };
  setTimeout(tick, 800);
}
