# 字符输入链路的三个断点

> Round 78 实测记录。**这不是推测，是逐条查证 + 实机验证的结果。**
>
> 实测现象：拦截模式下按 CapsLock 进模式后立刻退出；再按 a b c 完全无反应
> （无字符回显、无候选显示）。

## 断点 1：`singlePress` 被有意跳过 —— 会话永远开不起来

`binding.rs:105` 与 `:159` 两处都把 `singlePress` 标成 `SkipReason::SinglePress`：

```rust
if key == "singlePress" {
    plan.skipped.push(Skipped { reason: SkipReason::SinglePress });
    continue;
}
```

所以**引擎从不注册 `singlePress`**，`EnterCapslockAbbr` 也就从不执行。

### 这不是缺陷，是未实现

跳过是**显式**的、有专门的 `SkipReason` 枚举值，启动日志也会打印
`跳过 [CapsLock] singlePress : SinglePress`。作者知道这里没做。

### 生产配置里也没有它

遍历 16 个模式的 `keys`，**0 个 `typeID 9`**，`CapsLock` 模式也没有 `singlePress` 字段。

⚠️ 待确认：出厂配置不配 `singlePress`，是「用户自己加」还是「这一版就没这功能」。
AHK 侧 `EnterCapslockAbbr` 是 typeID 9 内置动作，配置里没有它就不可能被调用 ——
**说明这份配置在 AHK 版里也开不出缩写会话**。需要对照 AHK 版实机确认。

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
