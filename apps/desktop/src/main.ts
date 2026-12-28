import { Channel, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import desktopPackage from "../package.json";
import {
  detectLocale,
  getLocale,
  setLocale,
  t,
  translateBackend,
  translateHint,
  type Locale,
} from "./i18n";

interface AccessSession {
  clientId: string;
  kind: string;
  name: string;
  transport: string;
  peer: string;
  path: string;
  rttMs: number | null;
  connections: number;
  connectedSecs: number;
  idleSecs: number;
  writePaths: string[];
  lockPaths: string[];
}

interface ShareStatus {
  active: boolean;
  path: string | null;
  invites: string[];
  sessions: AccessSession[];
  writable: boolean;
}

interface MountStatus {
  active: boolean;
  mountpoint: string | null;
  shareName: string | null;
  path: string | null;
  rttMs: number | null;
}

interface AppStatus {
  share: ShareStatus;
  mount: MountStatus;
  drives: string[];
  mountReady: boolean;
  mountHint: string;
  usesDriveLetters: boolean;
  defaultMountpoint: string;
  mobile: boolean;
  android: boolean;
  clientActive: boolean;
  clientShareName: string | null;
  clientPath: string | null;
  clientRttMs: number | null;
  clientWritable: boolean;
}

interface RemoteEntry {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
}

interface AppInfo {
  version: string;
  autoCheck: boolean;
}

interface UpdateCheck {
  currentVersion: string;
  latestVersion: string;
  available: boolean;
  notes: string;
  canInstall: boolean;
  installKind: string;
}

interface DownloadEvent {
  event: "started" | "progress" | "finished";
  contentLength?: number | null;
  downloaded?: number;
}

type MessageState =
  | { kind: "none" }
  | { kind: "text"; key: string; vars?: Record<string, string | number>; error: boolean }
  | { kind: "backend"; raw: string; error: boolean };

type DesktopView = "share" | "mount";

const viewKey = "linkdir.view";

const skipUpdateKey = "linkdir.skipUpdate";

const state = {
  folder: "",
  invite: "",
  shareWritable: true,
  mountpoint: "",
  remotePath: "",
  entries: [] as RemoteEntry[],
  previewConnected: false,
  previewSharing: false,
  openedRemote: false,
  uploading: false,
  view: readSavedView(),
  message: { kind: "none" } as MessageState,
  appVersion: "",
  autoCheck: false,
  update: null as UpdateCheck | null,
  updateVisible: false,
  updateBusy: false,
  updateProgress: 0,
};

function readSavedView(): DesktopView {
  const saved = localStorage.getItem(viewKey);
  return saved === "mount" ? "mount" : "share";
}

function setView(view: DesktopView) {
  state.view = view;
  localStorage.setItem(viewKey, view);
}

function captureInputs() {
  const sharePath = document.querySelector<HTMLInputElement>("#share-path");
  if (sharePath) state.folder = sharePath.value;
  const inviteInput = document.querySelector<HTMLInputElement>("#invite-input");
  if (inviteInput) state.invite = inviteInput.value;
  const shareAccess = document.querySelector<HTMLSelectElement>("#share-access");
  if (shareAccess) state.shareWritable = shareAccess.value !== "read";
  const driveSelect = document.querySelector<HTMLSelectElement>("#drive-select");
  if (driveSelect) state.mountpoint = driveSelect.value;
  const mountPath = document.querySelector<HTMLInputElement>("#mount-path");
  if (mountPath) state.mountpoint = mountPath.value;
}

function previewMobile(): boolean {
  return new URLSearchParams(location.search).has("mobile");
}

function previewAndroid(): boolean {
  return new URLSearchParams(location.search).has("android");
}

let toastTimer: number | undefined;
let toastStamp = "";

function setMessage(key: string, vars?: Record<string, string | number>, error = false) {
  state.message = { kind: "text", key, vars, error };
}

function setBackendError(error: unknown) {
  state.message = { kind: "backend", raw: String(error), error: true };
}

function dismissMessage() {
  if (toastTimer !== undefined) {
    window.clearTimeout(toastTimer);
    toastTimer = undefined;
  }
  toastStamp = "";
  state.message = { kind: "none" };
}

function isStickyMessage(): boolean {
  if (state.message.kind === "backend") return false;
  if (state.message.kind !== "text") return false;
  return state.message.key === "mobile.opening" || state.message.key === "mobile.uploading";
}

function scheduleToastHide() {
  if (!isPhoneUi()) return;
  const stamp = JSON.stringify(state.message);
  if (stamp === toastStamp) return;
  toastStamp = stamp;
  if (toastTimer !== undefined) {
    window.clearTimeout(toastTimer);
    toastTimer = undefined;
  }
  if (state.message.kind === "none" || isStickyMessage()) return;
  const delay = currentMessage().error ? 5000 : 3600;
  toastTimer = window.setTimeout(() => {
    dismissMessage();
    void currentStatus().then((status) => render(status));
  }, delay);
}

function currentMessage(): { text: string; error: boolean } {
  if (state.message.kind === "text") {
    return { text: t(state.message.key, state.message.vars), error: state.message.error };
  }
  if (state.message.kind === "backend") {
    return { text: translateBackend(state.message.raw), error: true };
  }
  return { text: "", error: false };
}

function isPhoneUi(): boolean {
  const platform = document.body.dataset.platform;
  return platform === "android" || platform === "mobile";
}

function renderStatusToast(): string {
  if (!isPhoneUi()) return "";
  const message = currentMessage();
  if (!message.text) return "";
  return `<div class="status-overlay" data-dismiss-toast><div class="status-toast ${message.error ? "error" : "ok"}" role="status">${escapeHtml(message.text)}</div></div>`;
}

function paintLiveStatus(text: string) {
  const toast = document.querySelector(".status-toast");
  if (toast) {
    toast.textContent = text;
    return;
  }
  const footer = document.querySelector(".footer span:last-child");
  if (footer) footer.textContent = text;
}

async function refresh(): Promise<AppStatus> {
  try {
    return await invoke<AppStatus>("get_status");
  } catch (error) {
    if (previewMobile() || previewAndroid()) return previewStatus();
    throw error;
  }
}

function previewStatus(): AppStatus {
  return {
    share: state.previewSharing
      ? {
          active: true,
          path: state.folder || "/storage/emulated/0/Download",
          invites: ["iroh:preview-invite", "192.168.1.8:17420#preview#fingerprint"],
          sessions: [],
          writable: state.shareWritable,
        }
      : { active: false, path: null, invites: [], sessions: [], writable: true },
    mount: { active: false, mountpoint: null, shareName: null, path: null, rttMs: null },
    drives: [],
    mountReady: false,
    mountHint: "mobile_files",
    usesDriveLetters: false,
    defaultMountpoint: "",
    mobile: true,
    android: previewAndroid(),
    clientActive: state.previewConnected,
    clientShareName: state.previewConnected ? "预览共享" : null,
    clientPath: state.previewConnected ? "direct" : null,
    clientRttMs: state.previewConnected ? 24 : null,
    clientWritable: true,
  };
}

async function currentStatus(): Promise<AppStatus> {
  try {
    return await refresh();
  } catch (error) {
    if (previewMobile() || previewAndroid()) return previewStatus();
    throw error;
  }
}

function currentMountpoint(status: AppStatus): string {
  return state.mountpoint || status.defaultMountpoint;
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function sessionKindLabel(kind: string): string {
  if (kind === "mount") return t("share.kindMount");
  if (kind === "cli") return t("share.kindCli");
  if (kind === "mobile") return t("share.kindMobile");
  return t("share.kindUnknown");
}

function shortInvite(invite: string): string {
  if (invite.length <= 42) return invite;
  return `${invite.slice(0, 20)}…${invite.slice(-12)}`;
}

function applyWindowTitle() {
  document.title = state.appVersion ? `${t("app.name")} ${state.appVersion}` : t("app.name");
}

function renderBrandTitle(): string {
  const version = state.appVersion
    ? ` <span class="app-version">${escapeHtml(state.appVersion)}</span>`
    : "";
  return `<h1>${t("app.name")}${version}</h1>`;
}

function inviteLabel(invite: string): string {
  return invite.startsWith("iroh:") ? t("share.inviteWan") : t("share.inviteLan");
}

function pathLabel(path: string | null | undefined, transport?: string): string {
  const value = path || (transport === "wan" ? "unknown" : transport === "lan" ? "lan" : "unknown");
  if (value === "lan") return t("share.pathLan");
  if (value === "direct") return t("share.pathDirect");
  if (value === "relay") return t("share.pathRelay");
  if (value === "mixed") return t("share.pathMixed");
  return t("share.pathUnknown");
}

function linkText(path: string | null | undefined, rttMs: number | null | undefined, transport?: string): string {
  const parts = [pathLabel(path, transport)];
  if (rttMs != null) parts.push(t("share.rtt", { ms: rttMs }));
  return parts.join(" · ");
}

function isRelayPath(path: string | null | undefined): boolean {
  return path === "relay" || path === "mixed";
}

function renderShareAccess(status: AppStatus): string {
  if (status.share.active) {
    return `<p class="status-line">${
      status.share.writable ? t("share.accessWrite") : t("share.accessRead")
    }</p>`;
  }
  return `<label class="share-access">${t("share.accessLabel")}
      <select id="share-access">
        <option value="write" ${state.shareWritable ? "selected" : ""}>${t("share.accessWriteOption")}</option>
        <option value="read" ${state.shareWritable ? "" : "selected"}>${t("share.accessReadOption")}</option>
      </select>
    </label>`;
}

function renderInvite(invite: string): string {
  const safe = escapeHtml(invite);
  return `
        <div class="invite-item">
          <div>
            <div class="invite-label">${inviteLabel(invite)}</div>
            <div class="invite-box" title="${safe}">${escapeHtml(shortInvite(invite))}</div>
          </div>
          <button class="secondary" data-copy="${safe}">${t("share.copy")}</button>
        </div>`;
}

function renderSessions(sessions: AccessSession[]): string {
  if (!sessions.length) {
    return `<div id="share-sessions"><p class="hint">${t("share.sessionsEmpty")}</p></div>`;
  }
  const rows = sessions
    .map((session) => {
      const details = [
        `${sessionKindLabel(session.kind)} · ${linkText(session.path, session.rttMs, session.transport)}`,
      ];
      if (isRelayPath(session.path)) {
        details.push(t("share.relayHint"));
      }
      if (session.writePaths.length) {
        details.push(t("share.writePaths", { paths: escapeHtml(session.writePaths.join("、")) }));
      }
      if (session.lockPaths.length) {
        details.push(t("share.lockPaths", { paths: escapeHtml(session.lockPaths.join("、")) }));
      }
      return `
        <div class="session-item">
          <div>
            <strong>${escapeHtml(session.name)}</strong>
            <div class="hint">${details.join(" · ")}</div>
          </div>
          <button class="secondary" data-kick="${escapeHtml(session.clientId)}">${t("share.kick")}</button>
        </div>`;
    })
    .join("");
  return `<div id="share-sessions"><div class="session-list"><h3>${t("share.sessions")}</h3>${rows}</div></div>`;
}

function renderUpdateBar(): string {
  return `<div class="update-bar">
      <button class="linkish" id="check-update" ${state.updateBusy ? "disabled" : ""}>${
        state.updateBusy ? t("update.checking") : t("update.check")
      }</button>
    </div>`;
}

function renderUpdateDialog(): string {
  if (!state.updateVisible || !state.update) return "";
  const notes = state.update.notes.trim() || t("update.notesEmpty");
  const action = state.update.canInstall ? t("update.now") : t("update.open");
  const progress =
    state.updateBusy && state.updateProgress > 0
      ? `<p class="hint">${t("update.downloading", { percent: state.updateProgress })}</p>`
      : state.updateBusy
        ? `<p class="hint">${t("update.installing")}</p>`
        : "";
  return `<div class="status-overlay update-overlay">
      <div class="update-dialog" role="dialog" aria-modal="true">
        <h2>${t("update.available", { version: state.update.latestVersion })}</h2>
        <p class="hint">${t("update.current", { version: state.update.currentVersion })}</p>
        <pre class="update-notes">${escapeHtml(notes)}</pre>
        ${progress}
        <div class="row">
          <button id="install-update" ${state.updateBusy ? "disabled" : ""}>${action}</button>
          <button class="secondary" id="later-update" ${state.updateBusy ? "disabled" : ""}>${t("update.later")}</button>
          <button class="secondary" id="skip-update" ${state.updateBusy ? "disabled" : ""}>${t("update.skip")}</button>
        </div>
      </div>
    </div>`;
}

function renderLegal(): string {
  return `
      <details class="legal">
        <summary>${t("legal.summary")}</summary>
        <p>
          ${t("legal.before")}
          <button class="linkish" data-open-url="https://github.com/winfsp/winfsp">WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos</button>
          ${t("legal.after")}
          <button class="linkish" data-open-url="https://github.com/SnowflakePowered/winfsp-rs">winfsp</button>
          ${t("legal.end")}
        </p>
      </details>`;
}

function renderStatusBadges(status: AppStatus): string {
  const badges = [];
  if (status.share.active) {
    badges.push(`<button class="badge" data-view="share">${t("status.sharing")}</button>`);
  }
  if (status.mount.active) {
    badges.push(
      `<button class="badge" data-view="mount">${t("status.mounted", {
        mountpoint: status.mount.mountpoint || "",
      })}</button>`,
    );
  }
  return badges.join("");
}

function renderTabs(): string {
  return `
      <div class="tabs" role="tablist">
        <button class="tab ${state.view === "share" ? "active" : ""}" data-view="share" role="tab" aria-selected="${
          state.view === "share"
        }">${t("nav.share")}</button>
        <button class="tab ${state.view === "mount" ? "active" : ""}" data-view="mount" role="tab" aria-selected="${
          state.view === "mount"
        }">${t("nav.mount")}</button>
      </div>`;
}

let pollTimer: number | undefined;
let lastSessionStamp = "";
let lastLinkStamp = "";

function sessionStamp(sessions: AccessSession[]): string {
  return JSON.stringify(sessions);
}

function linkStamp(status: AppStatus): string {
  return JSON.stringify({
    mountPath: status.mount.path,
    mountRtt: status.mount.rttMs,
    clientPath: status.clientPath,
    clientRtt: status.clientRttMs,
  });
}

function paintLink(id: string, path: string | null, rttMs: number | null) {
  const line = document.querySelector(`#${id}`);
  if (line) {
    const text = linkText(path, rttMs);
    line.textContent = id === "mount-link" ? t("mount.link", { path: text }) : id === "client-link" ? t("mobile.link", { path: text }) : text;
  }
  const hint = document.querySelector(`#${id}-hint`);
  if (isRelayPath(path)) {
    if (hint) {
      hint.textContent = t("share.relayHint");
      return;
    }
    line?.insertAdjacentHTML("afterend", `<p class="hint" id="${id}-hint">${t("share.relayHint")}</p>`);
    return;
  }
  hint?.remove();
}

function bindKickButtons() {
  document.querySelectorAll<HTMLButtonElement>("[data-kick]").forEach((button) => {
    button.addEventListener("click", async () => {
      const clientId = button.dataset.kick;
      if (!clientId) return;
      if (!window.confirm(t("share.kickConfirm"))) return;
      try {
        await invoke("kick_session", { clientId });
        setMessage("msg.sessionKicked");
      } catch (error) {
        setBackendError(error);
      }
      render(await refresh());
    });
  });
}

function needsPolling(status: AppStatus): boolean {
  return status.share.active || status.mount.active || status.clientActive;
}

function ensurePolling(status: AppStatus) {
  lastSessionStamp = sessionStamp(status.share.sessions || []);
  lastLinkStamp = linkStamp(status);
  if (needsPolling(status) && pollTimer === undefined) {
    pollTimer = window.setInterval(async () => {
      try {
        const next = await refresh();
        if (!needsPolling(next)) {
          render(next);
          return;
        }
        const sessionChanged = sessionStamp(next.share.sessions || []) !== lastSessionStamp;
        const linkChanged = linkStamp(next) !== lastLinkStamp;
        if (!sessionChanged && !linkChanged) return;
        lastSessionStamp = sessionStamp(next.share.sessions || []);
        lastLinkStamp = linkStamp(next);
        if (sessionChanged) {
          const host = document.querySelector("#share-sessions");
          if (host) {
            host.outerHTML = renderSessions(next.share.sessions || []);
            bindKickButtons();
          }
        }
        if (next.mount.active) paintLink("mount-link", next.mount.path, next.mount.rttMs);
        if (next.clientActive) paintLink("client-link", next.clientPath, next.clientRttMs);
        const badges = document.querySelector(".badges");
        if (badges) {
          badges.innerHTML = renderStatusBadges(next);
          bindViewSwitch();
        }
      } catch {
        // 轮询失败时等下一次。
      }
    }, 2000);
  } else if (!needsPolling(status) && pollTimer !== undefined) {
    window.clearInterval(pollTimer);
    pollTimer = undefined;
  }
}

async function syncBackendLocale() {
  try {
    await invoke("set_locale", { locale: getLocale() });
  } catch {
    // 浏览器预览没有 Tauri 后端时忽略。
  }
}

function render(status: AppStatus) {
  const root = document.querySelector<HTMLDivElement>("#app");
  if (!root) return;
  document.body.dataset.platform = status.android || previewAndroid() ? "android" : status.mobile || previewMobile() ? "mobile" : "desktop";
  if (document.body.dataset.platform !== "desktop") {
    fitPhoneViewport();
    scheduleToastHide();
  }
  if (status.android || previewAndroid()) {
    renderAndroid(status);
    return;
  }
  if (status.mobile || previewMobile()) {
    renderMobile(status);
    return;
  }

  const mountpoint = currentMountpoint(status);
  const [primaryInvite, ...otherInvites] = status.share.invites;
  const shareInvites = primaryInvite
    ? `${renderInvite(primaryInvite)}${
        otherInvites.length
          ? `<details class="more-invites"><summary>${t("share.moreInvites", {
              count: otherInvites.length,
            })}</summary>${otherInvites.map(renderInvite).join("")}</details>`
          : ""
      }`
    : "";

  const mountTarget = status.usesDriveLetters
    ? `<select id="drive-select">${status.drives
        .map(
          (drive) =>
            `<option value="${drive}" ${drive === mountpoint ? "selected" : ""}>${drive}</option>`,
        )
        .join("")}</select>`
    : `<div class="row">
          <input id="mount-path" placeholder="${t("mount.pathPlaceholder")}" value="${escapeHtml(mountpoint)}" />
          <button class="secondary" id="pick-mount">${t("mount.pickFolder")}</button>
        </div>`;

  const message = currentMessage();
  const locale = getLocale();
  const mountHint = status.mountReady ? "" : `<p class="hint">${translateHint(status.mountHint)}</p>`;

  root.innerHTML = `
    <div class="app">
      <header class="hero">
        <div class="brand">
          <img class="brand-mark" src="/logo.svg" alt="" width="44" height="44" />
          <div>
            ${renderBrandTitle()}
            <p>${t("app.tagline")}</p>
          </div>
        </div>
        <div class="hero-side">
          <label class="lang-switch">
            <select id="locale-select" aria-label="${t("lang.label")}">
              <option value="zh-CN" ${locale === "zh-CN" ? "selected" : ""}>${t("lang.zh")}</option>
              <option value="en" ${locale === "en" ? "selected" : ""}>${t("lang.en")}</option>
            </select>
          </label>
          <div class="badges">${renderStatusBadges(status)}</div>
        </div>
      </header>

      ${renderTabs()}

      <section class="panel">
        ${
          state.view === "share"
            ? `<article class="card">
          <h2>${t("share.title")}</h2>
          ${status.share.active ? "" : `<p class="hint">${t("share.hint")}</p>`}
          <input id="share-path" placeholder="${t("share.pathPlaceholder")}" value="${escapeHtml(state.folder || status.share.path || "")}" ${status.share.active ? "disabled" : ""} />
          ${renderShareAccess(status)}
          <div class="row">
            ${
              status.share.active
                ? `<button class="danger" id="stop-share">${t("share.stop")}</button>`
                : `<button class="secondary" id="pick-folder">${t("share.pickFolder")}</button>
                   <button id="start-share">${t("share.start")}</button>`
            }
          </div>
          ${status.share.active ? `<div class="invite-list">${shareInvites}</div>` : ""}
          ${status.share.active ? renderSessions(status.share.sessions) : ""}
        </article>`
            : `<article class="card">
          <h2>${t("mount.title")}</h2>
          ${
            status.mount.active
              ? `<p class="status-line">${t("mount.active", {
                  mountpoint: status.mount.mountpoint || "",
                })}${status.mount.shareName ? ` · ${escapeHtml(status.mount.shareName)}` : ""}</p>
                 ${status.mount.path ? `<p class="status-line" id="mount-link">${t("mount.link", { path: escapeHtml(linkText(status.mount.path, status.mount.rttMs)) })}</p>${
                   isRelayPath(status.mount.path) ? `<p class="hint" id="mount-link-hint">${t("share.relayHint")}</p>` : ""
                 }` : ""}
                 <div class="row">
                   <button class="secondary" id="open-drive">${t("mount.open", {
                     mountpoint: status.mount.mountpoint || "",
                   })}</button>
                   <button class="danger" id="unmount-drive">${t("mount.unmount")}</button>
                 </div>`
              : `${status.mountReady ? `<p class="hint">${status.usesDriveLetters ? t("mount.hintDrive") : t("mount.hintFolder")}</p>` : ""}
                 <input id="invite-input" placeholder="${t("mount.invitePlaceholder")}" value="${escapeHtml(state.invite)}" />
                 ${mountTarget}
                 <div class="row">
                   <button id="mount-drive" ${status.mountReady ? "" : "disabled"}>${
                     status.usesDriveLetters ? t("mount.toDrive") : t("mount.toFolder")
                   }</button>
                 </div>
                 ${mountHint}`
          }
        </article>`
        }
      </section>

      <footer class="footer">
        <span>${t("footer.tray")}</span>
        <span class="${message.error ? "error" : "ok"}">${message.text}</span>
      </footer>
      ${renderUpdateBar()}
      ${renderLegal()}
    </div>
    ${renderUpdateDialog()}
  `;

  bind(status);
  bindUpdate();
  ensurePolling(status);
}

function renderShareCard(status: AppStatus, shareInvites: string): string {
  return `<article class="card">
          <h2>${t("share.title")}</h2>
          ${status.share.active ? "" : `<p class="hint">${status.android ? t("android.shareHint") : t("share.hint")}</p>`}
          <input id="share-path" placeholder="${t("share.pathPlaceholder")}" value="${escapeHtml(state.folder || status.share.path || "")}" ${status.share.active ? "disabled" : ""} />
          ${renderShareAccess(status)}
          <div class="row">
            ${
              status.share.active
                ? `<button class="danger" id="stop-share">${t("share.stop")}</button>`
                : `<button class="secondary" id="pick-folder">${t("share.pickFolder")}</button>
                   <button id="start-share">${t("share.start")}</button>`
            }
          </div>
          ${status.share.active ? `<div class="invite-list">${shareInvites}</div>` : ""}
          ${status.share.active ? renderSessions(status.share.sessions) : ""}
        </article>`;
}

function renderRemoteRows(writable: boolean): string {
  return state.entries
    .map(
      (entry) => `
        <div class="file-row">
          <button class="file-open" data-path="${escapeHtml(entry.path)}" data-dir="${entry.isDir}">
            <strong>${entry.isDir ? "📁" : "📄"} ${escapeHtml(entry.name)}</strong>
            <span>${entry.isDir ? "" : entry.size}</span>
          </button>
          ${
            writable
              ? `<div class="file-actions">
            <button class="secondary" data-rename="${escapeHtml(entry.path)}" data-name="${escapeHtml(entry.name)}">${t("mobile.rename")}</button>
            <button class="danger" data-delete="${escapeHtml(entry.path)}">${t("mobile.delete")}</button>
          </div>`
              : ""
          }
        </div>`,
    )
    .join("");
}

function renderAndroidConnect(status: AppStatus): string {
  const rows = renderRemoteRows(status.clientWritable);
  return `<article class="card">
        <h2>${t("mobile.title")}</h2>
        <input id="invite-input" placeholder="${t("mount.invitePlaceholder")}" value="${escapeHtml(state.invite)}" ${
          status.clientActive ? "disabled" : ""
        } />
        <div class="row">
          ${
            status.clientActive
              ? `<button class="danger" id="disconnect-client">${t("mobile.disconnect")}</button>`
              : `<button id="connect-client">${t("mobile.connect")}</button>`
          }
        </div>
        ${
          status.clientActive && status.clientPath
            ? `<p class="status-line" id="client-link">${t("mobile.link", {
                path: escapeHtml(linkText(status.clientPath, status.clientRttMs)),
              })}</p>${isRelayPath(status.clientPath) ? `<p class="hint" id="client-link-hint">${t("share.relayHint")}</p>` : ""}`
            : ""
        }
        ${status.clientActive ? `<p class="hint">${status.clientWritable ? t("mobile.filesHint") : t("mobile.filesHintRead")}</p>` : ""}
        ${
          status.clientActive
            ? `<div class="row">
                ${state.remotePath ? `<button class="secondary" id="remote-up">${t("mobile.up")}</button>` : ""}
                ${
                  status.clientWritable
                    ? `<button class="secondary" id="remote-mkdir">${t("mobile.mkdir")}</button>
                <button id="remote-upload" ${state.uploading ? "disabled" : ""}>${t("mobile.upload")}</button>
                ${state.openedRemote ? `<button class="secondary" id="remote-sync">${t("mobile.sync")}</button>` : ""}`
                    : ""
                }
              </div>
              <input id="upload-input" type="file" hidden />
              <div class="file-list">${rows || `<p class="hint">${t("mobile.empty")}</p>`}</div>`
            : ""
        }
      </article>`;
}

function renderAndroid(status: AppStatus) {
  const root = document.querySelector<HTMLDivElement>("#app");
  if (!root) return;
  const [primaryInvite, ...otherInvites] = status.share.invites;
  const shareInvites = primaryInvite
    ? `${renderInvite(primaryInvite)}${
        otherInvites.length
          ? `<details class="more-invites"><summary>${t("share.moreInvites", {
              count: otherInvites.length,
            })}</summary>${otherInvites.map(renderInvite).join("")}</details>`
          : ""
      }`
    : "";
  const locale = getLocale();
  root.innerHTML = `
    ${renderStatusToast()}
    <div class="app">
      <header class="hero">
        <div class="brand">
          <img class="brand-mark" src="/logo.svg" alt="" width="44" height="44" />
          <div>
            ${renderBrandTitle()}
            <p>${t("app.tagline")}</p>
          </div>
        </div>
        <div class="hero-side">
          <label class="lang-switch">
            <select id="locale-select" aria-label="${t("lang.label")}">
              <option value="zh-CN" ${locale === "zh-CN" ? "selected" : ""}>${t("lang.zh")}</option>
              <option value="en" ${locale === "en" ? "selected" : ""}>${t("lang.en")}</option>
            </select>
          </label>
          <div class="badges">${renderStatusBadges(status)}</div>
        </div>
      </header>
      ${renderTabs()}
      <section class="panel">
        ${state.view === "share" ? renderShareCard(status, shareInvites) : renderAndroidConnect(status)}
      </section>
      <footer class="footer">
        <span>${t("android.footer")}</span>
      </footer>
      ${renderUpdateBar()}
    </div>
    ${renderUpdateDialog()}
  `;
  bind(status);
  bindMobile();
  bindUpdate();
  ensurePolling(status);
}

function renderMobile(status: AppStatus) {
  const root = document.querySelector<HTMLDivElement>("#app");
  if (!root) return;
  const locale = getLocale();
  const rows = renderRemoteRows(status.clientWritable);
  root.innerHTML = `
    ${renderStatusToast()}
    <div class="app">
      <header class="hero">
        <div class="brand">
          <img class="brand-mark" src="/logo.svg" alt="" width="44" height="44" />
          <div>
            ${renderBrandTitle()}
            <p>${t("mobile.hint")}</p>
          </div>
        </div>
        <div class="hero-side">
          <label class="lang-switch">
            <select id="locale-select" aria-label="${t("lang.label")}">
              <option value="zh-CN" ${locale === "zh-CN" ? "selected" : ""}>${t("lang.zh")}</option>
              <option value="en" ${locale === "en" ? "selected" : ""}>${t("lang.en")}</option>
            </select>
          </label>
          <div class="badge">${
            status.clientActive
              ? t("mobile.connected", { name: status.clientShareName || "" })
              : t("mobile.disconnected")
          }</div>
        </div>
      </header>
      <article class="card">
        <h2>${t("mobile.title")}</h2>
        <input id="invite-input" placeholder="${t("mount.invitePlaceholder")}" value="${escapeHtml(state.invite)}" ${
          status.clientActive ? "disabled" : ""
        } />
        <div class="row">
          ${
            status.clientActive
              ? `<button class="danger" id="disconnect-client">${t("mobile.disconnect")}</button>`
              : `<button id="connect-client">${t("mobile.connect")}</button>`
          }
        </div>
        ${
          status.clientActive && status.clientPath
            ? `<p class="status-line" id="client-link">${t("mobile.link", {
                path: escapeHtml(linkText(status.clientPath, status.clientRttMs)),
              })}</p>${isRelayPath(status.clientPath) ? `<p class="hint" id="client-link-hint">${t("share.relayHint")}</p>` : ""}`
            : ""
        }
        ${status.clientActive ? `<p class="hint">${status.clientWritable ? t("mobile.filesHint") : t("mobile.filesHintRead")}</p>` : ""}
        ${
          status.clientActive
            ? `<div class="row">
                ${state.remotePath ? `<button class="secondary" id="remote-up">${t("mobile.up")}</button>` : ""}
                ${
                  status.clientWritable
                    ? `<button class="secondary" id="remote-mkdir">${t("mobile.mkdir")}</button>
                <button id="remote-upload" ${state.uploading ? "disabled" : ""}>${t("mobile.upload")}</button>
                ${state.openedRemote ? `<button class="secondary" id="remote-sync">${t("mobile.sync")}</button>` : ""}`
                    : ""
                }
              </div>
              <input id="upload-input" type="file" hidden />
              <div class="file-list">${rows || `<p class="hint">${t("mobile.empty")}</p>`}</div>`
            : ""
        }
      </article>
      <footer class="footer">
        <span>${translateHint(status.mountHint)}</span>
      </footer>
      ${renderUpdateBar()}
    </div>
    ${renderUpdateDialog()}
  `;
  bindMobile();
  bindUpdate();
}

function bindMobile() {
  document.querySelector<HTMLElement>("[data-dismiss-toast]")?.addEventListener("click", async () => {
    dismissMessage();
    render(await currentStatus());
  });
  document.querySelector<HTMLSelectElement>("#locale-select")?.addEventListener("change", async (event) => {
    const value = (event.target as HTMLSelectElement).value;
    if (value !== "zh-CN" && value !== "en") return;
    setLocale(value as Locale);
    applyWindowTitle();
    await syncBackendLocale();
    render(await currentStatus());
  });
  const inviteInput = document.querySelector<HTMLInputElement>("#invite-input");
  inviteInput?.addEventListener("input", () => {
    state.invite = inviteInput.value;
  });
  document.querySelector("#connect-client")?.addEventListener("click", async () => {
    try {
      const invite = (inviteInput?.value || state.invite).trim();
      state.invite = invite;
      if (!invite) throw new Error("need_invite");
      if (isPreviewOnly()) {
        state.previewConnected = true;
        state.remotePath = "";
        state.openedRemote = false;
        state.entries = [
          { name: "docs", path: "docs", isDir: true, size: 0 },
          { name: "readme.txt", path: "readme.txt", isDir: false, size: 12 },
        ];
        setMessage("mobile.connected", { name: "预览共享" });
      } else {
        const connected = await invoke<{ active: boolean; shareName: string }>("connect_client", {
          invite,
        });
        state.remotePath = "";
        state.openedRemote = false;
        state.entries = await invoke<RemoteEntry[]>("list_remote", { path: "" });
        setMessage("mobile.connected", { name: connected.shareName });
      }
    } catch (error) {
      setBackendError(error);
    }
    render(await currentStatus());
  });
  document.querySelector("#disconnect-client")?.addEventListener("click", async () => {
    try {
      if (!isPreviewOnly()) {
        await invoke("disconnect_client");
      }
      state.previewConnected = false;
      state.entries = [];
      state.remotePath = "";
      state.openedRemote = false;
      setMessage("msg.unmounted");
    } catch (error) {
      setBackendError(error);
    }
    render(await currentStatus());
  });
  document.querySelector("#remote-up")?.addEventListener("click", async () => {
    const parent = state.remotePath.split("/").slice(0, -1).join("/");
    await openRemote(parent);
  });
  document.querySelector("#remote-mkdir")?.addEventListener("click", async () => {
    const name = window.prompt(t("mobile.mkdirPrompt"))?.trim();
    if (!name) return;
    try {
      if (isPreviewOnly()) {
        state.entries = [...state.entries, { name, path: joinRemote(state.remotePath, name), isDir: true, size: 0 }];
      } else {
        await invoke("mkdir_remote", { dir: state.remotePath, name });
        await refreshRemote();
      }
      setMessage("mobile.created", { name });
    } catch (error) {
      setBackendError(error);
    }
    render(await currentStatus());
  });
  const uploadInput = document.querySelector<HTMLInputElement>("#upload-input");
  document.querySelector("#remote-upload")?.addEventListener("click", async () => {
    if (state.uploading) return;
    try {
      if (isPreviewOnly() || isAndroidClient()) {
        uploadInput?.click();
        return;
      }
      const selected = await open({ multiple: false, title: t("mobile.upload") });
      if (typeof selected === "string") {
        state.uploading = true;
        setMessage("mobile.uploading", { name: selected.split(/[\\/]/).pop() || selected, percent: 0 });
        render(await currentStatus());
        await invoke("upload_remote", { local: selected, dir: state.remotePath });
        await refreshRemote();
        setMessage("mobile.uploaded");
        state.uploading = false;
        render(await currentStatus());
        return;
      }
      if (selected === null) return;
    } catch {
      state.uploading = false;
      uploadInput?.click();
    }
  });
  uploadInput?.addEventListener("change", async () => {
    const file = uploadInput.files?.[0];
    if (!file) return;
    try {
      if (isPreviewOnly()) {
        state.entries = [
          ...state.entries,
          { name: file.name, path: joinRemote(state.remotePath, file.name), isDir: false, size: file.size },
        ];
        setMessage("mobile.uploaded");
      } else {
        await uploadFileInChunks(file);
        await refreshRemote();
        setMessage("mobile.uploaded");
      }
    } catch (error) {
      setBackendError(error);
    }
    state.uploading = false;
    uploadInput.value = "";
    render(await currentStatus());
  });
  document.querySelector("#remote-sync")?.addEventListener("click", async () => {
    await syncOpenedFiles(true);
    render(await currentStatus());
  });
  document.querySelectorAll<HTMLButtonElement>(".file-open").forEach((button) => {
    button.addEventListener("click", async () => {
      const path = button.dataset.path || "";
      if (button.dataset.dir === "true") {
        await openRemote(path);
        return;
      }
      try {
        if (isPreviewOnly()) {
          const name = path.split("/").pop() || path;
          state.openedRemote = true;
          setMessage("mobile.openedWrite", { name });
        } else {
          const name = path.split("/").pop() || path;
          setMessage("mobile.opening", { name });
          render(await currentStatus());
          await invoke("open_remote_file", { path });
          state.openedRemote = true;
          setMessage("mobile.openedWrite", { name });
        }
      } catch (error) {
        setBackendError(error);
      }
      render(await currentStatus());
    });
  });
  document.querySelectorAll<HTMLButtonElement>("[data-delete]").forEach((button) => {
    button.addEventListener("click", async () => {
      const path = button.dataset.delete || "";
      if (!path || !window.confirm(t("mobile.deleteConfirm", { name: path }))) return;
      try {
        if (isPreviewOnly()) {
          state.entries = state.entries.filter((entry) => entry.path !== path);
        } else {
          await invoke("delete_remote", { path });
          await refreshRemote();
        }
        setMessage("mobile.deleted", { name: path });
      } catch (error) {
        setBackendError(error);
      }
      render(await currentStatus());
    });
  });
  document.querySelectorAll<HTMLButtonElement>("[data-rename]").forEach((button) => {
    button.addEventListener("click", async () => {
      const path = button.dataset.rename || "";
      const current = button.dataset.name || "";
      const name = window.prompt(t("mobile.renamePrompt"), current)?.trim();
      if (!path || !name || name === current) return;
      try {
        if (isPreviewOnly()) {
          state.entries = state.entries.map((entry) =>
            entry.path === path ? { ...entry, name, path: joinRemote(state.remotePath, name) } : entry,
          );
        } else {
          await invoke("rename_remote", { from: path, name });
          await refreshRemote();
        }
        setMessage("mobile.renamed", { name });
      } catch (error) {
        setBackendError(error);
      }
      render(await currentStatus());
    });
  });
}

function isPreviewOnly(): boolean {
  return (
    (previewMobile() || previewAndroid()) &&
    !(window as Window & { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
  );
}

function isAndroidClient(): boolean {
  return previewAndroid() || document.body.dataset.platform === "android";
}

async function uploadFileInChunks(file: File) {
  state.uploading = true;
  setMessage("mobile.uploading", { name: file.name, percent: 0 });
  render(await currentStatus());
  const id = await invoke<string>("upload_begin", { dir: state.remotePath, name: file.name });
  const chunkSize = 256 * 1024;
  let offset = 0;
  while (offset < file.size) {
    const chunk = new Uint8Array(await file.slice(offset, offset + chunkSize).arrayBuffer());
    await invoke("upload_append", { id, data: Array.from(chunk) });
    offset += chunk.byteLength;
    const percent = file.size === 0 ? 100 : Math.min(100, Math.round((offset * 100) / file.size));
    setMessage("mobile.uploading", { name: file.name, percent });
    paintLiveStatus(t("mobile.uploading", { name: file.name, percent }));
  }
  if (file.size === 0) {
    await invoke("upload_append", { id, data: [] });
  }
  await invoke("upload_finish", { id });
}

function joinRemote(dir: string, name: string): string {
  return dir ? `${dir}/${name}` : name;
}

async function refreshRemote() {
  state.entries = await invoke<RemoteEntry[]>("list_remote", { path: state.remotePath });
}

async function syncOpenedFiles(forceMessage: boolean) {
  if (isPreviewOnly() || !state.openedRemote) return;
  try {
    const report = await invoke<{ written: string[] }>("sync_opened_files");
    if (report.written.length) {
      await refreshRemote();
      setMessage("mobile.saved", { count: report.written.length });
    } else if (forceMessage) {
      setMessage("mobile.savedNone");
    }
  } catch (error) {
    setBackendError(error);
  }
}

function checkOpenedFilesOnReturn() {
  // 回到莲匣时先检查一次，再稍等编辑器把文件写完。
  const run = () => {
    void syncOpenedFiles(false).then(async () => {
      if (state.openedRemote) render(await currentStatus());
    });
  };
  run();
  window.setTimeout(run, 800);
}

async function openRemote(path: string) {
  try {
    state.remotePath = path;
    if (isPreviewOnly()) {
      state.entries = path
        ? [{ name: "note.txt", path: `${path}/note.txt`, isDir: false, size: 4 }]
        : [
            { name: "docs", path: "docs", isDir: true, size: 0 },
            { name: "readme.txt", path: "readme.txt", isDir: false, size: 12 },
          ];
    } else {
      state.entries = await invoke<RemoteEntry[]>("list_remote", { path });
    }
  } catch (error) {
    setBackendError(error);
  }
  render(await currentStatus());
}

function bindViewSwitch() {
  document.querySelectorAll<HTMLButtonElement>("[data-view]").forEach((button) => {
    if (button.dataset.bound === "1") return;
    button.dataset.bound = "1";
    button.addEventListener("click", async () => {
      const view = button.dataset.view;
      if (view !== "share" && view !== "mount") return;
      if (state.view === view) return;
      captureInputs();
      setView(view);
      render(await refresh());
    });
  });
}

function bind(status: AppStatus) {
  bindViewSwitch();
  document.querySelector<HTMLSelectElement>("#locale-select")?.addEventListener("change", async (event) => {
    const value = (event.target as HTMLSelectElement).value;
    if (value !== "zh-CN" && value !== "en") return;
    setLocale(value as Locale);
    applyWindowTitle();
    await syncBackendLocale();
    render(await refresh());
  });

  const sharePath = document.querySelector<HTMLInputElement>("#share-path");
  sharePath?.addEventListener("input", () => {
    state.folder = sharePath.value;
  });

  document.querySelector<HTMLSelectElement>("#share-access")?.addEventListener("change", (event) => {
    state.shareWritable = (event.target as HTMLSelectElement).value !== "read";
  });

  document.querySelector("#pick-folder")?.addEventListener("click", async () => {
    try {
      const selected = isPreviewOnly()
        ? "/storage/emulated/0/Download"
        : status.android
          ? await invoke<string | null>("pick_share_folder")
          : await open({ directory: true, multiple: false, title: t("dialog.pickShare") });
      if (typeof selected === "string") {
        state.folder = selected;
        render(await refresh());
      }
    } catch (error) {
      setBackendError(error);
      render(await refresh());
    }
  });

  document.querySelector("#start-share")?.addEventListener("click", async () => {
    try {
      const folder = (sharePath?.value || state.folder).trim();
      if (!folder) throw new Error(t("msg.needShareFolder"));
      state.folder = folder;
      if (isPreviewOnly()) {
        state.previewSharing = true;
      } else {
        await invoke("start_share", { path: folder, writable: state.shareWritable });
      }
      setMessage("msg.shareStarted");
    } catch (error) {
      if (error instanceof Error && error.message === t("msg.needShareFolder")) {
        setMessage("msg.needShareFolder", undefined, true);
      } else {
        setBackendError(error);
      }
    }
    render(await refresh());
  });

  document.querySelector("#stop-share")?.addEventListener("click", async () => {
    try {
      const latest = await refresh();
      if (latest.share.sessions.length > 0) {
        const confirmed = window.confirm(
          t("share.stopConfirm", { count: latest.share.sessions.length }),
        );
        if (!confirmed) return;
      }
      if (isPreviewOnly()) {
        state.previewSharing = false;
      } else {
        await invoke("stop_share");
      }
      setMessage("msg.shareStopped");
    } catch (error) {
      setBackendError(error);
    }
    render(await refresh());
  });

  bindKickButtons();

  document.querySelectorAll<HTMLButtonElement>("[data-copy]").forEach((button) => {
    button.addEventListener("click", async () => {
      const value = button.dataset.copy;
      if (!value) return;
      await writeText(value);
      setMessage("msg.inviteCopied");
      render(await refresh());
    });
  });

  const inviteInput = document.querySelector<HTMLInputElement>("#invite-input");
  inviteInput?.addEventListener("input", () => {
    state.invite = inviteInput.value;
  });

  const driveSelect = document.querySelector<HTMLSelectElement>("#drive-select");
  driveSelect?.addEventListener("change", () => {
    state.mountpoint = driveSelect.value;
  });

  const mountPath = document.querySelector<HTMLInputElement>("#mount-path");
  mountPath?.addEventListener("input", () => {
    state.mountpoint = mountPath.value;
  });

  document.querySelector("#pick-mount")?.addEventListener("click", async () => {
    try {
      const selected = await open({ directory: true, multiple: false, title: t("dialog.pickMount") });
      if (typeof selected === "string") {
        state.mountpoint = selected;
        render(await refresh());
      }
    } catch (error) {
      setBackendError(error);
      render(await refresh());
    }
  });

  document.querySelector("#mount-drive")?.addEventListener("click", async () => {
    try {
      if (!state.invite.trim()) throw new Error(t("msg.needInvite"));
      const mountpoint = currentMountpoint(status).trim();
      if (!mountpoint) throw new Error(t("msg.needMountpoint"));
      await invoke("mount_invite", { invite: state.invite.trim(), mountpoint });
      setMessage("msg.mounted", { mountpoint });
    } catch (error) {
      if (error instanceof Error && error.message === t("msg.needInvite")) {
        setMessage("msg.needInvite", undefined, true);
      } else if (error instanceof Error && error.message === t("msg.needMountpoint")) {
        setMessage("msg.needMountpoint", undefined, true);
      } else {
        setBackendError(error);
      }
    }
    render(await refresh());
  });

  document.querySelector("#unmount-drive")?.addEventListener("click", async () => {
    try {
      await invoke("unmount_drive");
      setMessage("msg.unmounted");
    } catch (error) {
      setBackendError(error);
    }
    render(await refresh());
  });

  document.querySelectorAll<HTMLButtonElement>("[data-open-url]").forEach((button) => {
    button.addEventListener("click", async () => {
      const url = button.dataset.openUrl;
      if (!url) return;
      try {
        await invoke("open_url", { url });
      } catch (error) {
        setBackendError(error);
        render(await refresh());
      }
    });
  });

  document.querySelector("#open-drive")?.addEventListener("click", async () => {
    if (!status.mount.mountpoint) return;
    try {
      await invoke("open_drive", { mountpoint: status.mount.mountpoint });
      setMessage("msg.opened", { mountpoint: status.mount.mountpoint });
    } catch (error) {
      setBackendError(error);
    }
    render(await refresh());
  });
}

function fitPhoneViewport() {
  // 手机 WebView 有时不按屏幕宽度排版，启动时把 viewport 再写一次。
  let meta = document.querySelector<HTMLMetaElement>('meta[name="viewport"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "viewport";
    document.head.appendChild(meta);
  }
  meta.content = "width=device-width, initial-scale=1.0, viewport-fit=cover, shrink-to-fit=no";
}

function bindUpdate() {
  document.querySelector("#check-update")?.addEventListener("click", () => {
    void maybeCheckUpdates(true);
  });
  document.querySelector("#later-update")?.addEventListener("click", async () => {
    state.updateVisible = false;
    render(await currentStatus());
  });
  document.querySelector("#skip-update")?.addEventListener("click", async () => {
    if (state.update?.latestVersion) {
      localStorage.setItem(skipUpdateKey, state.update.latestVersion);
    }
    state.updateVisible = false;
    render(await currentStatus());
  });
  document.querySelector("#install-update")?.addEventListener("click", () => {
    void installAvailableUpdate();
  });
}

async function maybeCheckUpdates(manual: boolean) {
  if (isPreviewOnly() || state.updateBusy) return;
  if (manual) {
    state.updateBusy = true;
    setMessage("update.checking");
    render(await currentStatus());
  }
  try {
    const result = await invoke<UpdateCheck>("check_app_update");
    state.update = result;
    state.appVersion = result.currentVersion;
    const skipped = localStorage.getItem(skipUpdateKey);
    if (result.available && (manual || skipped !== result.latestVersion)) {
      state.updateVisible = true;
      if (manual) dismissMessage();
    } else if (manual) {
      state.updateVisible = false;
      setMessage(result.available ? "update.available" : "update.latest", {
        version: result.latestVersion,
      });
    }
  } catch (error) {
    if (manual) setBackendError(error);
  } finally {
    state.updateBusy = false;
    render(await currentStatus());
  }
}

async function installAvailableUpdate() {
  if (!state.update?.available || state.updateBusy) return;
  const status = await currentStatus();
  if ((status.share.active || status.mount.active || status.clientActive) && !window.confirm(t("update.busy"))) {
    return;
  }
  if (!state.update.canInstall) {
    try {
      await invoke("open_url", { url: "https://github.com/zh1018zzy/LinkDir/releases" });
    } catch (error) {
      setBackendError(error);
      render(await currentStatus());
    }
    return;
  }
  state.updateBusy = true;
  state.updateProgress = 0;
  render(await currentStatus());
  const channel = new Channel<DownloadEvent>();
  channel.onmessage = (event) => {
    if (event.event === "progress" && event.contentLength) {
      state.updateProgress = Math.min(100, Math.round(((event.downloaded || 0) * 100) / event.contentLength));
      const hint = document.querySelector(".update-dialog .hint:last-of-type");
      if (hint) hint.textContent = t("update.downloading", { percent: state.updateProgress });
    }
    if (event.event === "finished") {
      state.updateProgress = 100;
    }
  };
  try {
    await invoke("install_app_update", { onEvent: channel });
  } catch (error) {
    setBackendError(error);
  } finally {
    state.updateBusy = false;
    render(await currentStatus());
  }
}

function scheduleUpdateChecks() {
  if (isPreviewOnly() || !state.autoCheck) return;
  window.setTimeout(() => {
    void maybeCheckUpdates(false);
  }, 2500);
  window.setInterval(() => {
    void maybeCheckUpdates(false);
  }, 6 * 60 * 60 * 1000);
}

async function boot() {
  setLocale(detectLocale());
  applyWindowTitle();
  if (previewMobile() || previewAndroid() || /Android|iPhone|iPad/i.test(navigator.userAgent)) {
    fitPhoneViewport();
  }
  await syncBackendLocale();
  try {
    const info = await invoke<AppInfo>("get_app_info");
    state.appVersion = info.version;
    state.autoCheck = info.autoCheck;
  } catch {
    // 浏览器预览没有后端时，仍用前端包里的版本号，方便核对界面。
    state.appVersion = desktopPackage.version;
    state.autoCheck = false;
  }
  applyWindowTitle();
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState !== "visible") return;
    checkOpenedFilesOnReturn();
  });
  window.addEventListener("focus", () => {
    checkOpenedFilesOnReturn();
  });
  try {
    const status = await refresh();
    state.mountpoint = status.defaultMountpoint;
    if (status.clientActive) {
      state.entries = await invoke<RemoteEntry[]>("list_remote", { path: state.remotePath });
    }
    render(status);
    scheduleUpdateChecks();
  } catch (error) {
    if (previewMobile() || previewAndroid()) {
      render(previewStatus());
      return;
    }
    setBackendError(error);
    const root = document.querySelector<HTMLDivElement>("#app");
    if (root) {
      root.innerHTML = `
        <p class="error">${t("boot.failed", { error: translateBackend(String(error)) })}</p>
        ${renderLegal()}`;
    }
  }
}

void boot();
