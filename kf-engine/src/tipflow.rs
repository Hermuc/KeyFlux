//! 提示窗（tip window）的显示、降级与自检入口。
//!
//! 从 `main.rs` 拆出（P1 模块化，2026-12-01）。这四个函数是一组：
//! `show_tip` 是唯一真正调渲染器的入口，`fallback_tip` 在命令框失败时
//! 降级为纯文本，`hide_tip` 收尾，`run_tip_test` 是 `--tip-test` 的验收入口。
//!
//! 为什么放在一起：它们的 `TipState` / `WinTipRenderer` 生命周期由调用方持有，
//! 拆散到不同模块会让「谁负责创建、谁负责隐藏」变得难以追踪。

use std::time::Instant;

use crate::tipwin;
use crate::win_impl;
/// `--tip-test` 子命令：显示提示窗若干毫秒后退出。
///
/// # 为什么需要它
///
/// 提示窗是纯视觉组件。单元测试能验证状态机与几何计算（`kf_core::inputtip`
/// 的 36 个测试），但**验证不了「字有没有真的画出来」**。
///
/// 第一版实现漏了 `DrawTextW`，编译通过、测试全绿、窗口是空的。
/// 有了这个子命令才能用截图确认。
pub(crate) fn run_tip_test(hold_ms: u64) -> i32 {
    let mut state = kf_core::inputtip::TipState::new();
    let mut renderer = tipwin::WinTipRenderer::with_defaults();

    println!("提示窗测试：在鼠标旁显示 3 行文本，持续 {hold_ms}ms");
    show_tip(
        &mut state,
        &mut renderer,
        "cw  中文输入\nmd  新建文档\nbili  打开B站",
        false,
    );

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
pub(crate) fn show_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
    text: &str,
    addition: bool,
) {
    let mouse = tipwin::mouse_pos();
    let screen = tipwin::screen_size();
    match state.show(text, addition, mouse, screen) {
        Ok(action) => kf_core::inputtip::apply(renderer, &action, state.text()),
        Err(e) => println!("  ! 提示窗未显示: {e:?}"),
    }
}

/// 命令框收不下候选时的**纯文本兜底**（HK-05 第二条，2026-11-29 审计）。
///
/// # 对应 AHK
///
/// `AbbrSuggest.ahk:131-137`：
///
/// ```ahk
/// if (!ResultList.Show(this._ViewOf(items), 1, ResultList.STYLE_INLINE)) {
///   ; 命令框收不进去 (旧版 exe 只认 KFR2 / 窗口不在) ⇒ 退回纯文本提示,
///   ; 行为不比改动前差; 仍算"接管", 免得容错层又冒一个 Tip 出来打架。
///   this.Active := false
///   this._FallbackTip(items)
/// }
/// ```
///
/// 格式（`AbbrSuggest.ahk:262-271`）：一行一条，`UPPER(缩写)` + 四个空格 + 备注。
///
/// # 🔴 为什么用 `show_tip` 而不担心「天蓝色列表」的旧投诉
///
/// `main.rs:2812-2814` 记录过用户抱怨「天蓝色列表什么鬼，AHK 版根本没有」——
/// 那是**每输入一个字母**都弹一个跟随鼠标的窗口，与这里完全不同：
///
/// | | 旧的问题 | 这里的兜底 |
/// |---|---|---|
/// | 触发频率 | 每个字符 | 只在命令框**收不下**时 |
/// | 前提 | 命令框正常 | 命令框不可用，本来就没有列表 |
/// | 时限 | 不收 | `show_tip` 的 `addition=false` 会替换上一次 |
///
/// 换句话说：命令框能显示时这里根本不会执行；执行时用户**没有别的列表可看**。
pub(crate) fn fallback_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
    cands: &[kf_core::abbrsuggest::Candidate],
    err: &str,
) {
    // 命令框失败本身要留痕：GUI 子系统下 `println!` 不落文件。
    crate::hooklog::push(format!("  ✗ 显示候选失败: {err}（改用纯文本提示）"));

    // 一行一条：UPPER(缩写) + 四个空格 + 备注（无备注则只显示缩写）。
    // 与 `_FallbackTip` 逐字对齐。
    let text = cands
        .iter()
        .map(|c| {
            let upper = c.command.to_uppercase();
            if c.note.is_empty() {
                upper
            } else {
                format!("{upper}    {}", c.note)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    // 空候选不弹空窗。
    if text.is_empty() {
        return;
    }
    // `addition = false`：替换上一次的内容，不叠加。
    show_tip(state, renderer, &text, false);
}
/// 收起提示窗（幂等）。
pub(crate) fn hide_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
) {
    let action = state.hide();
    kf_core::inputtip::apply(renderer, &action, "");
}
