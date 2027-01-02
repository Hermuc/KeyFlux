# 移除「B 站链接关联（bilibili://）」设置项（2027-01-02）

## 目标
选项页「其他设置」里的「B 站链接关联（bilibili://）」一行及其整个功能链路彻底移除，包括设置项本身、状态检测/关联/取消的消息与 HTTP 端点、注册表读写与 `bilibili://` 打开路由、i18n 文案与文档。

保留：选中动作页「B 站视频打开方式策略」（`openBilibili` 策略卡、`open_bilibili` 动作、`ActionHost::open_preferred_app` 优先应用路径、`piliplus.exe` 探测与直接启动）。

## 勘察结论
- 前端：`config-ui-gpui/src/pages/settings.rs::settings_section_other` 调 `bilibili_protocol_row`（`2646–2651` 六条文案），状态来自 `Shell.bilibili_protocol`。
- 控制器：`config-ui-reactor/src/app.rs`（Shell 字段与分派）、`app/messages.rs`（5 条 `BilibiliProtocol*`）、`app/handlers/misc.rs`（刷新/加载/关联/取消/完成 + `protocol_result` + 6 个测试）、`app/handlers/keymap.rs`（启动完成后 `bilibili_protocol_refresh`）。
- 服务/后端：`services/api.rs`（trait + HTTP 实现 3 个方法）、`services/cli_api.rs`（3 个方法）、`models/protocol.rs`（`ProtocolStatus`）、`server/handlers_protocol.rs`、`server/mod.rs`（3 条路由 + 路由测试）。
- 平台层：`kf-win/src/piliplus.rs` 提供注册表读写的 `protocol_status` / `register_protocol` / `unregister_protocol` / `ProtocolStatus`，以及 `open_video` 的 `bilibili://` 协议路由（`OpenRoute::Protocol`）；`find_exe` 探测链里有一项「已注册且指向 PiliPlus 的协议 command」。
- 调用链：`kf-engine/src/actionhost.rs::open_preferred_app(id, url)` → `piliplus::open_video(id, url)`；`kf-core/src/selectedaction.rs` 的 `ActionHost` trait 与 6 个测试断言 `preferred_calls` 含 `id`。
- `docs/CONTRACTS.md` §3.14 与 431 行、`readme.md` / `readme.en.md` 提到协议关联；`tools/api-parity` 基线无 `/api/protocol/bilibili` 语料，删除端点无需重录 parity。
- `kf-win/src/regkey.rs::delete_key` 仍被 regkey 自身测试用于清理，保留。

## 决策（ADR-lite）
1. **整条功能移除，不做开关**：删 UI 行、控制器消息/状态、HTTP 端点、模型、注册表读写实现与 i18n 六键（`i18n::key_count` 387 → 381）。
2. **协议打开路由与 `id` 参数一并删除**：`open_video(url) -> Result<bool, String>`（找到即 `ShellExecute <exe> <url>`）；`ActionHost::open_preferred_app(url)`；`find_exe` 不再读 `HKCU/HKCR/HKLM\...\Classes\bilibili`。
   - 理由：协议关联已无入口，再读注册表做路由属于残留能力；PiliPlus 单实例转发依赖运行中进程 exe 路径，直接启动路径不受影响。
   - 备选 reject：只删设置行、保留端点与注册表路由 → 留下无消费者的死功能（端点、注册表写入、模型）。
3. **不动选中动作策略**：`openBilibili` 配置、`preferredApp`/`appliesTo` 校验、`piliplus.exe` 探测顺序（运行中进程 → 快捷方式 → 常见安装位置/PATH）与 30s 缓存保持。

## 实现范围
- `config-ui-gpui/src/pages/settings.rs`：删 `bilibili_protocol_row` 与调用。
- `config-ui-reactor`：`app.rs`、`app/messages.rs`、`app/handlers/{misc,keymap}.rs`、`services/{api,cli_api}.rs`、`models/mod.rs`、`server/mod.rs`；删 `models/protocol.rs`、`server/handlers_protocol.rs`；`resources/i18n.json` 删 2646–2651，`services/i18n.rs` 计数 381。
- `kf-win/src/piliplus.rs`：删 `ProtocolStatus`、`OpenRoute`、`protocol_status`、`register_protocol`、`unregister_protocol`、`invalidate_cache`、注册表 command 解析与相关测试；`open_video(url)` 直启。
- `kf-core/src/selectedaction.rs`：`ActionHost::open_preferred_app(&mut self, url: &str)`，`FakeHost.preferred_calls: Vec<String>` 与断言。
- `kf-engine/src/actionhost.rs`：`open_preferred_app(url)` 与日志调整。
- 文档：`docs/CONTRACTS.md` §3.14、431 行；`docs/CHANGELOG.md` 追加一行；`readme.md` / `readme.en.md` 去掉协议关联提示。

## 验证
- `config-ui-reactor`、`config-ui-gpui`、`kf-win`、`kf-core`、`kf-engine`：fmt + clippy `-D warnings` + test；`config-ui-gpui` 与 `config-ui-reactor` release（`KEYFLUX_VERSION=1.0-beta1`）。
- 全仓 `rg` 检索 `api/protocol/bilibili`、`BilibiliProtocol`、`ProtocolStatus`、`register_protocol`、`bilibili://` 无残留（除历史 CHANGELOG 与文档说明）。
- 实机：面板选项页「其他设置」不再出现 B 站链接关联行；选中动作页策略卡正常；api-parity 无对应语料，跑 reactor 测试即可。
- 部署：`tools/deploy_panel.ps1`（面板）+ `bin/settings.exe` 同步生产树（端点删除在后端）。

## 回滚
- 恢复上述源码改动并重建 `bin/settings.exe` 与 `bin/ui/KeyFlux.Settings.exe`。
