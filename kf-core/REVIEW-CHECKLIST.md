# kf-core / kf-engine 每轮审查清单

> 这份清单是为了解决一个具体问题：**把「测试通过」当成「没有 bug」**。
>
> 事实是：Round 1 的 kf-engine 测试全绿，但 53 个热键绑定全部是死的。
> 测试只能验证你**想到**的地方；审查要找的是你**没想到**的地方。

## 提交前必做的七项

### 1. 语义对账（最重要）

新代码里**每一个业务判断**，都要能指向具体的权威来源：

| 判断 | 必须指向 |
|---|---|
| 动作类型分派 | `kf-core/src/actionplan.rs`（旧生成器 `typeN` 已删） |
| 热键语义 | `kf-core/src/hotkey.rs` / `kf-core/src/commandresolver.rs` 或实测探针 |
| 窗口匹配 | `kf-core/src/commandresolver.rs` 窗口条件 + 引擎窗口探针（旧 AHK `SetTitleMatchMode` 实测口径：Mode=2 子串、Fast 不区分大小写） |
| 时序 | 现行实现与实测探针（旧 `KeymapManager.ahk` 已删） |

**凭记忆的一律标注「待确认」并实测。** Round 4 我凭记忆以为 AHK 默认区分大小写，
实测 `A_TitleMatchMode=2` + `Fast` 才确认是不区分。

### 2. 变异测试（找测试的漏洞）

**故意改坏代码，看测试会不会红。** 这是唯一能验证「测试真的在测行为」的方法。

已抓到 2 个真实缺陷：

| 变异 | 结果 | 说明 |
|---|---|---|
| `exe` 全等 → `starts_with` | 测试仍绿 | 测试用例 `code-insiders.exe` 不以 `code.exe` 开头，测不出前缀陷阱 |
| `valueID 9` Maximize → Minimize | 测试仍绿 | 测试只断言 `is_some()`，没验证映射到哪个变体 |

跑法（PowerShell）：

```powershell
$p = "...\kf-core\src\<file>.rs"
$orig = Get-Content $p -Raw
$mut = $orig.Replace('<原代码>', '<改坏后的代码>')
Set-Content -Path $p -Value $mut -NoNewline -Encoding UTF8
cargo test --offline --lib <module>    # 必须变红
Set-Content -Path $p -Value $orig -NoNewline -Encoding UTF8   # 恢复
```

**判据：每个变异都必须变红。仍绿就是测试漏洞。**

### 3. 静默失败扫描

搜代码里有没有「什么都不做就返回 Ok」的路径：

- ❌ `_ => Ok(())` 吞掉未知输入
- ❌ `if !supported { return Ok(()) }`
- ✅ `Err(ExecError::NotImplemented(...))` —— 显式报错让调用方能记日志

### 4. 契约一致性

跨模块字段的含义是否统一。已发现的坑：

- `WindowInfo.exe` 必须是**文件名**（`code.exe`），不是路径 —— 采集侧要保证
- `WindowInfo.title` 是原始标题，匹配时由 `WinMatch::matches` 负责大小写

### 5. 边界与脏数据

用真实配置里的脏数据测：

| 脏数据 | 出处 |
|---|---|
| `酷安 ahk_exe` | 前缀无值 |
| ` ahk_exe steamwebhelper.exe` | 前导空格 |
| `{text}{}` | 字面 `{}` |
| `{blind}{^}` | 字面脱字符，不是 Ctrl |

### 6. 接线检查（新增，2026-11-28）

**任何新增的全局状态、字段或函数，必须能回答「谁写入它」。**

这一项来自两次真实事故，两次都是「接线了但没接上」，**测试和编译器都没抓到**：

| 轮次 | 现象 | 发现方式 |
|---|---|---|
| Round 10 | 看门狗 `PANIC_ESC_MS` 声明了，但 Esc 分支只存时间戳，从没跟它比较过 | 编译器 `unused constant` 警告 |
| Round 13 | `hold_dirs` 声明了也读了，但**从没 insert**，长按永远启动不了 | 自己读 diff |

判据（逐条回答，答不上就是没接）：

- [ ] 新增的 `static` / 全局 `OnceLock`：谁 `set` 它？如果只有 `get`，说明没接线
- [ ] 新增的结构体字段：谁给它赋值？只读字段几乎总是遗漏
- [ ] 新增的函数：谁调用它？`dead_code` 警告就是没接线
- [ ] 新增的 channel：发送端和接收端**都要存在**，且类型一致

```bash
# 快速自查：某个标识符的出现次数与位置
# 只有声明 + 读取 = 危险
grep -n 'hold_dirs' kf-engine/src/main.rs
```

**纯逻辑单测再密也抓不到「没人调用它」——因为 bug 在集成层。**

### 7. 真实数据全量对撞

```bash
# 仓库版配置
cargo test --offline --test real_config
# 生产版配置（61KB，字段更多）
KF_TEST_CONFIG=D:/PortableApps/KeyFlux-compiled/data/config.json cargo test --offline --test real_config
```

### 8. 脚本改代码的锚点纪律（新增，2026-11-28）

**用脚本按 `#[test]` / `fn xxx` 定位插入点时，不能只匹配标记本身。**

这一项来自 Round 72–73 的三次同类事故，全部由 `clippy` 抓到，测试全绿：

```
error: empty line after doc comment
  --> src/selectedaction.rs:525
```

| 轮次 | 现象 | 后果 |
|---|---|---|
| R72 第一次 | 新测试插到 `/// 说明` 与 `#[test]` 之间 | 文档注释被割裂，clippy 拒绝构建 |
| R73 | 同上，又犯一次 | 同上 |
| R73 修复时 | 写脚本自动搬注释 | **搬错位置，还丢了两条注释**，只能手工重写 |

**判据：插入点必须是「下一个完整测试项」，而不是「下一个 `#[test]`」。**

测试项 = 连续的 `///` 行 + 可选属性（`#[test]` / `#[should_panic]`）+ `fn`。

脚本定位时要么先回退到注释块首行，要么直接手工用 `edit` 工具插入。

**脚本适合「全局替换」，不适合「在结构体里插一段」。**

**为什么 clippy 比测试更早发现：** `empty line after doc comment` 是 **rustdoc 的语义错误**，
不是格式问题 —— 被割裂的文档注释会挂到下一个 item 上，产生错误的文档。
`cargo test` 不跑 rustdoc，`cargo clippy` 跑。

**所以验收必须包含 clippy，不能只看 test。**

## 已知的「不能自动验证」清单

诚实记录，避免下一轮误判：

| 项 | 原因 |
|---|---|
| kf-engine 判定 vs AHK 实际行为 | KeyFlux 以管理员（`RunLevel: Highest`）运行，测试进程普通权限，注入按键不触发其热键（实测命令框 `visible=False`） |
| `SendInput` 的真实注入效果 | 同上；且真注入会打到用户当前焦点窗口 |
| IME 透传端到端 | `CONTRACTS.md:1002` 明写无法自动化 |

**这些必须由人手动验证。代码里已用「dry-run + 门禁」保护。**
