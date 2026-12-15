# KeyFlux 日志系统（kf-log）维护指南

> 2026-12-15 建立。适用于引擎、命令框、启动器、设置面板/后端。

## 为什么有 kf-log

旧日志分散在 `LogSink`、`hooklog`、`paniclog`、`usermsg` 与 `println!` 中：没有级别、
没有时间戳、没有轮转，生产日志 97% 是按键事件，GUI 子系统下 `println!` 直接丢失。
`kf-log/` 是一个**std-only、零第三方依赖**的本地 crate，供所有组件共用：

- 级别：`Error < Warn < Info < Debug < Trace`（默认 release=`Info`，debug 构建=`Debug`）
- 统一格式：`YYYY-MM-DD HH:MM:SS.mmmZ [LEVEL] [target] message`
- 按大小轮转与归档保留；主日志 8 MiB × 4 份、错误镜像 2 MiB × 4 份；单行截断 2000 字符
- 主日志 + 错误镜像（`Error` 及以上同时写两个文件）
- 热路径有界非阻塞队列（`try_log_*!`；主循环 `drain()`；溢出输出 WARN 汇总）
- 全局 panic hook（保留默认 stderr 输出，同时写主日志与错误镜像，含 `[panic]` 标记）
- 启动早期致命日志直写（日志器未初始化时的兜底）
- 运行期级别文件（`<日志目录>/log-level.txt`，引擎主循环每秒轮询）

## API 速查

```rust
use kf_log::{Level, LogConfig};

let mut cfg = LogConfig::new("engine", log_path);   // 自动推导 level_file=`<dir>/log-level.txt`
cfg.error_file = Some(error_path);                   // 可选错误镜像
cfg.mirror_console = cfg!(debug_assertions);         // 调试构建同时回显 stdout（write_all，不 panic）
cfg.auto_flush = false;                              // 低频进程设 true，每条立即落盘
let _ = kf_log::init(cfg);                           // 幂等；主文件打不开返回 Err 但仍可运行
kf_log::install_panic_hook();

kf_log::log_info!(target: "engine", "启动完成");        // 直接写入（缓冲，按需 flush）
kf_log::log_warn!("带格式 {} 的告警", value);            // 默认 target = module_path!()
kf_log::try_log_trace!(target: "engine/key", "vk=0x{:02X}", vk); // 热路径非阻塞队列（级别禁用时零分配）
kf_log::try_log_lazy!(kf_log::Level::Info, "engine/key", "vk=0x{:02X}", vk); // 任意级别惰性入库
kf_log::drain();          // 主循环取队列（引擎主循环每轮）
kf_log::flush_if_due();   // 每秒最多刷盘一次
kf_log::flush();          // 退出/关键节点无条件刷完（先 drain 再写盘）
```

已格式化的旧代码可用 `log_owned(level, target, String)` / `try_log_owned(...)`。

🔴 `*_owned` 变体会**先求值消息再判断级别**（兼容旧调用点）；级别禁用时调用侧 `format!` / `.to_string()`
仍会分配。钩子回调/热路径必须用 `try_log_lazy!` 或 `try_log_*!` 宏，禁用级别时不执行格式化。

## 级别与运行期开关

初始化优先级：**显式参数（`--log-level`） > 环境变量 `KF_LOG_LEVEL` > `<日志目录>/log-level.txt` > 构建默认**。

- `KF_LOG_LEVEL=debug`（或 `error|warn|info|debug|trace`）作用于任何使用 kf-log 的进程。
- 引擎支持运行期级别文件：向部署树 `logs\log-level.txt` 写单行（如 `trace`），
  引擎主循环每秒读取并应用；切换为 Trace 后按键 `DOWN/UP` 行会出现，切回 `info` 即降噪。
- 级别含义：`Error` 失败/致命/panic；`Warn` 降级/告警；`Info` 生命周期/配置/会话/动作；
  `Debug` 状态细节与高频跳过原因；`Trace` 每键原始事件等高噪声诊断。

## 文件位置与构成（部署树）

| 文件 | 写入者 | 说明 |
|---|---|---|
| `logs\kf-engine.log` | kf-engine | 主日志；`--log <path>` 指定，追加写；保留 `=== kf-engine 启动` 行 |
| `logs\engine_error.log` | kf-engine | 全部 `Error`+ 镜像 + panic/fatal；启动即创建空文件（设置面板按钮可打开） |
| `logs\command-input.log` | KeyFlux-CommandInput | 启动/致命/单实例接管等；目录可用 `KF_LOG_DIR` 覆盖 |
| `logs\launcher.log` | KeyFlux.exe（launcher） | schtasks 启动结果与失败 |
| `logs\panel.log` | KeyFlux.Settings.exe | 启动/字体 flags/面板退出错误与 panic |
| `logs\settings.log` | settings.exe | CLI 子命令失败错误（保留 stdout/stderr 输出不变） |
| `%TEMP%\kf_plugin_warn.log` | kf-core::pluginlog | **兼容保留**；同时镜像到引擎主日志（target `plugin`） |
| 外部插件 stderr | kf-plugin-host → 引擎 | 宿主注册处理器后写入引擎主日志（target `plugin/stderr`） |

轮转归档命名为 `<stem>.<YYYYMMDD-HHMMSS-mmm>.log`（重名加 `-N`），只删除匹配该模式的旧归档；
Windows 下重命名失败时记录一次自告警并继续写当前文件，不阻塞、不 panic。

## 兼容约束（改日志前必读）

- 保留 `--log <path>` 语义、`kf-engine.log`/`engine_error.log` 文件名、启动行 `=== kf-engine 启动`、
  `[panic]`/`[fatal]` 标记与 `--panic-test`（期望退出码 101 且日志出现 `[panic]`）。
- **钩子回调/低级键盘钩子线程内禁止 IO**：只能用 `try_log_*!` 或有界队列，不能直接写文件/锁等待；
  回调变慢会超过 `LowLevelHooksTimeout` 导致系统跳过钩子、按键延迟。
- **引擎守护主路径不要用 `println!` 写日志**（GUI 子系统丢弃输出，CLI 管道断开时还会 panic）；
  交互式 CLI 子命令保留 stdout 输出。
- 不改 `config.json` 结构；级别切换走 CLI/env/level 文件。
- 命令框 R19 已扩展：允许本地文件日志（`logs/command-input.log`），仍无网络/无注册表/无钩子/
  不读命令行参数。

## 门禁与历史行

- `kf-log` 已纳入 `make check`（`check-kf-log`）、`make analyzers` 与 `.github/workflows/analyzers.yml`；
  它此前没有独立门禁，底座损坏时下游四个 crate 会在调用方报红。
- `kf-engine.log` 是追加写：2026-12-15 之前的历史行仍是旧格式（`[  123ms] DOWN vk=...` 或无时间戳），
  不会被重写。排查新格式请按 `^\d{4}-` 或 `[ERROR]`/`[WARN ]`/`[INFO ]` 过滤。

## 故障自检

1. `kf-engine.exe --panic-test --log <目录>/x.log`：检查 `<目录>/x.log` 与 `<目录>/engine_error.log`
   均出现 `[ERROR] [panic]`，退出码 101。
2. 默认级别下按键事件不落盘；写 `<日志目录>/log-level.txt`=`trace` 后按键应出现 `[engine/key]` 行。
3. 排查看不到日志时先确认：进程是否走 `--log`/默认路径；级别是否为 `info` 以上；是否使用了
   `try_log_*!` 队列但主循环未 `drain`；写文件失败是否被静默（`init` 返回 Err 需调用方提示）。
