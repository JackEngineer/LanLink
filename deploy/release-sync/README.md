# 官网安装包自动发布

只有 `.github/workflows/release.yml` 为对应标签构建并签名的发行文件才能更新腾讯云 Nginx 首页。已有版本及 `/downloads/<tag>/` 直链继续保留。

## 构建和发布 GitHub Release

1. 将审核后的源代码合入 `main`，确保 `package.json`、`apps/web/package.json` 和 Cargo workspace 的版本一致。
2. 推送 `vX.Y.Z` 或 `vX.Y.Z-preview.N` 标签；标签基础版本必须等于源代码版本。工作流会先运行站点与同步测试，再在 GitHub 托管的 macOS ARM、macOS Intel、Windows runner 上测试并打包。
3. 在该标签的 **Build verified release** 运行中，下载唯一的 `release-set-<tag>` artifact，解压后把其中全部文件原样上传到同一标签的 GitHub Release 草稿：该版本要求的全部最终安装包、`SHA256SUMS`、`SHA256SUMS.sigstore.jsonl`。不要上传 artifact 外层 ZIP，不要重新压缩或修改文件。工作流不自动发布 Release。预览标签应勾选预发行版本，全部文件上传完后再发布。

最终安装包名称为 `LANLink-X.Y.Z-aarch64-apple-darwin.pkg`、`LANLink-X.Y.Z-aarch64-apple-darwin.zip`、`LANLink-X.Y.Z-x86_64-apple-darwin.zip`、`LANLink-X.Y.Z-x86_64-pc-windows-msvc.zip`。独立的 Ubuntu 签名任务只读取本次运行的构建 artifact，核对恰好该标签要求的安装包，计算 `SHA256SUMS`，再使用固定提交的官方 `actions/attest` 为清单生成 SLSA 构建来源证明。清单的签名与每个安装包的 SHA-256 一起覆盖全部安装包字节。

从 v0.2.4（含该版本的预览标签）起，在原四个安装包之外新增 `LANLink-X.Y.Z-aarch64-apple-darwin.dmg`。五包均由同一次标签工作流生成并由同一个清单和 Sigstore 证明覆盖。v0.2.3 及更早的历史清单仍必须且只需原四包。新首页在 Apple Silicon 卡片首位展示 DMG，保留同版本 PKG/ZIP 和全部历史直链；Intel 和 Windows 下载不改。更新索引仍只返回当前发行标签。

**切换前的独立安全验收。** 发布器、审核工作流和 GitHub 来源证明验证不能替代 macOS Developer ID 签名和 Apple 公证。当前托管标签工作流没有 Apple 凭证，开发镜像不应替换官网默认下载，直至其正式候选可通过保留下载隔离标记的真实 Mac 首开验收。先以审核后的源同步新 verifier 和固定 workflow 副本，停 timer 并确认同步服务已退出，再执行 `--check` 并核对原首页、历史链接和原 release.json 均未变化。部署失败保持并使用上一版归档；不要通过手动改首页绕过来源证明。


服务器每 15 分钟检查公开 Release。每个新版本必须依次通过以下检查，`--check`、缓存命中及回滚目录内已有安装包也不例外：

- 通过 GitHub Git API 解析精确 `refs/tags/<tag>`（支持 annotated tag），确认提交在 `main` 历史中；不使用 Release 的 `target_commitish`。
- 对比该提交中 `release.yml` 的不可变 Git blob 摘要和 root 安装的审核副本。仅有同名工作流不足以获得信任，标签中的替换工作流会被拒绝。
- 下载有大小上限的清单与 Sigstore bundle，通过 root 安装的 GitHub CLI 验证签名、仓库、完整工作流标签身份、源 ref、源提交及签名工作流提交，拒绝自托管 runner。使用本地信任根和隔离的空 CLI 配置，无需 GitHub 令牌或登录。
- 确认签名清单恰好覆盖该标签要求的全部安装包，核对 GitHub 的文件大小及可用摘要，并重新读取暂存包校验 SHA-256。切换前重新解析标签，标签移动则停止。

来源证明缺失、无效、错误标签或提交、非审核工作流、缺包、校验失败或暂存出错时保留在线版本，定时器下次重试。当前已在线的历史版本不追补来源证明；没有新品时仍检查已有文件和公网入口，避免中断旧链接。Sigstore bundle 仅用于临时校验，不增加首页下载链接。

同一轮发现多个新品时先验证整批，再一次切换首页和下载目录。首页选择最高版本，整批版本直链均可用。单轮最多运行两小时；上一轮仍在同步时不会启动第二轮。单文件传输中断会独立重试，优先使用 GitHub 资产 API，必要时改用该 Release 官方直链。通过校验的安装包暂存于站点之外的私有缓存，后续运行必须先重新验证来源证明才可重新校验并复用缓存，发布后清理该版本缓存。低于当前官网版本的补发标签不自动导入。

安装包未完成的字节也保存在私有缓存中，按标签、签名清单 SHA-256、文件大小及 GitHub 资产 ID 隔离。每次重试都从官方入口重新获取下载响应，并用 `Range` 继续；定时器下次运行及进程重启后仍可续传。只有严格匹配偏移、总大小及 identity 编码的 `206` 响应才追加；服务器忽略 Range 时单独重下，未取得更多字节不会覆盖原有进度。单包每轮最多九次请求、二十分钟，空闲读取超时三十秒。损坏的完整文件会清空重试，完整文件必须重新读取并通过已验证签名清单的 SHA-256 校验后才能进入可复用缓存和网站暂存目录；任何失败都保持旧首页及下载直链。

新目录继承所有历史下载路径。历史包优先使用硬链接，系统拒绝时复制文件。历史文件应保持只读，手动官网部署也须保留全部版本下载目录。首次同步到新版时会生成 `/release.json`，并与新版首页及安装包一起切换。切换后检查公网首页、版本索引、校验清单和安装包 HTTP 大小。公网检查失败会记日志，下一次运行复查当前版本。已开始分发的直链继续保留。

## macOS 正式版签名与公证

官网 v0.2.1 的 macOS 包使用 ad-hoc 签名。曾有 Mac mini 从官网下载 v0.2.0 后被 Gatekeeper 拦截。当前标签工作流在打包时只传入版本号，随后用 Sigstore 证明安装包的构建来源。它没有配置 Apple Developer ID 签名或 Apple 公证。[安装说明](../../docs/install.md#macos) · [历史首开记录](../../docs/website-acceptance.md#mac-mini-保留数据卸载后重装) · [标签工作流](../../.github/workflows/release.yml)

**构建手工候选。** 在获准使用 Apple 分发凭证的 Mac 上，准备 Node.js 24、npm 依赖、Rust 目标和 Xcode 命令行工具。操作者需有权使用钥匙串中的 Developer ID Application 和 Developer ID Installer 两个签名身份及私钥，并已为 `notarytool` 配置获准使用的钥匙串描述文件。将下面的示例名称替换为实际名称。命令会把候选应用和安装包提交给 Apple，运行前确认已获准提交。私钥和密码留在钥匙串。

```sh
LANLINK_MAC_REQUIRE_NOTARIZATION=1 \
LANLINK_MAC_APP_IDENTITY='Developer ID Application: 示例组织 (TEAMID)' \
LANLINK_MAC_INSTALLER_IDENTITY='Developer ID Installer: 示例组织 (TEAMID)' \
LANLINK_MAC_NOTARY_PROFILE='示例钥匙串描述文件名' \
  bash scripts/macos/package.sh aarch64-apple-darwin
```

Intel 候选使用目标 `x86_64-apple-darwin`。预览候选另设 `LANLINK_RELEASE_VERSION` 为完整预览版本（例如 `0.2.1-preview.1`），产物文件名使用基础版本。脚本依次签署 Agent、桌面窗口和应用，请求应用公证，收到 `Accepted` 后装订并验证票据，再构建签名 PKG 并重复公证及票据验证。应用和 PKG 都要通过对应的 `spctl --assess`。脚本成功退出后，从本次输出的 `dist/macos-<target>/` 取 PKG，从 `dist/` 取 ZIP，保存构建提交、架构和两个文件的 SHA-256。[打包脚本](../../scripts/macos/package.sh)

**验收首次打开。** 使用默认安全策略的干净 Mac，从浏览器下载候选原件，保留下载隔离标记并核对摘要。Apple Silicon 的 ZIP 和 PKG 分别安装并首次打开，Intel ZIP 使用 Intel Mac 验收。记录 macOS 版本、机器架构、安装包摘要、Gatekeeper 提示，以及能否在 LANLink 中与另一台设备配对并发出首条消息。出现拦截就记录原始提示并停止该用例。运行 `python3 -B scripts/macos/test_package.py -v` 可以复核打包分支和失败退出行为；其中 Apple 服务使用模拟响应，原生启动器测试只在 macOS 执行。

**接入正式发布。** 手工候选仅用于验收。若决定让官网分发已公证的版本，需要另行授权在托管的 macOS runner 上使用 Apple 凭证、修改并审核标签工作流，并由服务器管理员更新审核副本。正式 Release 仍使用同一次经审核的标签构建生成的全部原始文件。发布后按上面的首开流程再次验收官网下载件。[Apple 公证说明](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

## 在现有 Ubuntu 部署一次

要求 Python 3.10+、支持上述验证参数的 GitHub CLI（已验证 `gh 2.97.0`，包括 `--source-ref`、`--source-digest`、`--signer-digest`、`--deny-self-hosted-runners`、`--custom-trusted-root`）。按 [GitHub CLI 官方安装说明](https://github.com/cli/cli/blob/trunk/docs/install_linux.md) 验证并安装 `/usr/bin/gh`；不能使用同步账号可替换的二进制或包装脚本。CLI、信任配置及其全部父目录必须为 root 所有、不可由组或其他用户写入，配置文件不允许符号链接。

现有 `/var/www/lanlink/current` 应指向 `releases` 内目录，文件允许部署账号及 Nginx 读取。以下从已审核、即将合入 `main` 的源码安装固定工作流副本。**不要从待发布标签或 Release 下载信任配置**。部署脚本、固定工作流或信任根变更均需要管理员从审核后的来源重新安装；自动同步不更新这些信任锚。工作流副本不同的新标签会保持旧版在线并报错，直到审核并更新副本。

来源证明把安装包绑定到 `main` 历史中的版本提交和批准的构建流程。能够修改 `main` 的账号仍处于源码信任边界内。若需限制发布凭据写入未经审核的源码，应在仓库层为 `main` 要求独立审核，并限制绕过权限。

```sh
id lanlink-release >/dev/null 2>&1 || sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin lanlink-release
sudo chown lanlink-release:lanlink-release /var/www/lanlink /var/www/lanlink/releases
sudo install -d -o root -g root -m 0755 /usr/local/libexec /etc/lanlink-release-sync
sudo install -o root -g root -m 0755 deploy/release-sync/sync.py /usr/local/libexec/lanlink-release-sync.py
sudo install -o root -g root -m 0644 .github/workflows/release.yml /etc/lanlink-release-sync/release-workflow.yml
# 获取官方 Sigstore 信任根快照，无需 GitHub 登录；先写临时文件，成功后再安装。
trust_snapshot=$(mktemp)
/usr/bin/gh attestation trusted-root > "$trust_snapshot" && sudo install -o root -g root -m 0644 "$trust_snapshot" /etc/lanlink-release-sync/trusted-root.jsonl
rm -f "$trust_snapshot"
sudo install -o root -g root -m 0644 deploy/release-sync/lanlink-release-sync.service /etc/systemd/system/lanlink-release-sync.service
sudo install -o root -g root -m 0644 deploy/release-sync/lanlink-release-sync.timer /etc/systemd/system/lanlink-release-sync.timer
sudo systemctl daemon-reload
sudo -u lanlink-release /usr/bin/python3 -B /usr/local/libexec/lanlink-release-sync.py --check
sudo systemctl start lanlink-release-sync.service
sudo systemctl enable --now lanlink-release-sync.timer
sudo systemctl list-timers lanlink-release-sync.timer
```

信任根快照在验证期间不联网更新，也不写系统状态。Sigstore 轮换时，管理员按上述命令重新获取官方快照并安装，然后运行 `--check`；不要通过跳过来源验证恢复发布。[GitHub CLI 验证参数](https://cli.github.com/manual/gh_attestation_verify) 和 [官方 attestation action](https://github.com/actions/attest) 说明了身份约束和 bundle 格式。

`--check` 在暂存目录验证新品后清理暂存文件，不切换当前版本；若最新版本已经在线，检查现有文件及公网链接。用 `sudo journalctl -u lanlink-release-sync.service -n 100 --no-pager` 查看日志，用 `sudo systemctl stop lanlink-release-sync.timer` 暂停，用 `sudo systemctl start lanlink-release-sync.service` 重试。异常关机残留隐藏 `.sync-*` 目录时，停止服务和定时器，确认目录不在 `current` 路径上后再清理。

手动回滚前先停用定时器，并确认正在运行的任务已结束。把已公开版本下载目录保留在回滚后的站点中。重新启用后，服务仍须先验证最新版本来源证明，再校验已有文件并恢复最新下载入口。
