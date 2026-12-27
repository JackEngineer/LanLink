# 自托管 Runner 物理双机验收测试指南

本文档说明如何配置和运行 LANLink 的自动化物理双机验收测试。该测试需要两台自托管 GitHub Actions Runner（Mac 和 Windows）运行在同一局域网内。

## 概述

物理双机验收测试（`.github/workflows/physical.yml`）在真实的 Mac 和 Windows 电脑上执行以下操作：

1. 构建新的 LANLink 安装包
2. 在隔离的数据目录中安装并启动 Agent
3. 通过局域网地址发现或连接对方
4. 完成双向配对（bilateral pairing）
5. 双向交换中文消息
6. 双向传输文件（约 1 MiB）并验证 SHA-256
7. 停止 Agent，清理测试数据
8. 上传日志和截图作为 CI 产物

该测试使用真实的局域网 TCP 和 mDNS 路径，不会将管理 HTTP API 暴露到局域网。两台机器通过共享文件系统目录进行协调。

## 前提条件

### 硬件要求

- **一台 macOS 电脑**：Apple Silicon 或 Intel Mac
- **一台 Windows 电脑**：x64 架构
- **同一局域网**：两台电脑必须连接到同一局域网，能够通过私有 IPv4 地址相互访问

### 软件要求

两台电脑都需要安装以下工具：

1. **Git**
2. **Node.js 24**（通过 `nvm` 或官方安装包）
3. **Rust stable**（通过 `rustup` 安装）
4. **Python 3**（macOS 通常已预装；Windows 需要从 python.org 下载）
5. **GitHub Actions Runner**（见下文）

#### Windows 额外要求

- **Windows SDK**：需要 `rc.exe`（资源编译器）
  - 通常位于 `C:\Program Files (x86)\Windows Kits\10\bin\<version>\x64\rc.exe`
  - 通过安装 Windows 10 SDK 或 Visual Studio 获取
- **.NET Framework 4.x C# 编译器**（`csc.exe`）
  - 通常位于 `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe`
  - Windows 10/11 通常已预装

## 配置自托管 Runner

### 1. 注册 GitHub Actions Runner

在每台电脑上：

1. 在仓库的 GitHub 页面，进入 **Settings** → **Actions** → **Runners** → **New self-hosted runner**
2. 选择对应的操作系统（macOS 或 Windows）
3. 按照页面上的说明下载并配置 Runner

### 2. 配置 Runner 标签

**重要**：物理双机测试工作流需要特定的 Runner 标签来区分自托管 Runner 和 GitHub 托管的 Runner。

- **macOS Runner** 必须添加标签 `lanlink-macos`
- **Windows Runner** 必须添加标签 `lanlink-windows`

在配置 Runner 时，可以通过以下方式添加标签：

```bash
# macOS 示例
./config.sh --url https://github.com/YourOrg/LANLink --token YOUR_TOKEN --labels lanlink-macos

# Windows 示例（PowerShell）
.\config.cmd --url https://github.com/YourOrg/LANLink --token YOUR_TOKEN --labels lanlink-windows
```

如果 Runner 已经配置，可以重新配置以添加标签：

```bash
# macOS
./config.sh remove
./config.sh --url https://github.com/YourOrg/LANLink --token YOUR_TOKEN --labels lanlink-macos

# Windows
.\config.cmd remove
.\config.cmd --url https://github.com/YourOrg/LANLink --token YOUR_TOKEN --labels lanlink-windows
```

### 3. 交互式会话运行

**关键要求**：Runner 必须在交互式、已登录的桌面会话中运行，而不是作为后台服务运行。

#### macOS

```bash
cd ~/actions-runner
./run.sh
```

保持终端窗口打开。如果需要长期运行，可以使用 `screen` 或 `tmux`：

```bash
screen -S github-runner
cd ~/actions-runner
./run.sh
# 按 Ctrl+A, D 分离会话
```

#### Windows

以管理员权限打开 PowerShell 或 CMD：

```powershell
cd C:\actions-runner
.\run.cmd
```

**重要警告**：
- 不要将 Runner 安装为 Windows 服务（不要使用 `.\svc.sh install`），因为服务没有交互式桌面会话
- 如果通过远程桌面（RDP）连接，断开 RDP 会锁定会话，可能导致桌面测试失败
- 建议使用物理显示器或保持 RDP 连接

### 4. 配置共享目录

两台 Runner 需要能够访问**同一个**共享目录用于协调。macOS 与 Windows 上的本地路径通常不同，工作流通过分平台输入分别传入。

#### 方案 A：网络共享（推荐）

在 macOS 上创建共享文件夹：
1. 打开 **系统设置** → **共享** → **文件共享**
2. 添加一个文件夹（例如 `/tmp/lanlink-physical-ci`）
3. 配置权限允许 Windows 电脑访问

在 Windows 上挂载网络驱动器：
```powershell
net use Z: \\MacIP\lanlink-physical-ci
```

此时两端指向同一共享内容：
- macOS 路径：`/tmp/lanlink-physical-ci`
- Windows 路径：`Z:/`（或等价 UNC，例如 `//MacIP/lanlink-physical-ci`）

工作流默认值与上述约定一致：
| `workflow_dispatch` 输入 | 默认值 | 用途 |
| --- | --- | --- |
| `macos_rendezvous_dir` | `/tmp/lanlink-physical-ci` | macOS Runner 上的共享目录 |
| `windows_rendezvous_dir` | `Z:/` | Windows Runner 上的共享目录 |
| `timeout_seconds` | `180` | 各等待步骤超时（秒） |

可选：在 Runner 进程环境中设置 `LANLINK_PHYSICAL_RENDEZVOUS_DIR`，可覆盖该平台对应的输入值（适合挂载盘符与默认值不同时的长期配置）。

每次工作流运行会在共享目录下创建子目录 `${{ github.run_id }}-${{ github.run_attempt }}`，协调 JSON 只写入该子目录，避免沿用上一次运行残留的对端信息。

#### 方案 B：修改工作流使用 HTTP 协调

如果网络共享不可行，可以修改 `scripts/physical-acceptance.py` 使用简单的 HTTP 服务器进行协调（由社区贡献者自行实现）。

### 5. 验证配置

在两台电脑上测试 Runner 是否正常：

```bash
# 验证 Node.js
node --version  # 应该是 24.x

# 验证 Rust
rustc --version

# 验证 Python
python3 --version

# 验证 Git
git --version
```

在 Windows 上额外验证：

```powershell
# 验证 rc.exe
where rc.exe
# 应该输出：C:\Program Files (x86)\Windows Kits\10\bin\...\x64\rc.exe

# 验证 csc.exe
where csc.exe
# 应该输出：C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe
```

## 运行测试

### 手动触发

1. 在 GitHub 仓库页面，进入 **Actions** → **Physical dual-machine acceptance**
2. 点击 **Run workflow**
3. 确认或修改输入：
   - `macos_rendezvous_dir`（默认 `/tmp/lanlink-physical-ci`）
   - `windows_rendezvous_dir`（默认 `Z:/`）
   - `timeout_seconds`（默认 `180`）
4. 点击 **Run workflow**
5. 等待两个任务（macOS 和 Windows）同时运行
6. 任务完成后，下载产物查看日志和截图

### 预期结果

成功运行的输出应包含：

```
PASS mac completed all checks
PASS physical dual-machine acceptance test completed
```

产物应包含：
- `physical-acceptance-macOS/`
  - `summary.log`：测试摘要
  - `agent.log`：Agent 运行日志
  - 其他调试文件
- `physical-acceptance-Windows/`
  - 相同的文件结构

### 故障排查

#### Runner 未显示为在线

- 检查 Runner 进程是否在运行
- 确保网络连接正常
- 检查 GitHub Actions 配额是否用尽

#### 工作流在错误的 Runner 上运行

- 确认 Runner 标签配置正确（`lanlink-macos` 和 `lanlink-windows`）
- 检查工作流文件中的 `runs-on` 配置

#### 两台机器无法发现对方

- 确认两台电脑在同一局域网
- 检查防火墙设置是否阻止 mDNS 或 TCP 连接
- 尝试手动 ping 对方的 IP 地址

#### 共享目录访问失败

- 验证网络共享配置和权限
- 检查 macOS 防火墙是否允许文件共享
- 在 Windows 上测试能否访问 `\\MacIP\lanlink-physical-ci` 与 `Z:\`
- 确认工作流传入的是**各平台本地可见路径**（Windows 不要再传 `/tmp/...`）
- 确认两端写入的是同一 `run_id` 子目录（日志中的 `Coordination directory`）

#### 超时错误

- 检查网络延迟
- 增加工作流中的 `--timeout` 参数（默认 180 秒）
- 查看 `agent.log` 确认 Agent 是否正常启动

## 测试范围

物理双机验收测试覆盖：

- ✅ 真实局域网 TCP 连接
- ✅ 通过地址连接（address-based connection）
- ✅ 双向配对（bilateral pairing）
- ✅ 双向中文消息交换
- ✅ 双向文件传输（约 1 MiB）
- ✅ SHA-256 完整性验证
- ✅ 隔离数据目录
- ✅ 跨平台（macOS ↔ Windows）

**未覆盖**（仍需手动测试）：

- ❌ mDNS 自动发现（测试使用地址连接）
- ❌ 大文件传输（> 100 MiB）
- ❌ 断点续传
- ❌ 网络切换和 IP 变化
- ❌ 手机扫码传文件

这些功能仍需按照 `docs/acceptance.md` 和 `docs/physical-final.md` 中的手动验收流程进行测试。

## 维护和更新

### 定期检查

- 每月检查 Runner 软件更新（Node.js、Rust、Python）
- 验证 Runner 仍能正常连接到 GitHub
- 测试共享目录访问权限

### 临时停用

如果需要临时停用物理测试：

1. 停止 Runner 进程（Ctrl+C）
2. 在 GitHub 仓库 Settings → Actions → Runners 中标记 Runner 为离线
3. 工作流会因为找不到匹配的 Runner 而失败，不会回退到 GitHub 托管的 Runner

### 安全考虑

- 自托管 Runner 可以执行仓库中的任意代码
- 确保只有受信任的贡献者可以触发工作流
- 定期审查 Runner 的文件系统和网络访问权限
- 使用隔离的数据目录，不要在测试中访问真实用户数据

## 参考资料

- [GitHub Actions 自托管 Runner 文档](https://docs.github.com/en/actions/hosting-your-own-runners)
- [LANLink 验收记录](acceptance.md)
- [物理双机验收记录](physical-final.md)
- [架构约束](architecture.md)
