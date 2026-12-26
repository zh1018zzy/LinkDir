import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";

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

const state = {
  folder: "",
  invite: "",
  mountpoint: "",
  message: "",
  error: false,
};

function setMessage(message: string, error = false) {
  state.message = message;
  state.error = error;
}

async function refresh(): Promise<AppStatus> {
  return invoke<AppStatus>("get_status");
}

function currentMountpoint(status: AppStatus): string {
  return state.mountpoint || status.defaultMountpoint;
}

function render(status: AppStatus) {
  const root = document.querySelector<HTMLDivElement>("#app");
  if (!root) return;

  const mountpoint = currentMountpoint(status);
  const [primaryInvite, ...otherInvites] = status.share.invites;
  const renderInvite = (invite: string) => `
        <div class="invite-item">
          <div class="invite-box">${invite}</div>
          <button class="secondary" data-copy="${invite}">复制</button>
        </div>`;
  const shareInvites = primaryInvite
    ? `${renderInvite(primaryInvite)}${
        otherInvites.length
          ? `<details class="more-invites"><summary>其他地址（${otherInvites.length}）</summary>${otherInvites
              .map(renderInvite)
              .join("")}</details>`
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
          <input id="mount-path" placeholder="选择或粘贴挂载文件夹" value="${mountpoint}" ${
            status.mount.active ? "disabled" : ""
          } />
          <button class="secondary" id="pick-mount" ${status.mount.active ? "disabled" : ""}>选择文件夹</button>
        </div>`;

  root.innerHTML = `
    <div class="app">
      <header class="hero">
        <div>
          <h1>LinkDisk</h1>
          <p>把另一台设备的文件夹挂成这台电脑上的盘。</p>
        </div>
        <div class="badge">${status.mount.active ? `已挂载 ${status.mount.mountpoint}` : "未挂载"}</div>
      </header>

      <section class="grid">
        <article class="card">
          <h2>共享本机文件夹</h2>
          <p class="hint">文件留在这台电脑。第一个邀请码走加密跨网连接，下面的地址用于局域网加密连接。</p>
          <input id="share-path" placeholder="选择或粘贴要共享的文件夹路径" value="${state.folder || status.share.path || ""}" ${status.share.active ? "disabled" : ""} />
          <div class="row">
            <button class="secondary" id="pick-folder" ${status.share.active ? "disabled" : ""}>选择文件夹</button>
            ${
              status.share.active
                ? `<button class="danger" id="stop-share">停止共享</button>`
                : `<button id="start-share">开始共享</button>`
            }
          </div>
          <div class="invite-list">${shareInvites || `<p class="hint">开始共享后会显示邀请码。</p>`}</div>
        </article>

        <article class="card">
          <h2>连接其他设备</h2>
          <p class="hint">${
            status.usesDriveLetters
              ? "粘贴对方给你的邀请码，然后挂到一个空闲盘符。"
              : "粘贴对方给你的邀请码，然后挂到一个空文件夹。"
          }</p>
          <input id="invite-input" placeholder="粘贴对方的邀请码" value="${state.invite}" />
          ${mountTarget}
          <div class="row">
            ${
              status.mount.active
                ? `<button class="secondary" id="open-drive">打开 ${status.mount.mountpoint}</button>
                   <button class="danger" id="unmount-drive">卸载</button>`
                : `<button id="mount-drive">${status.usesDriveLetters ? "挂载到盘符" : "挂载到文件夹"}</button>`
            }
          </div>
          <p class="hint">${status.mountHint}</p>
        </article>
      </section>

      <footer class="footer">
        <span>关闭窗口后会继续留在托盘，共享和挂载不会中断。</span>
        <span class="${state.error ? "error" : "ok"}">${state.message}</span>
      </footer>
      <p class="legal">
        LinkDisk 使用 Apache-2.0。
        Windows 挂载使用
        <button class="linkish" data-open-url="https://github.com/winfsp/winfsp">WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos</button>
        ，以及 LGPL-3.0 的
        <button class="linkish" data-open-url="https://github.com/SnowflakePowered/winfsp-rs">winfsp</button>
        Rust 绑定。许可证文本随程序提供。
      </p>
    </div>
  `;

  bind(status);
}

function bind(status: AppStatus) {
  const sharePath = document.querySelector<HTMLInputElement>("#share-path");
  sharePath?.addEventListener("input", () => {
    state.folder = sharePath.value;
  });

  document.querySelector("#pick-folder")?.addEventListener("click", async () => {
    const selected = await open({ directory: true, multiple: false, title: "选择要共享的文件夹" });
    if (typeof selected === "string") {
      state.folder = selected;
      render(await refresh());
    }
  });

  document.querySelector("#start-share")?.addEventListener("click", async () => {
    try {
      const folder = (sharePath?.value || state.folder).trim();
      if (!folder) throw new Error("请先选择要共享的文件夹");
      state.folder = folder;
      await invoke("start_share", { path: folder });
      setMessage("共享已开始，把邀请码发给另一台设备。");
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
  });

  document.querySelector("#stop-share")?.addEventListener("click", async () => {
    try {
      await invoke("stop_share");
      setMessage("已停止共享。");
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
  });

  document.querySelectorAll<HTMLButtonElement>("[data-copy]").forEach((button) => {
    button.addEventListener("click", async () => {
      const value = button.dataset.copy;
      if (!value) return;
      await writeText(value);
      setMessage("邀请码已复制。");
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
    const selected = await open({ directory: true, multiple: false, title: "选择挂载文件夹" });
    if (typeof selected === "string") {
      state.mountpoint = selected;
      render(await refresh());
    }
  });

  document.querySelector("#mount-drive")?.addEventListener("click", async () => {
    try {
      if (!state.invite.trim()) throw new Error("请先粘贴邀请码");
      const mountpoint = currentMountpoint(status).trim();
      if (!mountpoint) throw new Error("请先选择挂载位置");
      await invoke("mount_invite", { invite: state.invite.trim(), mountpoint });
      setMessage(`已挂载到 ${mountpoint}`);
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
  });

  document.querySelector("#unmount-drive")?.addEventListener("click", async () => {
    try {
      await invoke("unmount_drive");
      setMessage("已卸载。");
    } catch (error) {
      setMessage(String(error), true);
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
        setMessage(String(error), true);
        render(await refresh());
      }
    });
  });

  document.querySelector("#open-drive")?.addEventListener("click", async () => {
    if (!status.mount.mountpoint) return;
    try {
      await invoke("open_drive", { mountpoint: status.mount.mountpoint });
      setMessage(`已打开 ${status.mount.mountpoint}`);
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
  });
}

async function boot() {
  try {
    const status = await refresh();
    state.mountpoint = status.defaultMountpoint;
    render(status);
  } catch (error) {
    setMessage(String(error), true);
    const root = document.querySelector<HTMLDivElement>("#app");
    if (root) {
      root.innerHTML = `
        <p class="error">界面启动失败：${String(error)}</p>
        <p class="legal">
          LinkDisk 使用 Apache-2.0。
          Windows 挂载使用 WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos
          （https://github.com/winfsp/winfsp），以及 LGPL-3.0 的 winfsp Rust 绑定。
        </p>`;
    }
  }
}

void boot();
