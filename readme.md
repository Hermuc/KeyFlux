[![en](https://img.shields.io/badge/lang-en-red.svg)](https://github.com/Hermuc/KeyFlux/blob/main/readme.en.md)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/Hermuc/KeyFlux)
[![License](https://img.shields.io/badge/License-GPL--3.0-blue)](./LICENSE)

# ⌨️ KeyFlux

> Windows 键盘效率工具 —— **让双手不必离开主键区**。
>
> 引擎、设置面板、命令框、启动器全部由 Rust 实现。

程序启动切换、键盘控制鼠标、按键重映射，一套键位覆盖大部分重复操作。

## ✨ 核心特性

|  | 特性 | 说明 |
| --- | --- | --- |
| 🚀 | **程序启动切换** | 快捷键直达应用与窗口，比搜索型启动器更快 |
| 🖱️ | **键盘控制鼠标** | 减少键鼠来回切换，不必为了点一下而移动手掌 |
| ⌨️ | **按键重映射** | 常用按键搬到主键区，内置「光标控制 / 数字输入 / 符号输入」三套键位 |

## 📦 快速开始

1. 到 [Releases](https://github.com/Hermuc/KeyFlux/releases/latest) 下载并解压 📥
2. 双击主程序 `KeyFlux.exe` 运行 ▶️
3. 按 <kbd>CapsLock</kbd> 唤起命令框，输入 <kbd>se</kbd> 回车打开设置界面 ⚙️

📖 [快速入门](https://xianyukang.com/MyKeymap.html#mykeymap-%E7%AE%80%E4%BB%8B) · 🎬 [视频介绍](https://www.bilibili.com/video/BV1Sf4y1c7p8)

## 🖼️ 界面预览

| ![features](./doc/features.png) | ![夏日大作战](./doc/夏日大作战.gif) |
| ------------------------------- | ----------------------------------- |

![settings](./doc/settings.png)

## 🔀 与上游的差异

本 fork 基于上游 [xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap)，主要差异如下：

- 🖥️ **原生设置窗口**：Rust + GPUI 桌面端（`config-ui-gpui/`，gpui-kit），热键/托盘直接唤起，经 localhost HTTP 与 Rust 后端（`config-ui-reactor` 构建的 `settings.exe`）通信，配置写盘由后端统一负责
- ⚡ **「选中动作」系统**：选中文本或文件后按快捷键即执行预设操作，规则可可视化配置；支持「文件后缀」「文本特征」两类匹配，文本特征与行为强制联动，避免「选中链接却被程序打开」的错配
- 🎨 **CommandInput 皮肤可配置**：输入框外观（背景、边框、圆角、网格线、按键配色、窗口位置、阴影等 18 项）可视化调整，存于 `commandInputSkin`
- 🛡️ **更不容易崩溃**：单个热键配置出错只跳过并提示，不会导致整个程序退出
- 🧰 **开机自启 + 一键卸载**：自启用 Windows 计划任务 `\KeyFlux`（登录后延迟 3 秒启动、失败自动重试、路径变更自愈）；附带全中文「卸载软件.bat」，二次确认后结束进程、清理自启与残留
- 🚪 **托盘程序一键唤出**：微信/QQ 等最小化到托盘后，快捷键秒级唤出主窗口，不会重复启动新实例
- 🌈 **细节打磨**：浅色 / 深色 / 跟随系统三态主题（Mica 毛玻璃分层）、使用指南页文档可阅读编辑、滚动条 Fluent 化、窗口标识符写法即时校验等

<details>
<summary>🔍 展开完整细节</summary>

- 💊 **黑客帝国代码雨**：直接运行 `bin\settings.exe` 时控制台显示「黑客帝国」风格代码雨动画（`options.hideMatrix` 可关闭）
- ⚡ **选中动作（完整）**：
  - **文件后缀**：`jpg`、`png` … 支持「常用分组快捷填入」，一键填入图片/文档/代码/压缩包/视频/音频等分组后缀，分组表可在配置文件自定义；分组标签支持右键删除
  - **文本特征**：自动识别 链接 / 路径 / 磁力链接 / B 站视频号（AV 号 / BV 号） / 纯文本
  - **内置 5 类文本行为**：打开网址、打开路径（选中内容为注册表路径时自动定位到注册表编辑器对应项）、打开文件夹、磁力下载（唤起默认 BT 工具）、打开 B 站视频（BV 号优先用本机 PiliPlus 打开，未安装或启动失败时回退系统默认方式；可在「选中动作」页调整打开策略，或在「设置 → 其他设置」关联 `bilibili://` 协议）
- ⌨️ **热键捕获**：点页头键帽即进入捕获态，直接按下目标按键（单键或组合键）即可写入；已被占用的按键会即时提示
- ↩️ **撤销**：<kbd>Ctrl</kbd>+<kbd>Z</kbd> 撤销上一步改动（连续输入合并为一步；结构性操作每次独立）
- 🗑️ **删除确认**：侧栏「键盘模式」「鼠标模式」里右键删除模式会先弹出确认对话框（<kbd>Esc</kbd> / 取消关闭，初始焦点在「取消」），删除后在保存前仍可用 <kbd>Ctrl</kbd>+<kbd>Z</kbd> 撤销
- 🚪 **托盘唤出增强**：唤出后鼠标自动还原到唤起前位置；FlClash 最小化到状态栏保持可秒开，资源管理器冷启动与切换、AyuGram 动态标题同步
- 🪟 **窗口标识符校验引导**：裸写 `xxx.exe` 会即时红字报错并提示正确写法（`ahk_exe` 前缀）；标题会变的软件建议用进程匹配
- 📝 **使用指南页文档**：沿用 Web UI 版式，正文可直接选中复制，编辑入口在页面底部编辑区，保存即时回显
- 🖱️ **滚动条交互**：悬停即时加粗、移开立即变细（0 延迟），Thumb 两端胶囊圆角，宽度 13px
- 🔧 **其他**：设置页菜单高亮跟随页面、快捷键输入框对齐、保存按钮常驻、导航图标采用 MDI 风格

> 🔧 开发者：先看 [文档总索引](./docs/README.md)（全部文档按用途分类，含「为什么有些文档不在这里」）；逐条修改记录见 [CHANGELOG](./docs/CHANGELOG.md)，行为契约见 [CONTRACTS](./docs/CONTRACTS.md)。

</details>

## 🧩 架构与扩展生态

全 Rust 实现，没有脚本运行时依赖：

| 模块 | 职责 |
| --- | --- |
| `kf-core/` | 纯逻辑：动作计划、缩写对账、模糊匹配、文本特征、搜索结果解析、开放策略（零 Win32 依赖，可单测） |
| `kf-engine/` | Win32 宿主：键盘钩子、模式机、命令框桥、插件宿主 |
| `command-input/` | 命令框（独立 exe，KFR3 结果协议） |
| `config-ui-gpui/` | 设置面板 UI（Rust + GPUI / gpui-kit） |
| `config-ui-reactor/` | 设置面板共享控制器/服务/生成器 + `settings.exe` 后端 |
| `launcher/` | 用户双击的入口 `KeyFlux.exe`（调计划任务拉起引擎） |
| `plugins/examples/` | 随包插件源码（12 个：11 个 `kind=builtin` + 1 个 `kind=exe` 示例） |

- 📇 **缩写命令查表化**：运行时注册表查表，CapsLock / 分号两域隔离，并与配置声明的集合自动对账（`kf-core/abbrreconcile`），两侧不一致即时暴露
- 📡 **事件总线**：模式进出 / 缩写提交 / 选中动作 / 插件生命周期统一广播
- 📚 **插件开发**：示例与各自 `README.md` 在 `plugins/examples/`（`everything_search` 约 5 KB 文档含完整能力用法），`data/plugins/` 是随包副本；架构说明见 [PLUGIN-ARCHITECTURE](./docs/PLUGIN-ARCHITECTURE.md)
- 🔌 **插件形态（两种）**：
  - **`kind=builtin`**：编译进主程序的 Rust 入口函数（随包的 11 个插件都是这种）
  - **`kind=exe`**：独立进程 + JSON-RPC（`kf-plugin-host` / `kf-plugin-protocol` / `kf-plugin-sdk`），第三方插件走这条

  > 旧的 Lua 插件系统已于 2026-12-12 移除（`mlua` 依赖删除）。清单里仍可写 `kind=lua`，
  > 但解析层保留它只是为了让配置面板把旧插件列出来提示用户迁移，注册与执行都会明确拒绝。

<details>
<summary>🗺️ 功能进展</summary>

| 功能 | 状态 |
| --- | --- |
| Rust 引擎 | ✅ 完成：键盘钩子、模式机、命令框桥、插件宿主全在 `kf-engine` |
| 插件系统 | ✅ 完成：`kind=builtin`（编译进主程序）与 `kind=exe`（JSON-RPC 独立进程） |
| 文件搜索插件（`everything_search`） | ✅ 已实现（builtin）：引擎内置 `kf-index` 本地索引（MFT 枚举首扫 + USN 追尾 + 回退扫描；name arena + 父记录号，按文件名匹配，忽略噪音目录），不依赖 Everything / `es.exe` |
| 快速切换插件 | ✅ 已实现（builtin）：文件夹历史、候选浮层、自动跳转 |
| 命令模糊输入 | ✅ 逐字符实时后缀校验（误输 `dfc` 时尾部命中 `fc` 立即执行，最长后缀优先）；编辑距离容错仍在规划 |
| 插件市场 / 第三方插件分发 | 接口就绪，尚无分发渠道 |

</details>

详细契约（接口签名、插件清单格式、L2 JSON-RPC 协议、7 条不可协商约束）见 [docs/CONTRACTS.md](./docs/CONTRACTS.md)。

<details>
<summary>🛠️ 构建说明（开发者）</summary>

**源码**：`config-ui-gpui/`（Rust + GPUI UI）与 `config-ui-reactor/`（共享控制器/服务/生成器 + `settings.exe` 后端；面板 UI 只经 localhost HTTP 访问后端），单元测试随源码。

**构建**（仓库根，Git Bash）：

```bash
make fetch-fonts        # 首次必须：拉取随包字体（第三方素材，48 MB，不入库）
make buildClientReactor # GPUI 设置面板 → bin/ui/ + settings.exe 后端 → bin/
make kf-engine          # 引擎 → bin/kf-engine.exe
make command-input      # 命令框 → bin/KeyFlux-CommandInput.exe
make launcher           # 入口 → launcher/target/release/KeyFlux.exe
make OUT_DIR=<部署树> sync-out   # 同步到部署目录（需先停引擎）
```

- `make fetch-fonts` 按 `tools/fonts-manifest.json` 下载并校验 sha256；也可以 `-FromLocal <dir>` 从已有副本复制
- 门禁由 `tools/cargo-gates.ps1` 统一执行（`fmt --check` / `clippy -D warnings` / `test`），不在别处另抄一份
- 工具链经 `config-ui-reactor/env.ps1` 注入（设置 MSVC/Windows SDK 与 `RUSTUP_HOME`/`CARGO_HOME`；cargo 不在 PATH 时先跑它）
- **构建产物不入库**：`bin/kf-engine.exe`、`bin/KeyFlux-CommandInput.exe`、`bin/settings.exe`、`bin/ui/`、随包字体全部在 `.gitignore` 里；新 clone 上这些文件不存在，先跑上面的构建命令

**运行原理**：GUI 拉起 `settings.exe --headless` 子进程（Mutex 单实例 + Job Object 兜底回收，`BREAKAWAY_OK` 保托盘存活），经 localhost HTTP 调用既有 API（服务仅绑定回环地址，启动时随机生成 token 并强制 Bearer 鉴权）；GUI 不直接写 config.json。

**入口**：`launcher/` 构建的 `KeyFlux.exe` 经计划任务拉起引擎；设置面板由命令框 `se`、托盘菜单或直接运行 `bin\ui\KeyFlux.Settings.exe` 打开。

</details>

---

🙌 上游项目：[xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap) · 📄 许可：[GPL-3.0](./LICENSE)
