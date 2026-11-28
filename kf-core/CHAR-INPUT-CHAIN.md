# 字符输入链路的三个断点

> Round 78 实测记录。**这不是推测，是逐条查证 + 实机验证的结果。**
>
> 实测现象：拦截模式下按 CapsLock 进模式后立刻退出；再按 a b c 完全无反应
> （无字符回显、无候选显示）。

## 断点 1：`singlePress` 的**单击判定**没实现（不是「跳过」）

### 🔴 先纠正一个我自己的错误

Round 78 我写过「生产配置里 0 个 `typeID 9`，CapsLock 也没有 `singlePress` 字段」。
**这是错的。** 我当时只查了 `km.get("keys")`，而真实字段名是 `hotkeys`。

实际：**全配置 7 处 `typeID 9`**，其中：

| 路径 | actionValueID |
|---|---|
| `keymaps[0]/hotkeys/singlePress[0]` | 6 = `EnterCapslockAbbr` |
| `keymaps[5]/hotkeys/*/[0]` | 8 |
| `keymaps[12]/hotkeys/!'[0]` | 2 |
| `keymaps[12]/hotkeys/!+'[0]` | 1 |
| `keymaps[12]/hotkeys/#+F23[0]` | 7 |
| `keymaps[13]/hotkeys/ex[0]` | 3 |
| `keymaps[13]/hotkeys/se[0]` | 4 |

`keymaps[0]` 就是 `CapsLock` 模式。**缩写功能是配置里真实存在的功能。**

### `binding.rs` 跳过它是对的

`binding.rs:105` / `:159` 把 `singlePress` 标成 `SkipReason::SinglePress` 并 `continue`。

**这不是缺陷。** 因为 `singlePress` **本来就不是一个热键** —— 它是引导键的单击语义。
AHK 的注册路径（`KeymapManager.ahk:292`）根本不建热键，而是塞进 `SinglePressAction` 列表：

```ahk
if hotkeyName = "singlePress" {
  this.SinglePressAction.Add(conditionType, winTitle, wrapper.Bind("singlePress"))
  return          ; 不建 _Hotkey
}
```

所以「跳过注册」与 AHK 一致。真正缺的是**执行侧**。

### 真正缺的是单击判定

`KeymapManager.ahk:335-343`（非鼠标引导键）：

```ahk
Wait(startTick) {
  KeyWait(this.WaitKey)                                    ; 等引导键松开
  if (A_PriorKey = this.WaitKey && (A_TickCount - startTick < 450)) {
    this.SinglePressAction.Run()
  }
}
```

三个条件缺一不可：

| 条件 | 含义 |
|---|---|
| `KeyWait(WaitKey)` | 引导键已松开 |
| `A_PriorKey = WaitKey` | 从按下到松开之间**没按过别的键** |
| `A_TickCount - startTick < 450` | 450ms 内 |

Rust 侧 `ModeRegistry` 已有 `StackChange::Exited { single_press, .. }` 字段 ——
**字段存在，但没有代码给它赋值**。这就是缺口。

### 鼠标引导键的额外条件

`:344-370` 对鼠标按钮另有判定：移动超过 10px 就不算单击（兼容鼠标手势软件），
而是把按键补发给系统。

## 结论修正

| 环节 | 状态 |
|---|---|
| `vk → char` | ✅ 已实现 |
| 字符推进 `SESSION_CHAR` | ✅ 已接线 |
| `singlePress` 注册 | ✅ **正确跳过**（它不是热键） |
| **单击判定（450ms + 无中间按键）** | ❌ **未实现** |
| `EnterCapslockAbbr` 执行 | ⚠️ `sysaction.rs` 有，`winexec.rs` 有写入端，但没人触发 |

**下一步是实现单击判定**，判据就是上面三条 + 鼠标的 10px。
不需要再问用户 —— 缩写功能确认在用，配置里确实有，AHK 行为已从源码读清。

## 断点 2：`SESSION_CHAR` 没有发送端

| 位置 | 用途 |
|---|---|
| `main.rs:59` | 声明 `static SESSION_CHAR: OnceLock<Sender<char>>` |
| `main.rs:1024` | `SESSION_CHAR.set(stx)` |
| `main.rs:1251` | `srx.try_recv()` |

全 crate 搜 `.send()` —— **零处**。接收端在等一个永远不会来的消息。

Round 78 已补：主循环 `rx` 事件处理处把 `vk` 转字符后 `tx.send(ch)`。

## 断点 3：没有 `vk → char` 转换

低级键盘钩子只给虚拟键码。而 `echo_char(mode, ch: char)` 要字符。

手写「A-Z → a-z」的表看起来能用，实际全错：

| 输入 | 手写表 | 真实字符 |
|---|---|---|
| `Shift+1` | `'1'` | `'!'` |
| `Shift+;` | `';'` | `':'` |
| 中文输入法 | `'a'` | 组合中，不该产生字符 |

Round 78 已补：`kf-engine/src/keychar.rs`，用 `ToUnicodeEx` 查**当前键盘布局 + 修饰键状态**。

### 两个必须处理的返回值

| 返回值 | 含义 | 处理 |
|---|---|---|
| `< 0` | 死键（`^` / `´` 等待组合） | 返回 `None`，不投递 |
| `0` | 不产生字符（控制键、功能键） | 返回 `None` |

把负数当字符用会产生垃圾，并污染死键缓冲影响下一次转换。

## 现在的状态

| 环节 | 状态 |
|---|---|
| `vk → char` | ✅ 已实现，4 个测试通过 |
| 字符推进 `SESSION_CHAR` | ✅ 已接线 |
| 会话开启（`singlePress`） | ❌ **未实现**，`binding.rs` 有意跳过 |

**前两环修好了，但第三环不修，整条链路仍然不通** —— 会话开不起来，就没有接收方。

## 下一步的判据

实现 `singlePress` 之前必须先确认：

1. AHK 版在同样的出厂配置下，CapsLock 能否开出命令框？
2. 如果能，靠什么触发？（配置里没有 typeID 9，那必然是别的路径）
3. 如果不能，那 `singlePress` 是**两边都没有**的功能，不是重构遗漏。

**在第 1、2 条查清之前，不要动手实现 `singlePress`** —— 可能实现一个本来就不存在的行为。
