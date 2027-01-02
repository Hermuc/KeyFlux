# 浅色背板与卡片令牌自洽收敛方案

日期：2027-01-02
状态：已实施（2027-01-02 经沙箱浅深往返切换验证并部署）
前置实现：浅色脏灰修复已部署（`kf-win::set_window_dark_mode` 接通 DWM 属性 20；浅色色板改实色 `#eef0f4` + 卡片 8% 细边）

## 1. 目标与非目标

**目标**
1. 窗口背板声明与实际绘制一致：浅色走原生不透明实色（`Opaque`），深色保留 Mica；消除「声明 Mica 又用 100% 不透明实色盖死」和切换时 `Opaque` → `MicaBackdrop` 双跳。
2. 浅/深色差异收拢进 `Palette` 数据表，渲染辅助函数只读字段、不散落 `if is_dark()` 分支。
3. 分组卡片描边只有一个数据源头，消除 4.5% / 8% / 无框三套写法并存。
4. 全程零 `unsafe`（保持 `kf-win` 与 `config-ui-gpui` 的 `unsafe_code = "forbid"`）。

**非目标**
- 不改变 `theme::sync` 位于 `render()` 中按脏标记轮询的结构（稳态仅两次原子读，GPUI 系统外观变化会触发重绘，属框架通行用法）。
- 不调整文字颜色与对比度色值（`ink`/`ink_soft`/`muted` 不动）。
- 不改配置格式、`config.json`、`ui-prefs.json` 内容语义，不做 git 提交之外的自动迁移。

## 2. 撤回与更正（证据复核）

上一轮口头方案称「`keymap.rs:82` 与 `settings.rs:132` 两处手搓卡片无边框、与 `widgets::card()` 不一致」。重新核对源码后**撤回该描述**：

- `config-ui-gpui/src/pages/keymap.rs:80-85` `board_frame()` 实际已有 `.border_1().border_color(theme::line())`（8%）与 `.rounded(px(14.0))`。
- `config-ui-gpui/src/pages/settings.rs:128-136` 分组容器实际已有 `.border_1().border_color(theme::line_soft())`（4.5%）与 `.rounded(px(10.0))`。

真实问题是**参数分散**（`card()` 浅 8% / `settings.rs` 4.5% / `board_frame()` 圆角 14 配 8%），因此本方案把收敛点定义为「共用同一描边数据令牌」，不把这两处当成「漏加边框」补框。

## 3. 源码与实测依据

1. **GPUI 在 `Opaque` 背板下改变清屏色与文字抗锯齿**
   - `gpui_renderer_d3d11-0.3.0/src/directx_renderer.rs:426`：`Opaque` 清屏为 `[1.0, 1.0, 1.0, 1.0]`（白底不透明），非 `Opaque` 为 `[0,0,0,0]`。
   - `gpui-0.3.0/src/window.rs:5752`（`should_use_subpixel_rendering`）：`background_appearance() != WindowBackgroundAppearance::Opaque` 时直接关闭子像素文本渲染（回退灰阶 AA）。
   - 推论：浅色改 `Opaque` 后，根层 `#settings-root`（`.size_full()` + 不透明 `veil()`）每帧完全盖住白色清屏，不会漏白；同时 12~13px 小字开启子像素抗锯齿（ClearType），笔画更锐利。这是浅色用不透明实色自带的免费收益。
2. **从 Mica 切回 Opaque 时 GPUI 不会复位 `DWMWA_SYSTEMBACKDROP_TYPE`**
   - `gpui_platform_windows-0.3.0/src/window.rs:936-958`：`set_background_appearance` 在 `Opaque` 分支只调 `SetWindowCompositionAttribute`（accent state=0），不发 `DWMWA_SYSTEMBACKDROP_TYPE`（属性 38）；上一状态若是 `MicaBackdrop`，属性 38 会停留在 `2`。
   - `winsafe 0.0.29` 已具备安全封装 `HWND::DwmSetWindowAttribute(DwmAttr)` 及 `co::DWMSBT` 常量 `co::DWMSBT::NONE = 1`、`co::DWMSBT::MAINWINDOW = 2`（`src/dwm/enums.rs`、`src/dwm/handles/hwnd.rs`、`src/dwm/co/consts.rs`）。因此切浅色时应显式写 `DWMSBT_NONE`，彻底关闭系统背板合成。
3. **硬编码分散**
   `main.rs`（初始 `options.window_background = MicaBackdrop`）、`theme.rs` 的 `apply_window_chrome`（`Opaque` 后 `MicaBackdrop`）目前各自硬编码背板，与 `DARK_MODE` 状态可能不一致（尤其浅色首帧）。

## 4. 方案设计

### 4.1 `kf-win`：单次句柄查找原子提交窗口深浅色与背板（干净切换，不留旧导出）

`kf-win` 是 `publish = false` 的内部 crate，经全仓检索 `set_window_dark_mode` 唯一生产调用点为 `config-ui-gpui/src/theme.rs`。因此直接替换、不保留别名或双入口。

在 `kf-win/src/window.rs` 删除 `set_window_dark_mode`，新增：

```rust
/// 一次性设置窗口 DWM 深浅色标记与系统背板类型（mica=true 写 MAINWINDOW，false 写 NONE）。
/// 无效或不存在句柄返回 false；两项属性任一写入失败返回 false。
pub fn apply_window_chrome(hwnd: isize, dark: bool, mica: bool) -> bool {
    let Some(h) = winhost::to_winsafe_raw(hwnd) else {
        return false;
    };
    let dark_ok = h
        .DwmSetWindowAttribute(w::DwmAttr::UseImmersiveDarkMode(dark))
        .is_ok();
    let bt = if mica { co::DWMSBT::MAINWINDOW } else { co::DWMSBT::NONE };
    let backdrop_ok = h
        .DwmSetWindowAttribute(w::DwmAttr::SystemBackdropType(bt))
        .is_ok();
    dark_ok && backdrop_ok
}
```

- 导出：`kf-win/src/lib.rs` 将 `set_window_dark_mode` 替换为 `apply_window_chrome`。
- 单测：更新原断言为 `assert!(!apply_window_chrome(0, false, false))` 与 `assert!(!apply_window_chrome(1, true, true))`（0 与 1 均非顶层窗口句柄，确定性走 `to_winsafe_raw` 返回 `None` 分支，无 UI 依赖、无网络依赖）。

### 4.2 `Palette` 收敛浅/深色分支（纯数据字段，函数去分支）

`config-ui-gpui/src/theme.rs` 的 `Palette` 新增 6 个字段，`light()` 与 `dark()` 各自填值：

| 字段 | 类型 | `light()` 取值 | `dark()` 取值 | 消费位置 |
|---|---|---|---|---|
| `window_veil` | `Hsla` | `window`（实色 `#eef0f4`） | 复用 `p.window` 现写法 `0x111214` alpha 0.88 | `veil()` 根遮罩 |
| `root_bg` | `Hsla` | `window`（实色 `#eef0f4`） | `window.opacity(0.0)` | `theme.colors.background`（浅色 `input_background()` 同时取它） |
| `title_bar_bg` | `Hsla` | `window`（实色，消除渐变） | `window.opacity(0.0)`（保持深色原透明） | `theme.colors.title_bar` |
| `card_border` | `Option<Hsla>` | `Some(line)`（8%） | `None` | `widgets::card()` 与两处收敛卡 |
| `control_border` | `Hsla` | `line_strong`（12%） | `line.opacity(0.0)`（与现行深色按钮一致） | `raised_border()` |
| `input_border` | `Hsla` | `line_strong`（12%） | `control`（保持深色输入框原底色计算） | `theme.colors.input` |

实现约束：
- 为保持深色逐像素不变，`card_border` 在深色为 `None`；`card()` 读取 `theme::card_border_color()`（返回 `Option<Hsla>`）：
  ```rust
  pub fn card() -> Div {
      let card = div().bg(theme::card_bg()).rounded(px(10.0));
      match theme::card_border_color() {
          Some(border) => card.border_1().border_color(border),
          None => card,
      }
  }
  ```
  这样 `widgets::card` 深色连 1px 透明边都不加，几何布局零漂移。
- `veil()` 改 `palette().window_veil`；`raised_border()` 改返回 `palette().control_border`；`apply_kit_theme` 中 `background` / `title_bar` / `input` 三处 `if is_dark()` 删除，改 `p.root_bg` / `p.title_bar_bg` / `p.input_border`。

### 4.3 背板外观单一真源与首帧一致

`theme.rs` 新增公开只读函数：

```rust
/// 窗口背板材质：浅色用实色不透明，深色用 Mica。首帧创建与运行时切换共用同一入口。
pub fn backdrop_appearance() -> WindowBackgroundAppearance {
    if is_dark() {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    }
}
```

1. `main.rs`：`options.window_background = theme::backdrop_appearance();`（替换硬编码 `MicaBackdrop`；`theme::install` 已在 `open_window` 前按持久化偏好设置 `DARK_MODE`，首帧即匹配，无浅色闪深色 Mica）。
2. `theme::apply_window_chrome(window, dark)`（`#[cfg(windows)]`）改为：
   - 取 `hwnd`（现有 `window.window_handle()` 逻辑不动）；
   - `applied = kf_win::apply_window_chrome(hwnd, dark, dark)`（浅色 `mica=false` → 写 `DWMSBT_NONE`；深色 `mica=true` → 写 `MAINWINDOW`；深浅色与背板参数同源同布尔，避免传成两种不一致状态）；
   - `window.set_background_appearance(theme::backdrop_appearance())`（仅一次：更新 GPUI 内部 `background_appearance` Cell，供本帧渲染与后续文字渲染使用）；
   - 返回 `applied`（DWM 两项写入都成功才 `mark_chrome`，失败留给下帧 `sync` 重试）。
   `#[cfg(not(windows))]` 分支同样改为 `window.set_background_appearance(backdrop_appearance())` 并返回 `true`。
3. 删除原有 `window.set_background_appearance(Opaque)` 紧接 `MicaBackdrop` 的双跳刷新逻辑。

### 4.4 卡片描边收敛

- `widgets::card()`：按 4.2 读 `card_border`，替换原有散写 `rounded(10)`。
- `settings.rs:128` 列表分组卡容器：把 `.bg(theme::card_bg()).border_1().border_color(theme::line_soft()).rounded(px(10.0))` 四行替换为基于 `widgets::card()` 的外壳（保留 `.w_full().flex().flex_col().overflow_hidden()` 与后续子元素不变）。深色下由 4.5% 细线变为无框实色台阶，属 0.5% 白亮度的可忽略微调，在交付报告中注明。
- `keymap.rs::board_frame()`：保留 `.rounded(px(14.0)).p(px(14.0))`（大键位外框配 8~10px 键帽圆角的尺度层级合理），只让底色与描边复用卡片语义：
  - 用 `widgets::card().w_full().min_w(px(0.0)).p(px(14.0)).rounded(px(14.0))`（后写的 `.rounded(14)` 覆盖 `card()` 默认 10），删除手写 `.bg(theme::card_bg()).border_1().border_color(theme::line())`。深色键位外框由 8% 细线变为卡片同款无框实色，与页面其它卡片完全一致。
  - 其他自绘卡片（如 `settings.rs` 选项卡子块）后续若改，统一走 `widgets::card()`，不新增第四套色。

### 4.5 错误模型、性能与回滚

- **错误模型**：`hwnd` 为 0 或已销毁 → `to_winsafe_raw` 返回 `None` → 不 panic、返回 `false`，不写 `mark_chrome`，下次 `sync` 重试；DWM 返回非成功 HRESULT → 同上返回 `false` 并在 `theme.rs` 保留现有 `log_warn` 诊断日志（补记背板写入失败原因合并为一条日志，避免每帧刷两条告警）。
- **性能**：稳态渲染每帧只做 `APPLIED_CHROME` 与 `APPLIED_APPEARANCE` 两次原子读；仅在主题或系统外观切换时做一次顶层窗口反查与两次 DWM 写。浅色 `Opaque` 相比 `Mica` 省去整个 DWM 背板模糊合成，GPU 合成成本更低。
- **回滚**：无持久化数据变更，回滚到实施前提交并重跑 `deploy_panel.ps1` 即完全恢复。

## 5. 备选方案与否决理由

| 备选 | 结论 | 理由 |
|---|---|---|
| 浅色保留 Mica，根遮罩 alpha 提高到 0.92~0.96 | reject | 仍依赖 `DWMWA_USE_IMMERSIVE_DARK_MODE` 和壁纸底色，浅色观感随壁纸轻微漂移；背板声明与实际不透明绘制依旧不一致 |
| 深浅色全部改 `Opaque` 纯色 | reject（本次不做） | 深色现有 `#111214@0.88` 近实色叠 Mica 的暗色质感已获认可，改 `Opaque` 属于额外视觉变动 |
| 保留 `set_window_dark_mode` 另加 `set_window_system_backdrop` | reject | 同一窗口材质拆成两次公开调用、两次全桌面句柄枚举，增加不一致窗口期与调用负担；内部 crate 直接合一更干净 |

## 6. ADR-lite（决策记录）

- **决策**：浅色背板声明与绘制统一为 `WindowBackgroundAppearance::Opaque`，并通过 DWM 显式写 `DWMSBT_NONE`。
- **上下文**：浅色内容层已 100% 不透明，继续保留 Mica 既浪费合成开销又制造声明不一致。
- **结果**：浅色底色完全不受壁纸影响、文字开启子像素抗锯齿更锐利、切换背板从 3 次系统调用收敛为 1 组 DWM 属性写 + 1 次 GPUI 状态设置；代价是浅色不再透壁纸色（符合用户对干净浅色的明确诉求）。

## 7. 验证计划

1. `kf-win`：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（含 0/1 无效句柄单测）。
2. `config-ui-gpui`：`tools/cargo-gates.ps1 -Project config-ui-gpui -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1`。
3. `devtools`：`check-docs`。
4. 隔离沙箱实测（`D:\Temp\` 下独立拷贝 `settings.exe` 与 `ui-prefs.json`，不碰生产配置）：
   - 持久化浅色启动：`DwmGetWindowAttribute` 核验属性 20 = 0、属性 38（`DWMWA_SYSTEMBACKDROP_TYPE`）= 1（`DWMSBT_NONE`）；像素采样标题栏与内容背景均为精确 `#eef0f4`，卡片 `#ffffff`，描边一致。
   - 选项页动态切换 浅色 → 深色 → 浅色：每次切换后核验属性 20/38 值（深色为 1 / 2，浅色回到 0 / 1）与 `DwmGet` 跟随的渲染结果，无残影/黑闪/卡死，验证 `mark_chrome` 判脏逻辑在 Mica ↔ Opaque 往返下稳定。
   - 截图核对页面：选中动作、键位映射板（`board_frame` 改后观感）、选项（分组卡改后描边）、插件市场弹窗。
5. `tools/deploy_panel.ps1` 部署生产并核对生产 exe 与 `bin/ui` 暂存哈希一致。
