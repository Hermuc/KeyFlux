# 彻底移除 hideMatrix 设置项（2027-01-02）

## 目标
删除选项页「隐藏悬浮按键矩阵窗口 (headless 场景/低打扰需求)」这一历史遗留开关，连同它的配置字段、DTO 字段、处理消息、文案键与出厂配置/语料中的残留。

## 根因（勘察）
- 该选项读写 `options.hideMatrix`；旧文档记载它原本控制 `settings.exe` 控制台「黑客帝国代码雨」动画，Rust 版本引擎明确不读（`kf-core/src/config/legacy.rs` 注释：只被设置面板使用，引擎不读但合法）。
- 当前版本中勾选它只会在保存时把布尔值原样写回 `config.json`，无任何可见行为。
- 字段同时存在于三套孪生模型（面板 `models::Options`、生成端 `generator::model::Options`、HTTP `OptionsDto`）及 API 冻结基线 `GET /config` 中，删除必须三处同批并重录基线。

## 决策与改动
- `config-ui-gpui/src/pages/settings.rs`：移除该行 checkbox 与 `Message::Opt(OptEdit::HideMatrix(_))` 派发；其他设置区只剩开机自启 / 界面主题 / 引擎日志。
- `config-ui-reactor`：删 `OptEdit::HideMatrix`、`apply_opt_global`、三套模型的 `hide_matrix` 字段、`OptionsDto` 字段与双向映射；删孤儿 i18n 键 `902`（`key_count` 382 → 381）；补测试断言旧配置带 `hideMatrix` 时 GET 响应不再回显。
- `config-ui-reactor/tests/fixtures/config_save.json`：冻结夹具同步去掉字段（ParseConfig→落盘不再输出）。
- 出厂 `data/config.json` 与 `tools/parity/corpus/{factory,no-capslock-abbr,synthetic}/config.json` 删字段；`readme.md` / `readme.en.md` 删代码雨条目。
- `kf-core/src/config/legacy.rs`：`hideMatrix` 从「设置面板专用合法字段」改为「已移除历史字段」白名单，旧配置仍可静默读取，避免引擎对旧生产配置误报未知字段；面板下次保存会剥离该键。
- API 基线：有意契约变更导致 `GET /config` 少 19 字节（`"hideMatrix":false,`），用新 `bin/settings.exe` 执行 `tools/api-parity/run_api_parity.ps1 -Capture` 重录；parity 生成端产物不含该字段，语料同步后 `PARITY: 4/4 PASS`。
- 部署：面板与 `bin/settings.exe` 都要更新；生产树 `data/config.json` 不主动改写（遵守红线，用户保存时自然去除旧键）。

## 验证
- `tools/cargo-gates.ps1 -Project config-ui-reactor -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1`：fmt / clippy / 456+9+4 测试 / release 构建全过。
- `tools/cargo-gates.ps1 -Project config-ui-gpui -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1`：fmt / clippy / 4 测试 / release 构建全过。
- `tools/parity/run_parity.ps1` → `PARITY: 4/4 PASS [CHECK]`。
- `tools/api-parity/run_api_parity.ps1 -Check -Exe bin/settings.exe` → `API-PARITY: 23/23 PASS [CHECK]`（重录前 22/23，唯一差异 step 2 `GET /config` -19 B）。

## 回滚
回滚对应代码提交与 api-parity 基线提交（`GET_config.json`、`manifest.json`）即可；无数据迁移。
