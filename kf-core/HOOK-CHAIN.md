# 低级钩子链实测结论（阶段 3→4 的决策依据）

> 历史文档（2026-11-28，AHK 时代）：钩子链顺序等实测结论仍可参考，但文中 AHK 相关描述与路径已随 AHK 退役失效。

> 全部结论来自 2026-11-28 的实测，不是推测。探针脚本逻辑记录在本文末尾。

## 1. 钩子链顺序：后装先进

同一进程装两个 `WH_KEYBOARD_LL`，后装的先收到：

```
hookA = 43518835   (先装)
hookB = 4129361    (后装)
注入 F9 → 收到顺序 ['B', 'A']
```

这符合 Windows 文档「hooks are called in the reverse order they were installed」，
但我们**实测确认了**，因为整个阶段 4 的可行性都建立在这条上。

## 2. 吞键会截断链：后装的不放行，先装的完全收不到

```
B 对 F9 返回 1（吞掉）
注入 F9 → 收到顺序 ['B']    ← A 一次都没收到
```

**这是最关键的一条。** 它意味着两个拦截型钩子**不可能共存**：

| 情形 | 结果 |
|---|---|
| Rust 后装且拦截 | AHK 收不到任何键 → AHK 的热键全部失效 |
| AHK 后装且拦截 | Rust 收不到任何键 → Rust 完全没接管 |

**不存在「两个都工作」的中间态。** 阶段 4 必须是**硬切换**，不能平滑过渡。

## 3. KeyFlux 确实吞键（不是旁听）

`D:\PortableApps\KeyFlux-compiled\bin\KeyFlux.ahk`:

| 行 | 内容 | 含义 |
|---|---|---|
| `:3` | `#UseHook true` | 强制热键走键盘钩子，而不是 `RegisterHotKey` |
| `:39` | `SendMode "Event"` | 注释写明「执行 SendInput 期间会短暂卸载 Hook，这时候松开引导键会丢失 up 事件」 |
| `:145` | `km5 := KeymapManager.NewKeymap("*CapsLock", ...)` | CapsLock 是引导键 |

`:39` 的注释是**决定性证据**：它说明 KeyFlux 作者已经踩过「钩子被卸载导致丢 up 事件」的坑。
这条注释也解释了为什么 Rust 版必须**自己**处理回环（Rust 的 `SendInput` 不卸载钩子）。

## 4. 跨进程验证不可行（环境限制）

尝试让 KeyFlux 运行时观察 Rust 能否收到 CapsLock，**结论无效**：

```
KeyFlux 以 RunLevel=Highest（管理员）运行
测试进程普通权限
→ 注入的按键受 UIPI 阻挡，可能根本到不了 KeyFlux 的钩子
→ 「Rust 收到了 CapsLock」既可能是「AHK 放行」也可能是「AHK 没收到」
```

旁证：注入 CapsLock 后 `engine_error.log` 大小不变（40682 → 40682），CapsLock 状态不变。
无法区分「被吞」与「没到」。

**所以：可靠证据只有同进程双钩子测试（第 1、2 条）。**

## 5. 对阶段 4 的直接约束

```
┌─────────────────────────────────────────────────┐
│ 不能并行：两个拦截钩子必有一个是死的            │
│                                                 │
│ 切换必须是原子的：                              │
│   1. 停 KeyFlux（释放 AHK 的钩子）              │
│   2. 起 kf-engine --intercept                   │
│   中间的空窗期用户键盘无热键（但键盘本身正常）  │
└─────────────────────────────────────────────────┘
```

**空窗期影响评估**：热键失效，但打字/鼠标/系统快捷键全部正常。
因为钩子只拦截**命中的**键，未命中的一直放行。

### 回滚点

| 步骤 | 回滚方式 |
|---|---|
| 停 KeyFlux 后 kf-engine 起不来 | 重启 KeyFlux 计划任务 |
| kf-engine 跑起来但行为不对 | 杀掉 kf-engine，重启 KeyFlux |
| kf-engine 吞键错误导致键盘失灵 | 按住 Esc 2 秒（`PANIC_ESC_MS`，`main.rs:80`） |

## 6. 还需要人工验证的项

| 项 | 为什么不能自动验证 |
|---|---|
| 真实按键是否被吞 | 需要管理员权限的观测进程，且会干扰用户当前输入 |
| 移动/滚动的实际像素与格数 | 同上，且需要屏幕坐标采样 |
| 与 KeyFlux 并存的真实竞争 | UIPI 阻挡，见第 4 条 |

**这些在阶段 4 正式切换时由人工确认。代码侧已有 dry-run 与门禁保护。**

---

## 探针复现要点

Python `ctypes` 调 `SetWindowsHookExW` 时，**必须显式声明 `restype`**：

```python
user32.SetWindowsHookExW.argtypes = [c_int, HOOKPROC, c_void_p, DWORD]
user32.SetWindowsHookExW.restype = c_void_p      # ← 缺这行句柄被截断成 0
```

第一次探针就是因为没声明 `restype`，`hook` 返回 0，误以为装钩子失败。
**这和本仓库已知的「64 位下句柄/指针必须显式声明类型」是同一类坑。**
