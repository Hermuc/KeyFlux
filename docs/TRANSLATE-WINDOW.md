# 翻译结果窗口（translatewin）模块说明

日期：2026-12-04
代码：`kf-engine/src/translatewin/`（共享卡片主题「素笺 · Sujian」在 `kf-engine/src/theme.rs`）

## 1. 设计目标

- 观感对齐 Pot：无边框圆角、卡片分区、图标按钮、蓝色主按钮、深/浅双主题。
- 模块化：配色、布局、状态、绘制、窗口生命周期各自独立。
- 低耦合：窗口不直接依赖翻译实现，重译通过回调注入。
- 可测试：布局与命中测试是纯函数，不依赖 GDI。

## 2. 模块划分

| 文件 | 职责 | 依赖 |
|---|---|---|
| `../theme.rs`（素笺 · Sujian 共享卡片主题） | `Theme` 配色令牌、`LIGHT`/`DARK`、`system_prefers_dark()`（读注册表）、卡片原语 `card_rect_px`（与 Tip 窗、菜单、QuickSwitch 浮层共用） | windows Registry |
| `layout.rs` | `Rects` 布局矩形、`hit_test()`、`max_scroll()`（纯函数 + 单测） | 仅 RECT |
| `model.rs` | 单窗口状态 `Ui`、`Retranslate` 回调类型 | std |
| `paint.rs` | GDI 绘制：背景/卡片/文本/图标/滚动条 | theme、layout、model |
| `mod.rs` | 窗口类、消息循环、事件分发、`show_result()` | 以上 + winexec（剪贴板） |

## 3. 关键设计

### 3.1 每窗口一份状态

`show_result` 创建 `Box<Ui>`，指针写入 `GWLP_USERDATA`；`WM_DESTROY` 时 `Box::from_raw` 回收。
不再使用全局单例——**多个翻译窗口可同时存在且互不干扰**。

### 3.2 重译回调（低耦合）

```rust
pub type Retranslate = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;
```

`actionhost` 把 `translatehost::translate_blocking` 包成闭包传入；窗口不 import 任何翻译实现。
后台线程完成后 `PostMessage(WM_RETRANSLATED)`，窗口线程更新 `Ui.translated` 并重绘。

### 3.3 滚动

`Ui.scroll` 保存偏移；`paint` 用 `DrawTextW(DT_CALCRECT)` 量出文本高度，
`IntersectClipRect` 裁剪译文区，右侧绘制细滚动条；`WM_MOUSEWHEEL` 调整偏移。

### 3.4 复制反馈

点击复制后设置 `copied_until = now + 900ms`，按钮文字变「已复制」；
`SetTimer` 200ms 后重绘恢复。

### 3.5 主题

默认 `system_prefers_dark()`（HKCU...PersonalizeAppsUseLightTheme），
右上角月亮/太阳按钮即时切换当前窗口。

## 4. 交互清单

| 区域 | 动作 |
|---|---|
| 📌 | 切换置顶 |
| 🌙/☀ | 切换深/浅 |
| ✕ / Esc | 关闭 |
| 原文卡 ⧉ | 复制原文 |
| 蓝色按钮 | 有回调时「重新翻译」，否则「复制译文」 |
| 译文卡 ⧉ | 复制译文 |
| 滚轮 | 滚动长译文 |

## 5. 扩展点

- 加按钮：在 `layout::Rects` 加矩形 → `hit_test` 加分支 → `paint` 绘制 → `wndproc` 处理。
- 换配色：只改「素笺 · Sujian」共享主题 `crate::theme`（`kf-engine/src/theme.rs`）的 `LIGHT`/`DARK`；Tip 窗、选中动作菜单与 QuickSwitch 浮层同步跟随。
- 换布局：只改 `layout::rects()`，绘制与命中自动跟随。
