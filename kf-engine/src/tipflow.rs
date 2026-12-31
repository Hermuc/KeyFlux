//! 提示窗（tip window）的显示与自检入口。
//!
//! 从 `main.rs` 拆出（P1 模块化，2026-12-01）。这三个函数是一组：
//! `show_tip` 是唯一真正调渲染器的入口，`hide_tip` 收尾，
//! `run_tip_test_with_theme` 是 `--tip-test` 的验收入口。
//!
//! 2026-12-13 删除了 `fallback_tip`（命令框收不下候选时把它画在提示窗里）。
//! 判据是实测：日志里「命令框未运行」0 次、「命令框忙（推送超时）」21 次 ——
//! 兜底从未救过急，只把 10ms 的超时变成了一个额外弹出的小窗。
//!
//! 为什么放在一起：它们的 `TipState` / `WinTipRenderer` 生命周期由调用方持有，
//! 拆散到不同模块会让「谁负责创建、谁负责隐藏」变得难以追踪。

use std::time::Instant;

use crate::tipwin;
use crate::win_impl;
/// `--tip-test` 的默认演示文本（3 行候选）。
pub(crate) const TIP_TEST_DEFAULT_TEXT: &str = "cw  中文输入\nmd  新建文档\nbili  打开B站";

/// `--tip-test` 子命令：显示提示窗若干毫秒后退出。
///
/// `text` 为 `None` 时显示 [`TIP_TEST_DEFAULT_TEXT`]；`--text` 可传任意文案，
/// 用来验收长单行（如「程序在后台运行，请从托盘打开」）不被裁字。
///
/// # 为什么需要它
///
/// 提示窗是纯视觉组件。单元测试能验证状态机与几何计算（`kf_core::inputtip`
/// 的 36 个测试），但**验证不了「字有没有真的画出来」**。
/// 第一版实现漏了 `DrawTextW`，编译通过、测试全绿、窗口是空的。
/// 有了这个子命令才能用截图确认。
/// `force_dark` 为 `None` 时跟随系统主题。
///
/// # 为什么要能强制
///
/// 卡片配色分深浅两套，而一台机器的系统主题只有一个。要验收「浅色卡片」
/// 不必去改系统设置（那会影响用户正在用的桌面），在这里强制即可。
pub(crate) fn run_tip_test_with_theme(
    hold_ms: u64,
    force_dark: Option<bool>,
    text: Option<&str>,
) -> i32 {
    let mut state = kf_core::inputtip::TipState::new();
    let mut renderer = tipwin::WinTipRenderer::with_defaults().with_theme(force_dark);

    let demo = text.unwrap_or(TIP_TEST_DEFAULT_TEXT);
    println!("提示窗测试：在鼠标旁显示文本，持续 {hold_ms}ms");
    show_tip(&mut state, &mut renderer, demo);

    // 让消息泵转起来 —— 不泵消息就不会收到 WM_PAINT，窗口是白的。
    let deadline = Instant::now() + std::time::Duration::from_millis(hold_ms);
    while Instant::now() < deadline {
        win_impl::pump_once();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    hide_tip(&mut state, &mut renderer);
    println!("提示窗测试结束");
    0
}

/// 在鼠标旁显示提示文本。
///
/// # 为什么需要它而不是直接调 `tip.show()`
///
/// `TipState::show` 需要**鼠标位置与屏幕尺寸**，而那两个值只有引擎知道
/// （`GetCursorPos` / `GetSystemMetrics`）。把这个样板收在一处，调用点只看意图。
///
/// # 🔴 失败不打断调用方
///
/// 提示窗是**辅助显示**：建不出来、位置算错，都不该让命令框会话失败。
/// 这与 AHK 的 `try ... catch as e { _log(...) }` 一致（`FuzzyStrategy.ahk:313-316`）。
///
/// # 为什么不再有 `addition` 参数
///
/// 它原先由调用方决定「替换还是追加」，但 `fallback_tip` 删除后**三处调用全都传
/// `false`**。留着这个参数只会让读代码的人以为「还有地方会追加」——
/// 「看起来可配置、实际只有一个取值」的参数是下一个人的坑。要恢复追加语义时再加回来。
pub(crate) fn show_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
    text: &str,
) {
    let mouse = tipwin::mouse_pos();
    let screen = tipwin::screen_size();
    match state.show(text, false, mouse, screen) {
        Ok(action) => kf_core::inputtip::apply(renderer, &action, state.text()),
        Err(e) => println!("  ! 提示窗未显示: {e:?}"),
    }
}

/// 收起提示窗（幂等）。
pub(crate) fn hide_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
) {
    let action = state.hide();
    kf_core::inputtip::apply(renderer, &action, "");
}
