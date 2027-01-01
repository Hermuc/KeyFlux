# tools/parity — 生成端差分对账（P0）

## 用途

守护生成端的**逐字节契约**（迁移背景见 `docs/plan-rust-migration.md`）：

- 把 `config.json` 送进生成器，按 manifest 声明的 `artifacts` 产出多份产物；
- 与 `reference/` 里冻结的基线**逐字节**比对（SHA-256）。
- Go 后端已于 2026-10-06 退役；基线冻结为历史契约，由当前 Rust 生成器
  （`config-ui-reactor/src/generator/`）逐字节复现。

产物与模板的对应：

| artifact | 命令 | 模板 | 基线文件 |
|---|---|---|---|
| `plan` | `DumpPlan <cfg> <out>` | —（Rust 生成器 plan） | `<name>.plan.json` |
| `skin` | `GenerateAHK <cfg> CommandInputSkin.tmpl <out>` | `templates/CommandInputSkin.tmpl` | `<name>.skin.txt` |

它的作用是：把生成行为钉在冻结基线上——模板、生成器、内置行为目录任何无意变更都会被逐字节抓出；
有意变更须重新 `-Capture` 并审阅 diff。

## 用法

```bash
make parity                                      # 用 bin/settings.exe 复现基线
pwsh -File tools/parity/run_parity.ps1 -Exe <path>   # 换一个 settings.exe
pwsh -File tools/parity/run_parity.ps1 -Capture      # 重新录制基线
pwsh -File tools/parity/run_parity.ps1 -Exe <path> -Kinds plan   # 只比某个产物
```

- 输出末行为 ASCII：`PARITY: n/n PASS [CHECK|CAPTURE]`；失败时附 `  - <item> : MISMATCH [plan,skin]`。
- 退出码：0 = 全过，1 = 有任何不等（可直接作 CI 闸门）。
- `-Kinds`（可多值，如 `-Kinds plan,skin`）只比指定产物（`manifest.json` 的 `artifacts` 可选 `plan`/`skin`）。
  ⚠️ 参数名 `Kinds` 与脚本内局部变量 `itemKinds` 是**刻意不同名**的：PowerShell 变量名
  大小写不敏感，若局部变量也叫 `kinds` 会覆盖参数、使过滤恒真（已实测踩过）。
- ⚠️ **`-Exe` 用法**：内置行为包取自**可执行文件目录**下的 `behaviors/`
  （部署树里 `settings.exe` 与 `behaviors/` 同层）。若直接从
  `config-ui-reactor/target/release/settings.exe` 运行，需先把 `bin/behaviors` 拷到它旁边，
  否则行为目录为空 ⇒ `selectedAction` 的 `name` 会退化成 id、对账必红。

## 目录

| 路径 | 说明 |
|---|---|
| `manifest.json` | 语料清单（`config` 相对本目录；`artifacts` 选 `plan`/`skin`；可选 `plugins` 指向仓库内插件源，运行时拷贝为工作目录同级 `plugins/`） |
| `corpus/` | **冻结**的输入配置 |
| `reference/` | **冻结**的基线产物（由 `-Capture` 从参考实现录制，入库） |
| `run_parity.ps1` | 脚本本体（**纯 ASCII**：`pwsh -File` 会误读无 BOM 的 UTF-8 中文） |

## 语料（覆盖了什么）

| item | 来源 | 覆盖面 |
|---|---|---|
| `factory` | 出厂 `data/config.json` 的冻结副本（`run_parity.ps1` 每次运行先校验两者一致，忽略行尾；漂移直接失败） | 真实样例（键位/缩写/选中动作/窗口组/QuickSwitch…） |
| `factory-plugins` | 同上 + `plugins/examples` 拷为同级 `plugins/` | 插件注入路径（验证生成端读到外部插件，产物字节随之变化） |
| `synthetic` | `config-server/internal/script/golden_test.go` 的 `syntheticConfig()` 导出的 JSON（**Go 冻结语料** —— Go 后端 2026-10-06 退役, 36ccb83；文件已随语料入库, 溯源 `git show 36ccb83^:config-server/`） | **覆盖矩阵全集**：9 个 TypeID 各分支、缩写注册表（含 ct5 去单引号）、`hotifHeader` conditionType 0–5、`.KeyMapping` 重映射、windowGroups 单行/多行、QuickSwitch `excludedPrefixes`… |
| `no-capslock-abbr` | 出厂配置 + keymap `id==5` 置 `enable:false` | **`{{ if .CapslockAbbrEnabled }}` 的 skip 路径**（该盲区曾漏掉一个字节偏差：capslock 关闭时 Rust 多输出 1 个空行；由 corpus 外的独立抽查发现） |

`synthetic` 语料 = Go 冻结产物（Go 后端 2026-10-06 退役 ⇒ **不再有再生成入口**；语料文件已入库，
契约变更时手工更新并重录基线）：

```bash
pwsh tools/parity/run_parity.ps1 -Capture     # 语料更新后必须重录基线
```

⚠️ **`synthetic` 不是 golden 的输入**：`ParseConfig` 在加载时会把为空的 entry `name`
补成行为目录里的本地化名（`open_url` → `默认浏览器打开网址`），因此 JSON 往返**无法**
逐字节相等；它是一份**不同、但同样合法**的输入，用于让 Rust 侧走全矩阵的每条渲染分支
（已用 21 个矩阵锚点核对）。生成端真源已迁至 Rust（`config-ui-reactor/src/generator/`）；
历史备注：基线录制时与 Go 字面量逐字节等价，已随 Go 退役的 `testdata/golden.keyflux.ahk`
不再用于对账。

## 基线依赖的输入（这些改动必须重新 `-Capture`）

| 输入 | 说明 |
|---|---|
| `templates/CommandInputSkin.tmpl` | 模板（manifest 的 `skinTemplate`） |
| `bin/behaviors/**` | **内置行为包**——`LoadBehaviorCatalog` 从 **`settings.exe` 所在目录**读 `behaviors/`（故 `settings.exe` 必须与 `behaviors/` 同目录，否则目录内容不同→基线不等） |
| 语料同级 `plugins/` | 由 manifest 的 `plugins` 字段在运行时拷入工作目录 |
| `syntheticConfig()` | 改了它就要重导出 `corpus/synthetic/config.json`（见上） |

## 语料约束（重要）

（历史）Go 渲染路径存在已知 map 迭代非确定性（见 `config-server/internal/script/golden_test.go`，该文件随 Go 后端于 2026-10-06 退役
的「确定性约束」段）：同一 keymap 内 `(TypeID, hotkey)` 并列、或 ID==1 里 `WindowGroupID` 重复时，
输出顺序取决于 map 随机序。

因此：

1. 语料配置必须**规避**上述并列（否则基线会 flake）；
2. `-Capture` 会**跑两遍**，产物不一致即拒绝录制并报 `NONDETERMINISTIC`——把 flake 挡在录制环节。

## 什么时候要 `-Capture`

仅当**有意的**生成规则变更（改了生成器/模板并接受新行为）时重新录制；录制后基线随之更新。
若是无意变更 ⇒ 说明生成行为被意外改动，应修代码而不是重录基线（与 golden 的处理方式一致）。

## 行尾与 git（重要）

`reference/` 与 `corpus/` 在根 `.gitattributes` 里标记为 **`-text`**（原字节存取，禁 EOL 转换）：
本闸门是**字节级**的，而 `core.autocrlf=true` 会在 checkout 时把存储的 LF 变成 CRLF
⇒ 生成的 `plan.json`（LF）与取出的 reference（CRLF）不等，**只有 CI 会红**（本地工作区不重取，不复现）。

- **不要**改成 `text eol=lf`——生成的 `CommandInputSkin.txt` 本就是 CRLF，强制 LF 会改坏该产物。
- 新增 reference 文件后若 `git add` 未按新属性重新哈希，需 `git rm --cached` 再 `git add` 强制重存。

## CI

`.github/workflows/analyzers.yml` 的 `parity-gate` 用当前构建的 `settings.exe` 复现基线
（守护「基准不漂移」）。
