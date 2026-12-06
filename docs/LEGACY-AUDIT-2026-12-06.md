# KeyFlux 历史遗留问题排查（2026-12-06）

> **每条发现都做了反向验证**。区分「真缺陷 / 潜在隐患 / 误报」三类。
> 有 2 条初判被自己的复核推翻，保留记录。

---

## 结论

排查 20 个维度，发现 **1 个真缺陷、3 个潜在隐患、4 个误报**。

| 类别 | 数量 | 说明 |
|---|---|---|
| 🔴 真缺陷 | 1 | 调试日志硬编码本机路径，release 也写 |
| 🟡 潜在隐患 | 3 | 当前不触发，条件变化后会 |
| ⚪ 误报（已自我推翻） | 4 | 初判看似问题，复核后无害 |
| ✅ 健康 | 12 | 无问题 |

---

## 🔴 真缺陷 1：调试日志硬编码本机绝对路径

### 事实

`kf-engine/src/clipcmd.rs:690-700`：

```rust
pub(crate) fn dbg_log(msg: &str) {
    use std::io::Write;
    let path = std::path::Path::new(r"D:\PortableApps\_Temp\clip-debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}
```

| 项 | 实测 |
|---|---|
| 调用点 | **16 处**（含生产路径 `run_selector`、`ClipCmd::show`、`cancel`）|
| 是否受 `cfg(debug_assertions)` 保护 | **否** |
| 是否受环境变量控制 | **否** |
| 本机日志文件 | 存在，1175 B，最后写入 12-05 00:37 |
| 换机器后果 | 父目录不存在 → `OpenOptions` 返回 Err → `if let Ok` 不进入 → **静默跳过，不崩溃** |

### 为什么是缺陷

不是「会崩溃」，而是：

1. **本机每次用剪贴板都在写文件**（实测累积 1175 B），无开关
2. **换机器静默失效** —— 排查问题时日志"看起来没输出"，实际是路径写不进去
3. **同项目有正确写法却没用**（见下）

### 对照：同项目的正确实现

`kf-engine/src/previewwin/window.rs:88-100`：

```rust
fn pv_dbg(msg: &str) {
    if std::env::var("KF_PV_DEBUG").is_err() { return; }        // ← 环境变量开关
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true).append(true)
        .open(std::env::temp_dir().join("kf-pv-debug.log"))     // ← temp_dir()
    { let _ = writeln!(f, "{msg}"); }
}
```

| | `clipcmd::dbg_log` | `previewwin::pv_dbg` |
|---|---|---|
| 路径 | 硬编码 `D:\PortableApps\_Temp\` | `std::env::temp_dir()` |
| 开关 | 无 | `KF_PV_DEBUG` |
| 换机器 | 静默失效 | 正常 |

**这是典型的历史遗留：同一个项目里两种实现分叉，新写的对了，旧的没回头改。**

---

## 🟡 潜在隐患 1：生产配置指向已删除的 AutoHotkey

### 事实

生产树 `data/config.json` 的 `keymaps[14].hotkeys`（Abbreviation 缩写模式）里：

| 键 | 动作 | target | 文件是否存在 |
|---|---|---|---|
| `dq` | 对齐代码注释 | `bin\AutoHotkey64.exe` + `AlignComment.ahk` | **不存在** |
| `fz` | 用剪贴板收集文本 | `bin\AutoHotkey64.exe` + `CollectText.ahk` | **不存在** |

AHK 已于 2026-12-01 从仓库与生产树完全移除（实测：仓库 `.ahk` 文件 **0 个**）。

### ⚠️ 初判被推翻

我一开始判断「用户按 dq / fz 必然失败」。复核发现：

```json
"keymaps[14]": { "name": "Abbreviation", "enable": false }
```

**该模式整体未启用**，所以当前不会触发。

### 真正的风险

这是**潜在隐患**：用户一旦启用缩写模式（该模式有 18 个缩写键），这 2 个动作就会静默失败 —— 没有报错，只是按了没反应。

---

## 🟡 潜在隐患 2：注释引用的行号内容已偏移

### 事实

代码里有 4 处、文档里有 1 处引用 `data/config.json:<行号>`。

实测行号**都在文件范围内**（2284 行），但**内容已对不上**：

| 引用 | 仓库 config.json 实际内容 |
|---|---|
| `data/config.json:2075-2076` | `"target": "bin\\AutoHotkey64.exe"` / `"args": "bin\\AlignComment.ahk"` |

而代码注释说的是别的内容。原因：仓库 `data/config.json` 停在 **10-05**（最后提交 `b2c71b6`），之后配置结构有变动，行号偏移了。

### 影响

维护者按注释去查会看到不相关内容，可能得出错误结论。

### 为什么只算「隐患」

不是功能缺陷，只是文档准确性问题。且行号仍在范围内，不会报错。

---

## 🟡 潜在隐患 3：注释引用已删除的 `tools/oracle.ps1`

3 处注释引用该文件，但它在 `adca300`（AHK 退场清理）已被删除：

- `kf-core/src/abbrreconcile.rs:1`、`:5`
- `config-ui-reactor/src/bin/settings.rs:4`

其中 `abbrreconcile.rs` 的两处是**解释性**的（"替代 oracle.ps1 的核心验证"），有历史价值；`settings.rs:4` 是**约束性**的（"二进制名必须叫 settings.exe，oracle.ps1 依赖它"），引用了不存在的文件。

---

## ⚪ 误报 1：`bin/KeyFlux-CommandInput.exe` 停在 10-31

### 初判

仓库产物停在 10-31，源码改到 12-06，落后 36 天 → 发版会打包旧版。

### 复核推翻

`.github/workflows/release.yml:103-104`：

```yaml
- name: Build command-input (fresh, so leg C is enforced)
  run: make command-input
```

L100-101 的注释甚至记录了这个事故：

> `bin/KeyFlux-CommandInput.exe` 不是当前源码的构建, 发布包就会带旧命令框 (Makefile `command-input` 目标注释记录过该事故)。这里显式重建。

**这个坑已经踩过并修好了。**

---

## ⚪ 误报 2：AHK 在代码里有 2548 处引用

### 初判

AGENTS.md 说「AHK 已退役，仓库无残留」，但代码里 2548 处引用 → 矛盾。

### 复核推翻

这些是**设计溯源注释**，不是死代码。典型例子（`kf-core/src/hotkey.rs:30-38`）：

```rust
//! ## 为什么不能照抄 AHK
//!
//! | AHK 做法 | 为什么 Rust 不能照抄 |
//! |---|---|
//! | `GetKeyState(vk, "P")` | 反映**调用线程**的输入队列；钩子线程不接收输入，读出来恒 false |
//! | `KeyWait` 阻塞等松开 | 钩子回调里阻塞 = 卡死全系统键盘 |
```

删掉这些，后续维护者会重新踩同样的坑。**应该保留。**

---

## ⚪ 误报 3：`legacy.rs`（905 行）是历史包袱

### 复核推翻

`kf-core/src/config/legacy.rs` 是**当前生产配置的解析模型** —— `data/config.json` 就是这个格式。命名有误导性（叫 legacy 但仍在用），功能必要。

---

## ⚪ 误报 4：`WinMatch::parse` 有边界缺陷

### 初判

写探针实测发现：`"ahk_exe chrome.exe 后面的标题"` 把整串当成 exe 名（`exe=Some("chrome.exe 后面的标题")`）。

### 复核推翻

查真实配置里 19 条含 `ahk_` 的 winTitle，**`ahk_` 后从无尾随标题文本**：

```text
ahk_exe WindowsTerminal.exe
ahk_class CabinetWClass ahk_exe Explorer.EXE     ← ahk_ 后紧跟另一个 ahk_
Game ahk_exe explorer.exe                        ← 标题在前，ahk_ 在末尾
酷安 ahk_exe                                      ← 前缀无值（已处理）
```

**理论边界，真实数据里不存在。**

---

## ✅ 健康的 12 个维度

| # | 维度 | 实测 |
|---|---|---|
| 1 | TODO/FIXME | 24 处，其中真 TODO 仅 **1 处**（`messages.rs:87` Phase 3b），其余是 `xxx` 占位符 |
| 2 | 死代码 | clippy `dead_code` 零警告（四个 crate）|
| 3 | Mutex 中毒处理 | `lock().unwrap()` **37 处全在测试里**，生产 0 处 |
| 4 | 硬编码用户名 | 20 处中 19 处是测试桩/`MockHost`，1 处是注释里的实测记录 |
| 5 | 生产代码绝对路径 | 8 处，6 处在 `selftest.rs`（自检模式），1 处 `SystemRoot` 有回退 |
| 6 | 文件重名 | 9 组同名文件均为不同目录的正常模块 |
| 7 | 配置分叉 | 生产多 `fileGroups`/`plugins`，`legacy.rs:18` 明确标注「KeyFlux-compiled 版独有」= 设计如此 |
| 8 | 构建产物新鲜度 | 见误报 1 |
| 9 | gitignore 遗留规则 | `bin/KeyFlux.ahk` 已无作用但无害；`KeyFlux`/`KeyFlux-*/` 仍在防误提交部署树 |
| 10 | 文件规模 | 已知债务（19 个超千行），非"遗留问题" |
| 11 | 测试覆盖 | kf-core 82.8%，已在前一份评分报告记录 |
| 12 | 依赖管理 | 有 `deny.toml`、`rust-toolchain.toml`、vendor 校验 |

---

## 反思：这次排查的教训

### 两次自我推翻

1. **陈旧产物** → 以为会发旧版，查 release.yml 发现有显式重建
2. **AHK 热键失效** → 以为必然触发，查 enable 字段发现模式未启用

两次都是**只看了"事实的一半"**：看到"文件不存在"就下结论，没查"是否会被用到"。

### 有效的做法

**探针实测**比静态阅读可靠。`WinMatch::parse` 的边界问题是写测试跑出来的，不是读代码看出来的 —— 虽然最后判定为误报，但至少知道边界在哪。

### 建议修复优先级

| 优先级 | 项 | 理由 |
|---|---|---|
| **P1** | `clipcmd::dbg_log` 改用 `temp_dir()` + 环境变量开关 | 真缺陷，改动小（照抄 `pv_dbg` 即可）|
| P2 | 清理生产配置里的 AHK 引用 | 潜在隐患，避免用户启用缩写模式后踩坑 |
| P3 | 更新注释里的行号引用 | 文档准确性 |
| — | AHK 溯源注释 | **不要删**，有维护价值 |
