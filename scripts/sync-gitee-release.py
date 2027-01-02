#!/usr/bin/env python3
"""将 GitHub Release 及其编译产物镜像到 Gitee Release。

用法：
  GITEE_TOKEN=<私人令牌> python3 scripts/sync-gitee-release.py v0.1.6
  GITEE_TOKEN=<私人令牌> python3 scripts/sync-gitee-release.py          # 同步 GitHub 最新 release
  python3 scripts/sync-gitee-release.py v0.1.6 --dry-run                # 只列出将上传的文件
  python3 scripts/sync-gitee-release.py v0.1.6 --all-assets             # 同步全部资产

默认只同步 Windows / Android APK / macOS 安装包、SHA256SUMS 及 latest.json，CLI 与 Linux 包
留在 GitHub；latest.json 中未同步的平台地址保留 GitHub。SHA256SUMS 一并镜像，客户端从
Gitee 下载 Android 安装包时也能直接从 Gitee 校验。跨境上传不稳定时，latest.json 总是
最后上传，避免 Gitee 出现"更新清单已指向新版但安装包缺失"。

令牌在 Gitee「设置 → 私人令牌」生成，需要 projects 权限；仓库需为公开，
否则匿名下载 Release 附件会返回 403。

Gitee 免费仓库限制：单个附件不超过 100MB，仓库附件总量不超过 1GB
（推荐项目 5GB / GVP 20GB）。超过上限的文件会被跳过并给出提示。
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

GITHUB_API = "https://api.github.com"
GITEE_API = "https://gitee.com/api/v5"
DEFAULT_GH_REPO = "zh1018zzy/Lount"
DEFAULT_GITEE_REPO = "hpclib/Lount"
DEFAULT_MAX_ASSET_MB = 100
DOWNLOAD_TIMEOUT = 1800
UPLOAD_TIMEOUT = 180
UPLOAD_ATTEMPTS = 3

# 只镜像桌面/移动端安装包（含 updater 签名文件）；CLI 与 Linux 包不同步。
INSTALLER_PATTERNS = [
    re.compile(r"^Lount_\d+\.\d+\.\d+_x64-setup\.exe(\.sig)?$"),              # Windows
    re.compile(r"^Lount_\d+\.\d+\.\d+_android\.apk$"),                        # Android
    re.compile(r"^Lount_\d+\.\d+\.\d+_(aarch64|x64)\.dmg$"),                  # macOS dmg
    re.compile(r"^Lount_\d+\.\d+\.\d+_(aarch64|x64)\.app\.tar\.gz(\.sig)?$"), # macOS updater
    re.compile(r"^SHA256SUMS$"),                                              # 下载校验文件
]


def is_installer(name: str) -> bool:
    return name == "latest.json" or any(p.match(name) for p in INSTALLER_PATTERNS)


class SyncError(RuntimeError):
    pass


def log(message: str) -> None:
    print(message, flush=True)


def http_json(method: str, url: str, *, headers: dict[str, str] | None = None,
              data: bytes | None = None, timeout: int = 60):
    hdrs = {"Accept": "application/json", "User-Agent": "Lount-Release-Sync"}
    hdrs.update(headers or {})
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read()
            return json.loads(raw.decode("utf-8")) if raw else None
    except urllib.error.HTTPError as exc:
        body = exc.read()[:1500].decode("utf-8", "replace")
        raise SyncError(f"{method} {url} -> HTTP {exc.code}: {body}") from None
    except urllib.error.URLError as exc:
        raise SyncError(f"{method} {url} -> {exc.reason}") from None


def gitee_json(method: str, path: str, token: str, fields: dict[str, str] | None = None):
    sep = "&" if "?" in path else "?"
    url = f"{GITEE_API}{path}{sep}access_token={urllib.parse.quote(token)}" if token else GITEE_API + path
    data = urllib.parse.urlencode(fields or {}).encode("utf-8") if fields else None
    return http_json(
        method,
        url,
        headers={"Content-Type": "application/x-www-form-urlencoded"} if data else None,
        data=data,
    )


def fetch_github_release(gh_repo: str, tag: str | None):
    headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28"}
    gh_token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if gh_token:
        headers["Authorization"] = f"Bearer {gh_token}"
    if tag:
        url = f"{GITHUB_API}/repos/{gh_repo}/releases/tags/{urllib.parse.quote(tag)}"
    else:
        url = f"{GITHUB_API}/repos/{gh_repo}/releases/latest"
    return http_json("GET", url, headers=headers)


def gitee_repo_path(owner: str, repo: str, token: str) -> str:
    """取 Gitee 仓库真实的 path（大小写可能与 git remote 不同）。"""
    info = gitee_json("GET", f"/repos/{owner}/{repo}", token)
    return info.get("path") or repo


def download_file(url: str, dest: pathlib.Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": "Lount-Release-Sync"})
    try:
        with urllib.request.urlopen(req, timeout=DOWNLOAD_TIMEOUT) as resp, dest.open("wb") as out:
            while True:
                chunk = resp.read(1024 * 1024)
                if not chunk:
                    break
                out.write(chunk)
    except Exception as exc:
        raise SyncError(f"下载失败 {url}: {exc}") from None


def upload_attachment(token: str, owner: str, repo: str, release_id: int, path: pathlib.Path) -> None:
    boundary = "----LountGitee" + uuid.uuid4().hex
    name = path.name
    ctype = "application/octet-stream"
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="access_token"\r\n\r\n'
        f"{token}\r\n"
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="{name}"\r\n'
        f"Content-Type: {ctype}\r\n\r\n"
    ).encode("utf-8")
    body += path.read_bytes()
    body += f"\r\n--{boundary}--\r\n".encode("utf-8")

    url = f"{GITEE_API}/repos/{owner}/{repo}/releases/{release_id}/attach_files"
    req = urllib.request.Request(
        url,
        data=body,
        headers={
            "Content-Type": f"multipart/form-data; boundary={boundary}",
            "Accept": "application/json",
            "User-Agent": "Lount-Release-Sync",
        },
        method="POST",
    )
    # 跨境上传可能长时间不推进 TCP 窗口；短超时 + 重试比单次 10 分钟超时更容易恢复。
    last_error = None
    for attempt in range(1, UPLOAD_ATTEMPTS + 1):
        try:
            with urllib.request.urlopen(req, timeout=UPLOAD_TIMEOUT) as resp:
                result = json.loads(resp.read().decode("utf-8"))
            if isinstance(result, dict) and result.get("message"):
                raise SyncError(f"上传 {name} 被拒绝: {result['message']}")
            return
        except urllib.error.HTTPError as exc:
            detail = exc.read()[:1500].decode("utf-8", "replace")
            raise SyncError(f"上传 {name} -> HTTP {exc.code}: {detail}") from None
        except SyncError:
            raise
        except Exception as exc:
            last_error = exc
            if attempt < UPLOAD_ATTEMPTS:
                log(f"  [重试 {attempt}/{UPLOAD_ATTEMPTS}] {name}: {exc}")
                time.sleep(3)
    # urllib 在部分跨境链路上会卡在 TCP 写窗口；改用 curl 的分块 multipart 再试一次。
    if shutil.which("curl"):
        url = f"{GITEE_API}/repos/{owner}/{repo}/releases/{release_id}/attach_files"
        query = f"{url}?access_token={urllib.parse.quote(token)}"
        cmd = [
            "curl", "-sS", "--fail",
            "--connect-timeout", "20", "--max-time", str(UPLOAD_TIMEOUT),
            "-F", f"file=@{path};type={ctype};filename={name}",
            query,
        ]
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True,
                                  timeout=UPLOAD_TIMEOUT + 30, check=False)
            if proc.returncode == 0 and proc.stdout.strip():
                result = json.loads(proc.stdout)
                if isinstance(result, dict) and result.get("message"):
                    raise SyncError(f"上传 {name} 被拒绝: {result['message']}")
                return
            log(f"  [curl 回退失败] {name}: {proc.stderr.strip()[:300] or proc.returncode}")
        except SyncError:
            raise
        except Exception as exc:
            log(f"  [curl 回退失败] {name}: {exc}")
    raise SyncError(f"上传 {name} 失败: {last_error}") from None


def verify_release(token: str, owner: str, repo: str, repo_path: str, release_id: int,
                   tag: str, expected_names: list[str], gitee_manifest: bool,
                   gh_repo: str = DEFAULT_GH_REPO) -> None:
    """回查 Gitee：确认 latest.json 版本、附件齐全、平台地址指向正确。"""
    version = tag[1:] if tag.startswith("v") else tag
    manifest_url = f"https://gitee.com/{owner}/{repo_path}/releases/download/latest/latest.json"
    manifest = None
    for attempt in range(1, 4):
        try:
            req = urllib.request.Request(manifest_url, headers={"User-Agent": "Lount-Release-Sync"})
            with urllib.request.urlopen(req, timeout=60) as resp:
                manifest = json.loads(resp.read().decode("utf-8"))
            if manifest.get("version") == version:
                break
        except Exception:
            manifest = None
        if attempt < 3:
            time.sleep(5)
    if not manifest or manifest.get("version") != version:
        raise SyncError(f"确认失败：Gitee latest.json 未指向版本 {version}，客户端会读到旧版")

    attached = gitee_json("GET", f"/repos/{owner}/{repo}/releases/{release_id}/attach_files",
                          token) or []
    names = {item["name"] for item in attached}
    missing = sorted(set(expected_names) - names)
    if missing:
        raise SyncError(f"确认失败：Gitee 缺少附件 {', '.join(missing)}")

    if gitee_manifest:
        gitee_prefix = f"https://gitee.com/{owner}/{repo_path}/releases/download/"
        gh_prefix = f"https://github.com/{gh_repo}/releases/download/"
        for platform, info in manifest.get("platforms", {}).items():
            url = info.get("url", "")
            filename = url.rsplit("/", 1)[-1]
            if filename in names:
                if not url.startswith(gitee_prefix):
                    raise SyncError(f"确认失败：latest.json[{platform}] 应指向 Gitee: {url}")
            elif not url.startswith(gh_prefix):
                raise SyncError(f"确认失败：latest.json[{platform}] 未镜像到 Gitee，应保留 GitHub: {url}")

    log(f"确认通过：Gitee latest.json version={version}，{len(expected_names)} 个资产就位")


def rewrite_manifest(manifest: dict, prefix: str, synced_names: set[str]) -> dict:
    """只把已同步到 Gitee 的平台地址改写成 Gitee，其余保留 GitHub 原地址。"""
    for platform, info in manifest.get("platforms", {}).items():
        url = info.get("url", "")
        filename = url.rsplit("/", 1)[-1]
        if filename in synced_names:
            info["url"] = f"{prefix}/{filename}"
    return manifest


def main() -> int:
    parser = argparse.ArgumentParser(description="Mirror a GitHub Release to Gitee")
    parser.add_argument("tag", nargs="?", help="Release tag, e.g. v0.1.6 (default: latest)")
    parser.add_argument("--gh-repo", default=DEFAULT_GH_REPO)
    parser.add_argument("--gitee-repo", default=DEFAULT_GITEE_REPO, help="owner/repo on Gitee")
    parser.add_argument("--token", default=os.environ.get("GITEE_TOKEN"), help="Gitee private token")
    parser.add_argument("--max-asset-mb", type=int, default=DEFAULT_MAX_ASSET_MB)
    parser.add_argument("--skip", action="append", default=[], help="asset name to skip (repeatable)")
    parser.add_argument("--all-assets", action="store_true", help="mirror all assets, not only installers")
    parser.add_argument("--artifacts-dir", help="local build artifacts dir; reuse files instead of re-downloading")
    parser.add_argument("--gitee-manifest", action="store_true",
                        help="rewrite synced platform URLs in latest.json to Gitee")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    try:
        release = fetch_github_release(args.gh_repo, args.tag)
    except SyncError as exc:
        log(f"读取 GitHub Release 失败: {exc}")
        return 1

    tag = release["tag_name"]
    assets = [a for a in release.get("assets", [])
              if a["name"] not in args.skip and (args.all_assets or is_installer(a["name"]))]
    # 小文件优先，减少跨境上传中断后的损失；latest.json 必须最后上传：
    # 上传中途失败时，Gitee 的下载清单不会提前指向缺失的安装包。
    assets.sort(key=lambda a: (a["name"] == "latest.json", a["size"]))
    total_mb = sum(a["size"] for a in assets) / (1024 * 1024)
    scope = "全部资产" if args.all_assets else "Win/APK/macOS 安装包 + latest.json"
    log(f"GitHub: {args.gh_repo}@{tag} | {scope} | {len(assets)} 个资产 | 合计 {total_mb:.1f} MB")

    if args.dry_run or not args.token:
        for a in assets:
            flag = "SKIP (>上限)" if a["size"] > args.max_asset_mb * 1024 * 1024 else "UPLOAD"
            log(f"  [{flag}] {a['name']} ({a['size'] / (1024 * 1024):.1f} MB)")
        if not args.token:
            log("未提供 GITEE_TOKEN，仅预览。请设置环境变量后重试。")
        return 0 if args.dry_run else 2

    owner, repo = args.gitee_repo.split("/", 1)
    token = args.token
    created_release_id = None
    uploaded_names: list[str] = []

    try:
        repo_path = gitee_repo_path(owner, repo, token)
        existing = gitee_json("GET", f"/repos/{owner}/{repo}/releases", token) or []
        found = next((r for r in existing if r.get("tag_name") == tag), None)

        if found:
            release_id = found["id"]
            log(f"Gitee 已存在发行版 {tag} (id={release_id})，更新说明")
            gitee_json("PATCH", f"/repos/{owner}/{repo}/releases/{release_id}", token,
                       {"tag_name": tag, "name": release.get("name") or tag,
                        "body": release.get("body") or ""})
        else:
            created = gitee_json("POST", f"/repos/{owner}/{repo}/releases", token, {
                "tag_name": tag,
                "name": release.get("name") or tag,
                "body": release.get("body") or "",
                "target_commitish": "main",
                "prerelease": "true" if release.get("prerelease") else "false",
            })
            release_id = created["id"]
            created_release_id = release_id
            log(f"已创建 Gitee 发行版 {tag} (id={release_id})")

        attached = gitee_json("GET", f"/repos/{owner}/{repo}/releases/{release_id}/attach_files",
                              token) or []
        by_name = {item["name"]: item["id"] for item in attached}

        prefix = f"https://gitee.com/{owner}/{repo_path}/releases/download/{tag}"
        uploaded, skipped = 0, []
        with tempfile.TemporaryDirectory(prefix="lount-gitee-") as tmp:
            tmpdir = pathlib.Path(tmp)
            for asset in assets:
                name, size = asset["name"], asset["size"]
                if size > args.max_asset_mb * 1024 * 1024:
                    log(f"  [跳过] {name} ({size / (1024 * 1024):.1f} MB > {args.max_asset_mb} MB 上限)")
                    skipped.append(name)
                    continue
                existing_asset = next((item for item in attached if item["name"] == name), None)
                if (existing_asset and existing_asset.get("size") == size
                        and not (args.gitee_manifest and name == "latest.json")):
                    log(f"  [已存在] {name} ({size / (1024 * 1024):.1f} MB)")
                    uploaded += 1
                    uploaded_names.append(name)
                    continue
                if name in by_name:
                    gitee_json("DELETE",
                               f"/repos/{owner}/{repo}/releases/{release_id}/attach_files/{by_name[name]}",
                               token)
                local = tmpdir / name
                src = (pathlib.Path(args.artifacts_dir) / name) if args.artifacts_dir else None
                if src and src.is_file() and src.stat().st_size == size:
                    log(f"  [本地] {name} ({size / (1024 * 1024):.1f} MB)")
                    shutil.copyfile(src, local)
                else:
                    log(f"  [下载] {name} ({size / (1024 * 1024):.1f} MB)")
                    download_file(asset["browser_download_url"], local)
                if args.gitee_manifest and name == "latest.json":
                    manifest = json.loads(local.read_text(encoding="utf-8"))
                    rewrite_manifest(manifest, prefix, set(uploaded_names))
                    local.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
                                     encoding="utf-8")
                    log("  [改写] latest.json 中已同步平台的下载地址指向 Gitee，其余保留 GitHub")
                log(f"  [上传] {name}")
                upload_attachment(token, owner, repo, release_id, local)
                uploaded += 1
                uploaded_names.append(name)

        verify_release(token, owner, repo, repo_path, release_id, tag,
                       uploaded_names, args.gitee_manifest, args.gh_repo)
    except SyncError as exc:
        log(f"同步失败: {exc}")
        if created_release_id and "latest.json" not in uploaded_names:
            try:
                gitee_json("DELETE", f"/repos/{owner}/{repo}/releases/{created_release_id}", token)
                log(f"已清理未完成的 Gitee 发行版 {tag} (id={created_release_id})，避免客户端读到半同步清单")
            except SyncError as cleanup_exc:
                log(f"清理失败，请手动删除 Gitee 发行版 {tag} (id={created_release_id}): {cleanup_exc}")
        return 1

    log(f"完成：上传 {uploaded} 个，跳过 {len(skipped)} 个 -> "
        f"https://gitee.com/{owner}/{repo_path}/releases/tag/{tag}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
