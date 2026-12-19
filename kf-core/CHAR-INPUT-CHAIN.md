# 字符回显：整条链路已实测通过

> 历史实测记录（Round 85，AHK 时代）：部分旧路径/实现名已随 AHK 退役失效，结论供排查参考。

> Round 85 实测。**这是验证记录，不是推测。**

## 结论

引擎 → 命令框的字符回显**完全可用**：

```
输入 a 后  缓冲=[a]
输入 b 后  缓冲=[ab]
```

## 完整链路（每一环都实测过）

| 环节 | 证据 |
|---|---|
| 钩子推 vk | `[dbg] vk=0x41 -> 'a' 送入会话` |
| 主循环消费 | `[dbg] 消费到字符 'a'  active=true` |
| echo 判定 | `[dbg] echo: msg=0x102 wparam=97` |
| 投递 | `[dbg] echo 已投递`（`PostMessage` 返回 Ok） |
| 命令框收到 | 文本缓冲 `[a]` → `[ab]` |

`0x102` = `WM_CHAR`，`wparam=97` = `'a'`。

## 🔴 我在这里错了三次，每次都是查错地方

### 错误 1：以为 `EnterCapslockAbbr` 没有调 `show()`

消费端（`main.rs:1259-1283`）**早就写好了** `begin` / IME 守卫 / `show()`。
我没读就下了结论。

### 错误 2：以为 `FindWindowW` 返回 0 = 窗口不存在

实际是**我传错了参数**。用 `EnumWindows` 按 PID 枚举后看到：

```
该进程的窗口数: 2
  4456482 class=[MyKeymap_Command_Input] visible=False
  3342402 class=[IME] visible=False
```

**窗口一直都在。**

### 错误 3：以为文本没写进去（用 `GetWindowTextW` 读）

`GetWindowTextW` 读的是**窗口标题**，而标题恒为 `" "`（`wndproc.rs:14` 明确说明「文本只写」）。

真正的文本缓冲要走 `WM_GETTEXT`（0x000D），那是 Rust 版**有意扩展**的读回通道
（`wndproc.rs:9-11`）。改用它之后立刻读到 `[a]` / `[ab]`。

## 验证脚本的正确写法

```powershell
# 找窗口：必须按 PID 枚举，不能只靠 FindWindowW
EnumWindows((h,p) => { GetWindowThreadProcessId(h, out pid); ... })

# 读文本：必须用 WM_GETTEXT，不能用 GetWindowTextW
SendMessageW(hwnd, 0x000D, (IntPtr)512, sb)
```

## 命令框的窗口生命周期

| 阶段 | visible |
|---|---|
| 启动后 | `False`（`SW_HIDE` 创建） |
| `show()` 后 | `True` |

窗口**创建即存在**（`single_instance.rs:33` 的注释「注册即存在」是对的），
只是初始隐藏。`FindWindowW` 能命中隐藏窗口。

## 尚未验证

| 项 | 状态 |
|---|---|
| 缩写命中后执行命令 | 未测（需要输入完整缩写如 `cw`） |
| 候选列表显示 | 未测（需要输入前缀触发） |
| IME 中文输入 | 未测 |
| 真实用户手感（窗口位置、动画） | 未测（只有像素/缓冲级证据） |
