# macOS 拖拽安装盘候选

图形安装盘由 Finder 显示，不需要安装程序或运行额外脚本。盘内是已构建、校验过签名完整性的 `LANLink.app`，与指向系统 `/Applications` 的链接。此处说明独立预览，不更改现有 PKG、ZIP 或自动更新资源。v0.2.4 起的正式资产契约另见[官网发布手册](../deploy/release-sync/README.md)。

先按 `bash scripts/macos/package.sh aarch64-apple-darwin` 构建应用；如需在 Mac 上打一个独立布局候选：

```sh
python3 -m venv .build/macos-dmg-venv
.build/macos-dmg-venv/bin/python -m pip install -r scripts/macos/dmg-requirements.txt
LANLINK_DMGBUILD="$PWD/.build/macos-dmg-venv/bin/dmgbuild" bash scripts/macos/build-dmg.sh \
  "$PWD/dist/macos-aarch64-apple-darwin/LANLink.app" \
  'LANLink 0.2.3 · 安装预览' "$PWD/dist/LANLink-0.2.3-mac-arm64-preview.dmg"
```

只重画底图（图标和 Applications 链接的位置由 `dmg-settings.py` 控制）：

```sh
swift scripts/macos/render-dmg-background.swift lanlink 1 assets/branding/dmg-background.png
swift scripts/macos/render-dmg-background.swift lanlink 2 assets/branding/dmg-background@2x.png
```

检查双击后窗口自动打开、图标和文字对齐、链接目标正确，拖出的应用版本和签名完整性不变。本命令本身不签名或公证新的 DMG，预览不等于分发许可。是否把 DMG 加入官方发布需另行验证签名+公证、下载索引、校验清单、现有平台链接与自动更新。
