import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import {
  detectLocale,
  getLocale,
  setLocale,
  t,
  translateBackend,
  translateHint,
  type Locale,
} from "./i18n";

interface ShareStatus {
  active: boolean;
  path: string | null;
  invites: string[];
}

interface MountStatus {
  active: boolean;
  mountpoint: string | null;
  shareName: string | null;
}

interface AppStatus {
  share: ShareStatus;
  mount: MountStatus;
  drives: string[];
  mountReady: boolean;
  mountHint: string;
  usesDriveLetters: boolean;
  defaultMountpoint: string;
}

type MessageState =
  | { kind: "none" }
  | { kind: "text"; key: string; vars?: Record<string, string | number>; error: boolean }
  | { kind: "backend"; raw: string; error: boolean };

const state = {
  folder: "",
  invite: "",
  mountpoint: "",
  message: { kind: "none" } as MessageState,
};

function setMessage(key: string, vars?: Record<string, string | number>, error = false) {
  state.message = { kind: "text", key, vars, error };
}

function setBackendError(error: unknown) {
  state.message = { kind: "backend", raw: String(error), error: true };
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

async function refresh(): Promise<AppStatus> {
  return invoke<AppStatus>("get_status");
}

function currentMountpoint(status: AppStatus): string {
  return state.mountpoint || status.defaultMountpoint;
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

  const mountpoint = currentMountpoint(status);
  const [primaryInvite, ...otherInvites] = status.share.invites;
  const renderInvite = (invite: string) => `
        <div class="invite-item">
          <div class="invite-box">${invite}</div>
          <button class="secondary" data-copy="${invite}">${t("share.copy")}</button>
        </div>`;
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
          <input id="mount-path" placeholder="${t("mount.pathPlaceholder")}" value="${mountpoint}" ${
            status.mount.active ? "disabled" : ""
          } />
          <button class="secondary" id="pick-mount" ${status.mount.active ? "disabled" : ""}>${t(
            "mount.pickFolder",
          )}</button>
        </div>`;

  const message = currentMessage();
  const locale = getLocale();

  root.innerHTML = `
    <div class="app">
      <header class="hero">
        <div>
          <h1>LinkDisk</h1>
          <p>${t("app.tagline")}</p>
        </div>
        <div class="hero-side">
          <label class="lang-switch">
            <span>${t("lang.label")}</span>
            <select id="locale-select">
              <option value="zh-CN" ${locale === "zh-CN" ? "selected" : ""}>${t("lang.zh")}</option>
              <option value="en" ${locale === "en" ? "selected" : ""}>${t("lang.en")}</option>
            </select>
          </label>
          <div class="badge">${
            status.mount.active
              ? t("status.mounted", { mountpoint: status.mount.mountpoint || "" })
              : t("status.unmounted")
          }</div>
        </div>
      </header>

      <section class="grid">
        <article class="card">
          <h2>${t("share.title")}</h2>
          <p class="hint">${t("share.hint")}</p>
          <input id="share-path" placeholder="${t("share.pathPlaceholder")}" value="${state.folder || status.share.path || ""}" ${status.share.active ? "disabled" : ""} />
          <div class="row">
            <button class="secondary" id="pick-folder" ${status.share.active ? "disabled" : ""}>${t(
              "share.pickFolder",
            )}</button>
            ${
              status.share.active
                ? `<button class="danger" id="stop-share">${t("share.stop")}</button>`
                : `<button id="start-share">${t("share.start")}</button>`
            }
          </div>
          <div class="invite-list">${shareInvites || `<p class="hint">${t("share.invitesEmpty")}</p>`}</div>
        </article>

        <article class="card">
          <h2>${t("mount.title")}</h2>
          <p class="hint">${status.usesDriveLetters ? t("mount.hintDrive") : t("mount.hintFolder")}</p>
          <input id="invite-input" placeholder="${t("mount.invitePlaceholder")}" value="${state.invite}" />
          ${mountTarget}
          <div class="row">
            ${
              status.mount.active
                ? `<button class="secondary" id="open-drive">${t("mount.open", {
                    mountpoint: status.mount.mountpoint || "",
                  })}</button>
                   <button class="danger" id="unmount-drive">${t("mount.unmount")}</button>`
                : `<button id="mount-drive">${
                    status.usesDriveLetters ? t("mount.toDrive") : t("mount.toFolder")
                  }</button>`
            }
          </div>
          <p class="hint">${translateHint(status.mountHint)}</p>
        </article>
      </section>

      <footer class="footer">
        <span>${t("footer.tray")}</span>
        <span class="${message.error ? "error" : "ok"}">${message.text}</span>
      </footer>
      <p class="legal">
        ${t("legal.before")}
        <button class="linkish" data-open-url="https://github.com/winfsp/winfsp">WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos</button>
        ${t("legal.after")}
        <button class="linkish" data-open-url="https://github.com/SnowflakePowered/winfsp-rs">winfsp</button>
        ${t("legal.end")}
      </p>
    </div>
  `;

  bind(status);
}

function bind(status: AppStatus) {
  document.querySelector<HTMLSelectElement>("#locale-select")?.addEventListener("change", async (event) => {
    const value = (event.target as HTMLSelectElement).value;
    if (value !== "zh-CN" && value !== "en") return;
    setLocale(value as Locale);
    await syncBackendLocale();
    render(await refresh());
  });

  const sharePath = document.querySelector<HTMLInputElement>("#share-path");
  sharePath?.addEventListener("input", () => {
    state.folder = sharePath.value;
  });

  document.querySelector("#pick-folder")?.addEventListener("click", async () => {
    const selected = await open({ directory: true, multiple: false, title: t("dialog.pickShare") });
    if (typeof selected === "string") {
      state.folder = selected;
      render(await refresh());
    }
  });

  document.querySelector("#start-share")?.addEventListener("click", async () => {
    try {
      const folder = (sharePath?.value || state.folder).trim();
      if (!folder) throw new Error(t("msg.needShareFolder"));
      state.folder = folder;
      await invoke("start_share", { path: folder });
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
      await invoke("stop_share");
      setMessage("msg.shareStopped");
    } catch (error) {
      setBackendError(error);
    }
    render(await refresh());
  });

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
    const selected = await open({ directory: true, multiple: false, title: t("dialog.pickMount") });
    if (typeof selected === "string") {
      state.mountpoint = selected;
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

async function boot() {
  setLocale(detectLocale());
  await syncBackendLocale();
  try {
    const status = await refresh();
    state.mountpoint = status.defaultMountpoint;
    render(status);
  } catch (error) {
    setBackendError(error);
    const root = document.querySelector<HTMLDivElement>("#app");
    if (root) {
      root.innerHTML = `
        <p class="error">${t("boot.failed", { error: translateBackend(String(error)) })}</p>
        <p class="legal">
          ${t("legal.before")}
          WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos
          （https://github.com/winfsp/winfsp）${t("legal.after")} winfsp ${t("legal.end")}
        </p>`;
    }
  }
}

void boot();
