[![en](https://img.shields.io/badge/lang-en-red.svg)](https://github.com/Hermuc/KeyFlux/blob/main/readme.en.md)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/Hermuc/KeyFlux)
[![License](https://img.shields.io/badge/License-GPL--3.0-blue)](./LICENSE)

# ⌨️ KeyFlux

> Windows 键盘效率工具 —— **让双手不必离开主键区**。
>
> 引擎已用 Rust 重写，AutoHotkey 运行时于 **2026-12-01 完全退场**。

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
3. 按 <kbd>CapsLock</kbd> + <kbd>S</kbd> + <kbd>E</kbd> 打开设置界面 ⚙️

📖 [快速入门](https://xianyukang.com/MyKeymap.html#mykeymap-%E7%AE%80%E4%BB%8B) · 🎬 [视频介绍](https://www.bilibili.com/video/BV1Sf4y1c7p8)

## 🖼️ 界面预览

| ![features](./doc/features.png) | ![夏日大作战](./doc/夏日大作战.gif) |
| ------------------------------- | ----------------------------------- |

![settings](./doc/settings.png)

## 🔀 与原版的主要差异

本 fork 基于上游 [xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap)，主要改造如下：

- 🖥️ **原生设置窗口**：Rust + WinUI3 桌面端（`config-ui-reactor/`，迁移自旧 Avalonia 版）取代旧 Vue 浏览器版，热键/托盘直接唤起，经 localhost HTTP 与 **Rust 后端**（`config-ui-reactor` 构建的 `settings.exe`，Go 后端已于 2026-10-06 退役）通信，配置写盘由后端统一负责
- ⚡ **「选中动作」系统**：选中文本或文件后按快捷键即执行预设操作，规则可可视化配置；支持「文件后缀」「文本特征」两类匹配，文本特征与行为强制联动，避免「选中链接却被程序打开」的错配
- 🎨 **CommandInput 皮肤可配置**：输入框外观（背景、边框、圆角、网格线、按键配色、窗口位置、阴影等 18 项）可视化调整，存于 `commandInputSkin`
- 🛡️ **更不容易崩溃**：单个热键配置出错只跳过并提示，不会导致整个程序退出
- 🧰 **开机自启 + 一键卸载**：自启用 Windows 计划任务 `\KeyFlux`（登录后延迟 3 秒启动、失败自动重试、路径变更自愈）；附带全中文「卸载软件.bat」，二次确认后结束进程、清理自启与残留
- 🚪 **托盘程序一键唤出**：微信/QQ 等最小化到托盘后，快捷键秒级唤出主窗口，不会重复启动新实例
- 🌈 **细节打磨**：使用指南页文档可阅读编辑、滚动条 Fluent 化、强制浅色主题、窗口标识符写法即时校验等

<details>
<summary>🔍 展开完整细节</summary>

- 💊 **黑客帝国代码雨**：直接运行 `bin\settings.exe` 时控制台显示「黑客帝国」风格代码雨动画（`options.hideMatrix` 可关闭）
- ⚡ **选中动作（完整）**：
  - **文件后缀**：`jpg`、`png` … 支持「常用分组快捷填入」，一键填入图片/文档/代码/压缩包/视频/音频等分组后缀，分组表可在配置文件自定义
  - **文本特征**：自动识别 链接 / 路径 / 磁力链接 / B 站视频号（AV 号 / BV 号） / 纯文本
  - **内置 5 类文本行为**：打开网址、打开路径（选中内容为注册表路径时自动定位到注册表编辑器对应项）、打开文件夹、磁力下载（唤起默认 BT 工具）、打开 B 站视频（用系统默认方式打开对应视频）
- 🚪 **托盘唤出增强**：唤出后鼠标自动还原到唤起前位置；FlClash 最小化到状态栏可秒开、资源管理器冷启动与切换、AyuGram 动态标题同步等问题均已修复（v13）
- 🪟 **窗口标识符校验引导**：裸写 `xxx.exe` 会即时红字报错并提示正确写法（`ahk_exe` 前缀）；标题会变的软件建议用进程匹配
- 📝 **使用指南页文档**：还原 Web UI 版式，正文可直接选中复制，编辑入口在页面底部编辑区，保存即时回显
- 🖱️ **滚动条交互**：悬停即时加粗、移开立即变细（Fluent 默认 0.5s/2s 延迟 → 0），Thumb 两端胶囊圆角，宽度 14px → 13px
- 🔧 **其他**：设置页菜单高亮跟随页面、快捷键输入框对齐、保存按钮常驻、导航图标换回 MDI 风格

> 🔧 开发者：先看 [文档总索引](./docs/README.md)（全部文档按用途分类，含「为什么有些文档不在这里」）；逐条修改记录见 [CHANGELOG](./docs/CHANGELOG.md)，行为契约见 [CONTRACTS](./docs/CONTRACTS.md)（2026-09-05 起，当前权威）。

</details>

## 🧩 架构与扩展生态

引擎已从 AutoHotkey 全面重写为 Rust（2026-12-01 完成 AHK 退场），并已落地 Lua 插件系统：

| 模块 | 职责 |
| --- | --- |
| `kf-core/` | 纯逻辑：动作计划、缩写对账、模糊匹配、文本特征、搜索结果解析（零 Win32 依赖，可单测） |
| `kf-engine/` | Win32 宿主：键盘钩子、模式机、命令框桥、Lua 插件宿主（`luahost`） |
| `command-input/` | 命令框（独立 exe，KFR3 结果协议） |
| `config-ui-reactor/` | 设置面板（Rust + windows-reactor / WinUI3）+ `settings.exe` 后端 |
| `launcher/` | 用户双击的入口 `KeyFlux.exe`（调计划任务拉起引擎） |
| `data/plugins/` | 随包插件（Lua）：`everything_search` / `quick_switch` |

- 📇 **缩写命令查表化**：由「生成时硬编码 switch」改为「运行时注册表查表」，CapsLock / 分号两域隔离，并与配置声明的集合自动对账（`kf-core/abbrreconcile`），两侧不一致即时暴露
- 📡 **事件总线**：模式进出 / 缩写提交 / 选中动作 / 插件生命周期统一广播
- 📚 **插件开发**：示例插件与各自 `README.md` 在 `plugins/examples/`（`everything_search` 35 KB 文档含完整能力用法），`data/plugins/` 是随包副本；设计文档见 [DESIGN-LUA-PLUGIN](./docs/DESIGN-LUA-PLUGIN.md)，交接背景见 [HANDOFF-LUA-PLUGIN](./docs/HANDOFF-LUA-PLUGIN.md)
- 🔌 **插件框架（Lua）**：`kf.*` 能力层共 12 张子表 —— `action` / `log` / `ui` / `selection` / `run` / `window` / `send` / `config` / `fs` / `now` / `everything` / `suggest`。其中 `selection` / `window` / `run` / `send` / `config` 五项受权限门控（未授权记日志并返回 nil，不抛出）；`fs` 读写限定在插件私有目录；`everything` 负责搜索、`suggest` 负责把候选投递给命令框，两者解耦 —— 任一插件都能用 `suggest` 显示自己的候选。权限模型另预留 `events` 命名空间（Lua 侧尚未挂载）。Lua 5.4 编译进引擎，插件无需外部运行时

<details>
<summary>🗺️ 功能进展</summary>

| 功能 | 状态 |
| --- | --- |
| Rust 引擎重写 | ✅ 完成（2026-12-01 AHK 退场）：键盘钩子、模式机、命令框桥、插件宿主全在 `kf-engine` |
| Lua 插件系统 | ✅ 完成：`kf.*` 能力层 + 权限门控 + 受限 `require`，Lua 5.4 编译进引擎 |
| Everything 本地搜索插件 | ✅ 已实现（Lua）：实时刷新候选、`es.exe` 查询、自动拉起 Everything |
| 快速切换插件 | ✅ 已实现（Lua）：文件夹历史、候选浮层、自动跳转 |
| 命令模糊输入 | ✅ 逐字符实时后缀校验（误输 `dfc` 时尾部命中 `fc` 立即执行，最长后缀优先）；编辑距离容错仍在规划 |
| 插件市场 / 第三方插件分发 | 接口就绪，尚无分发渠道 |

</details>

详细契约（接口签名、插件清单格式、L2 JSON-RPC 协议、7 条不可协商约束）见 [docs/CONTRACTS.md](./docs/CONTRACTS.md)。

<details>
<summary>🛠️ 构建说明（开发者）</summary>

- **源码**：`config-ui-reactor/`（Rust + windows-reactor 0.100 / WinUI3；2026-09-28 起取代 `config-ui-avalonia/`），单元测试随源码（`cargo test`，427 项；全仓 6 个 crate 合计 1970 项）
- **构建**：`make buildClientReactor`（完整构建 `make build` 已包含）——先跑三道闸门（`cargo fmt --check` / `clippy -D warnings` / `cargo test`）再发布；自包含 Windows App Runtime，产物整体拷入 `bin/ui/`（不入库）并改名为 `KeyFlux.Settings.exe`；工具链经 `config-ui-reactor/env.ps1` 注入
- **运行原理**：GUI 拉起 `settings.exe --headless` 子进程（Mutex 单实例 + Job Object 兜底回收，`BREAKAWAY_OK` 保托盘存活），经 localhost HTTP 调用既有 API；GUI 不直接写 config.json
- **入口**：`launcher/` 构建的 `KeyFlux.exe` 经计划任务拉起引擎；设置面板由托盘菜单或直接运行 `bin\ui\KeyFlux.Settings.exe` 打开（原 AHK 入口已于 2026-12-01 随 AHK 退场移除）

</details>

---

🙌 上游项目：[xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap) · 📄 许可：[GPL-3.0](./LICENSE)
