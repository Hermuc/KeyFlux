//! 毛玻璃（材质）策略 —— 窗口背景材质与透明度的**单一决策点**。
//!
//! **位置**（2026-10-08 自 crate 根 `src/glass.rs` 下沉至 `platform/glass.rs`）：
//! 它本质是**窗口背板策略**，与平台强相关，且唯一的下层消费者就是本模块的
//! [`super::WindowSpec::with_glass`]。下沉前 `platform -> crate::glass` 违反 `lib.rs`
//! 声明的分层（platform「不得反向依赖上层」），此为该 crate 唯一一处反向依赖
//! （模块化审查 §3.4 / §4.1）；下沉后引用变为同模块引用，规范与代码自然一致。
//!
//! ⚠️ 仍然是**进程级全局单例**（[`set_enabled`] / [`current`]）：`theme` 与 `app`
//! 都按渲染路径无锁读取。这一点未随下沉改变，理由与代价见下方 `ENABLED` 的注释。
//!
//! 动机（2026-09-30 透明度重做）：此前「亚克力开关」的语义散落三处
//! （`theme::set_acrylic` 进程级开关 / `WindowSpec::with_acrylic` /
//! `navigation_resources` 门控），背板材质选型与各层表面 alpha 互不关联。
//! 本模块把「开毛玻璃时整个窗口长什么样」收敛为一个 [`GlassPolicy`]：
//! 背板材质 + 三层自绘表面 alpha + 导航窗格 alpha。各消费方只读策略；
//! 后续任何调参（例如透明度滑条、参数化 `DesktopAcrylicController`）只改这里。
//!
//! 材质选型（当前）：
//! * 关 = `Mica` + 全不透明表面（未引入毛玻璃前的默认观感，逐像素一致）；
//! * 开 = `Acrylic`（`WindowBackdrop::Acrylic` → 系统 `DesktopAcrylicBackdrop`）
//!   + 表面按 alpha 稀释（色相不变）。
//!
//! 沿革：
//! * 2026-09-30：曾三轮试过「完全看见背景」（vendor 参数化
//!   `DesktopAcrylicController`，经 `backdrop_shim.rs`），因黑字在暗背景上可读性
//!   代价过大而整体回退（vendor 补丁已撤销；技术结论见 memory-export 五.9）。
//! * 2026-12-14：alpha 从 31/97/77/36 上调到 128/178/150/128（50%/70%/59%/50%），
//!   对齐 Fluent 2 分层配比，避免页面 88% 由壁纸决定导致配色随壁纸漂移；
//!   同日一度把开态背板由 MicaAlt 换回裸 Mica 以缩小失焦色差。
//! * 2026-12-15：用户反馈「亚克力毛玻璃效果」开关失效、实际是 Mica 不是亚克力；
//!   恢复开 = `Acrylic`（关闭态仍为 Mica）。

use windows_reactor::{Color, ResourceOverrides};

/// 窗口背板材质（平台无关语义；到 reactor 枚举的映射只允许在 `platform` 层做）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassBackdrop {
    /// 不用系统材质（纯色自绘）。当前无策略使用，保留作显式回退。
    Solid,
    /// 系统 Mica（默认桌面融合）。
    Mica,
    /// Mica Alt（壁纸染色更浓，资源管理器同族）。
    MicaAlt,
    /// 桌面亚克力（`DesktopAcrylicBackdrop` 默认参数）：开态毛玻璃使用。
    Acrylic,
}

/// 一套完整的毛玻璃观感参数（背板 + 各层表面透明度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlassPolicy {
    pub backdrop: GlassBackdrop,
    /// 大面积页面底 alpha（255=不透明，0=全透）。
    pub page: u8,
    /// 卡片面 alpha（承载正文，可读性优先，是三层中最实的）。
    pub card: u8,
    /// 次级面（内嵌块/弱化卡）alpha。
    pub secondary: u8,
    /// NavigationView 窗格底（白）alpha。
    pub pane: u8,
}

/// 关：Mica 背板 + 全不透明表面（与未引入毛玻璃前逐像素一致）。
const OPAQUE: GlassPolicy = GlassPolicy {
    backdrop: GlassBackdrop::Mica,
    page: 255,
    card: 255,
    secondary: 255,
    pane: 255,
};

/// 开：Acrylic 背板 + 表面按 alpha 稀释（色相不变）。
const GLASS: GlassPolicy = GlassPolicy {
    // 2026-12-15：开态背板 Mica → Acrylic，开关才真正切到系统亚克力材质。
    // windows-reactor 的 WindowBackdrop::Acrylic 使用系统 DesktopAcrylicBackdrop。
    backdrop: GlassBackdrop::Acrylic,
    // 2026-12-14：alpha 对齐 Fluent 2 材质分层配比（页面 50% / 卡片 70%），
    // 让令牌主导配色；页面/卡片透明处透出背板材质。
    page: 128,      // 50%：对齐 LayerFillColorDefault
    card: 178,      // 70%：对齐 CardBackgroundFillColorDefault（承载正文）
    secondary: 150, // 59%：介于页面与卡片之间，保层次
    pane: 128,      // 50%：侧栏与内容层同档
};

// 进程级开关（渲染路径每帧读，故用无锁原子而非 Mutex）。
//
// ⚠️ 已知代价（模块化审查 §3.4，**未随下沉消除**）：谁在何时调用 `set_enabled`
// 决定了所有下游取到的令牌与窗口材质，但这条因果链不出现在任何签名里；
// 且同进程内并发/顺序执行单测会互相污染。全仓只允许 `app` 的设置同步点写它，
// 只允许本模块的用例读它（见文件末尾 `surface_dilution_tracks_policy`）。
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 由 UI 层同步毛玻璃开关（关闭时所有表面恢复不透明 = 与改动前逐像素一致）。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// 当前生效策略（渲染路径每帧读取，保持无锁）。
pub fn current() -> &'static GlassPolicy {
    if enabled() { &GLASS } else { &OPAQUE }
}

/// 表面色 → 玻璃色：毛玻璃开启时按 alpha 稀释（保留色相），否则原样返回。
///
/// 依据（MS Learn「Structure a modern WinUI 3 desktop app」）：系统背板材质只在
/// 自身表面不完全不透明处可见 —— 任何不透明背景都会盖住材质。
pub fn dilute(color: Color, alpha: u8) -> Color {
    if enabled() {
        Color::argb(alpha, color.r, color.g, color.b)
    } else {
        color
    }
}

/// 侧栏窗格在亚克力开启时的自绘底色（白色按 [`GlassPolicy::pane`] alpha，叠在系统 Acrylic 背板上）。
pub fn pane_tint() -> Color {
    Color::argb(GLASS.pane, 0xFF, 0xFF, 0xFF)
}

/// NavigationView 资源覆盖：
/// * 常驻：把 NavigationView 自身两处窗格背景清为透明——WinUI 模板的
///   `SplitView.CornerRadius` 会裁剪窗格背景并产生右下圆角，且该 Binding Source
///   不受元素级 `OverlayCornerRadius` 资源覆盖影响；侧栏底色改由 `app::Shell::view`
///   的自绘底栏承载（保留右上角 8，右下角直角）。
/// * 毛玻璃开启时再叠加：`NavigationViewContentBackground` = 全透明（否则不透明
///   内容底会盖住系统背板材质，见 MS Learn《NavigationView / Pane Backgrounds》）；
///   关态保留默认内容背景。
pub fn navigation_resources(acrylic: bool) -> ResourceOverrides {
    let resources = ResourceOverrides::new()
        .set("NavigationViewExpandedPaneBackground", Color::transparent())
        .set("NavigationViewDefaultPaneBackground", Color::transparent());
    if !acrylic {
        return resources;
    }
    resources.set("NavigationViewContentBackground", Color::transparent())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    // 策略预设是编译期常量 ⇒ 用模块级 `const _` 做编译期锚定断言（clippy
    // assertions_on_constants 会拦运行期常量断言；编译期判定让违规直接编译失败）：
    // 关 = 全不透明 Mica（默认外观逐像素不变）；开 = Acrylic + 卡片最实 > 次级 > 页面最透。
    const _: () = {
        assert!(matches!(OPAQUE.backdrop, GlassBackdrop::Mica));
        assert!(OPAQUE.page == 255 && OPAQUE.card == 255);
        assert!(OPAQUE.secondary == 255 && OPAQUE.pane == 255);
        // 2026-12-15：开毛玻璃必须用 Acrylic（用户要求开关真正切到亚克力）。
        assert!(matches!(GLASS.backdrop, GlassBackdrop::Acrylic));
        assert!(GLASS.card > GLASS.secondary && GLASS.secondary > GLASS.page);
        // 2026-12-14：alpha 对齐官方 Fluent 2 配比（页面 50% / 卡片 70%）。
        // 锚定具体档位，防止有人凭手感把「更透」调回来 —— 那正是本轮修掉的病根。
        assert!(
            GLASS.page == 128,
            "page 必须对齐 LayerFillColorDefault 的 50%"
        );
        assert!(
            GLASS.card == 178,
            "card 必须对齐 CardBackgroundFillColorDefault 的 70%"
        );
        assert!(
            GLASS.card >= 128,
            "卡片不透明度不得低于页面层，否则正文可读性无兜底"
        );
    };

    /// 窗格背景常驻透明（侧栏改由自绘底栏），内容背景透明仅随毛玻璃开关启用。
    #[test]
    fn navigation_resources_make_pane_transparent() {
        let pane_only = ResourceOverrides::new()
            .set("NavigationViewExpandedPaneBackground", Color::transparent())
            .set("NavigationViewDefaultPaneBackground", Color::transparent());
        assert_eq!(navigation_resources(false), pane_only);
        assert_eq!(
            navigation_resources(true),
            pane_only.set("NavigationViewContentBackground", Color::transparent())
        );
        assert_eq!(pane_tint(), Color::argb(GLASS.pane, 0xFF, 0xFF, 0xFF));
    }

    /// 开关改变表面 alpha；该用例触碰进程级开关 ⇒ 全仓唯一触碰点
    /// （theme 的同名用例已并入此处，避免跨模块并行测试互踩全局量）。
    #[test]
    fn surface_dilution_tracks_policy() {
        set_enabled(false);
        let p = current();
        assert_eq!(p, &OPAQUE);
        for brush in [theme::parchment(), theme::ivory(), theme::sand()] {
            let windows_reactor::Brush::Solid(color) = brush else {
                panic!("surface brushes are solid colors");
            };
            assert_eq!(color.a, 255);
        }
        let plain = theme::IVORY;
        assert_eq!(dilute(plain, 97), plain, "关闭时稀释必须不生效");

        set_enabled(true);
        let p = current();
        assert_eq!(p, &GLASS);
        let windows_reactor::Brush::Solid(card) = theme::ivory() else {
            panic!()
        };
        assert_eq!(card.a, GLASS.card);
        assert_eq!(
            (card.r, card.g, card.b),
            (plain.r, plain.g, plain.b),
            "色相不得改变"
        );
        let windows_reactor::Brush::Solid(page) = theme::parchment() else {
            panic!()
        };
        assert_eq!(page.a, GLASS.page);
        let windows_reactor::Brush::Solid(secondary) = theme::sand() else {
            panic!()
        };
        assert_eq!(secondary.a, GLASS.secondary);

        set_enabled(false);
    }
}
