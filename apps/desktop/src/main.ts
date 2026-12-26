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
  winfspReady: boolean;
}

const state = {
  folder: "",
  invite: "",
  drive: "M:",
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

function render(status: AppStatus) {
  const root = document.querySelector<HTMLDivElement>("#app");
  if (!root) return;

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

  const driveOptions = status.drives
    .map(
      (drive) =>
        `<option value="${drive}" ${drive === state.drive ? "selected" : ""}>${drive}</option>`,
    )
    .join("");

  root.innerHTML = `
    <div class="app">
      <header class="hero">
        <div>
          <h1>MountFS</h1>
          <p>把另一台设备的文件夹挂成这台电脑上的盘。</p>
        </div>
        <div class="badge">${status.mount.active ? `已挂载 ${status.mount.mountpoint}` : "未挂载"}</div>
      </header>

      <section class="grid">
        <article class="card">
          <h2>共享本机文件夹</h2>
          <p class="hint">文件留在这台电脑，其他设备用邀请码访问。</p>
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
          <p class="hint">粘贴对方给你的邀请码，然后挂到一个空闲盘符。</p>
          <input id="invite-input" placeholder="例如 192.168.1.8:17420#邀请码" value="${state.invite}" />
          <select id="drive-select">${driveOptions}</select>
          <div class="row">
            ${
              status.mount.active
                ? `<button class="secondary" id="open-drive">打开 ${status.mount.mountpoint}</button>
                   <button class="danger" id="unmount-drive">卸载</button>`
                : `<button id="mount-drive">挂载到盘符</button>`
            }
          </div>
          <p class="hint">${
            status.winfspReady
              ? "已检测到 WinFsp，可以挂载盘符。"
              : "未检测到 WinFsp。安装包会尝试自动安装，否则请先安装 WinFsp。"
          }</p>
        </article>
      </section>

      <footer class="footer">
        <span>关闭窗口后会继续留在托盘，共享和挂载不会中断。</span>
        <span class="${state.error ? "error" : "ok"}">${state.message}</span>
      </footer>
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
    state.drive = driveSelect.value;
  });

  document.querySelector("#mount-drive")?.addEventListener("click", async () => {
    try {
      if (!state.invite.trim()) throw new Error("请先粘贴邀请码");
      await invoke("mount_invite", { invite: state.invite.trim(), mountpoint: state.drive });
      setMessage(`已挂载到 ${state.drive}`);
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
  });

  document.querySelector("#unmount-drive")?.addEventListener("click", async () => {
    try {
      await invoke("unmount_drive");
      setMessage("已卸载盘符。");
    } catch (error) {
      setMessage(String(error), true);
    }
    render(await refresh());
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
    render(await refresh());
  } catch (error) {
    setMessage(String(error), true);
    const root = document.querySelector<HTMLDivElement>("#app");
    if (root) {
      root.innerHTML = `<p class="error">界面启动失败：${String(error)}</p>`;
    }
  }
}

void boot();
