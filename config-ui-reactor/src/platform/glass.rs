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
//! `navigation_glass_resources` 门控），背板材质选型与各层表面 alpha 互不关联。
//! 本模块把「开毛玻璃时整个窗口长什么样」收敛为一个 [`GlassPolicy`]：
//! 背板材质 + 三层自绘表面 alpha + 导航窗格 alpha。各消费方只读策略；
//! 后续任何调参（例如透明度滑条、参数化 `DesktopAcrylicController`）只改这里。
//!
//! 材质选型依据（2026-09-30 调研 + 实测，MS Learn《System backdrops》/《Materials》）：
//! * 关 = `Mica` + 全不透明表面（未引入毛玻璃前的默认观感，逐像素一致）；
//! * 开 = `Mica` + 表面按 alpha 稀释（2026-12-14 P1 起由 `MicaAlt` 换回裸 Mica，
//!   理由见下方沿革补记）。
//!   此前开 = `Acrylic`（`DesktopAcrylicBackdrop` 默认参数，不可调）在浅色主题下
//!   呈奶白，用户反馈「不够透明」；Mica Alt 由系统处理节电/「透明效果」关闭时的
//!   自动回退，无需手管 `FallbackColor`。
//!
//! 沿革补记（2026-09-30）：曾三轮试过「完全看见背景」（vendor 参数化
//! `DesktopAcrylicController`，经 `backdrop_shim.rs`），因黑字在暗背景上可读性
//! 代价过大，按用户裁定**整体回退**到本 Mica Alt 版（vendor 补丁已撤销；该路线
//! 的技术结论见 memory-export 五.9，需要时可在 glass.rs 单点恢复）。
//!
//! 沿革补记（2026-12-14）：alpha 从 31/97/77/36（12%/38%/30%/14%）上调到
//! 128/178/150/128（50%/70%/59%/50%），对齐微软官方 Fluent 2 的材质分层配比。
//! 病根：页面仅 12% 不透明 ⇒ 88% 的颜色由壁纸材质决定，令牌色几乎不起作用，
//! 观感随壁纸漂移（用户两轮反馈「颜色发黄/发脏」「失焦变色明显」）。官方规范
//! （MS Learn《Mica》App layering 节）规定 Mica 只做**基底**，内容层用
//! `LayerFillColorDefault`（浅色 #80FFFFFF = 白 50%）、卡片用
//! `CardBackgroundFillColorDefault`（#B3FFFFFF = 白 70%）—— 按此取值后配色
//! 由令牌主导、壁纸只做微弱渗透。
//!
//! 沿革补记（2026-12-14，P1）：背板 `MicaAlt` → 裸 `Mica`。Mica Alt 的壁纸着色
//! 更浓，失焦时回退到 `SolidBackgroundFillColorBaseAlt`（#DADADA），与聚焦态的
//! 距离比裸 Mica 回退到 `SolidBackgroundFillColorBase`（#F3F3F3）更大 ⇒ 失焦瞬间
//! 观感跳变更明显。官方把「失焦回退」设计成表达焦点的特性（不对抗），本改动只
//! 缩小回退前后的距离。代价：壁纸融合感略弱于 Mica Alt。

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
    /// 桌面亚克力（`DesktopAcrylicBackdrop` 默认参数；首轮观感，已退役）。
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

/// 开：Mica Alt 背板 + 表面按 alpha 稀释（色相不变）。
const GLASS: GlassPolicy = GlassPolicy {
    // 2026-12-14 第四轮（P1）：Mica Alt → 裸 Mica。
    // Mica Alt 的壁纸着色更浓，失焦回退到 SolidBackgroundFillColorBaseAlt（#DADADA）
    // 时色差比裸 Mica 回退到 #F3F3F3 更大 —— 用户报「失焦时颜色变化明显」。
    // 官方把「失焦回退」当作表达焦点的特性（MS Learn《Mica》），我们不对抗它，
    // 只把回退前后的**距离**缩小：裸 Mica 的基底本身更中性。
    backdrop: GlassBackdrop::Mica,
    // 2026-12-14 第三轮：对齐微软官方 Fluent 2 材质分层配比。
    // 旧值 31/97/77/36（12%/38%/30%/14%）是 2026-09-30 为「更透」调的，代价是
    // 页面仅 12% 不透明 ⇒ 88% 的颜色由壁纸材质决定，令牌色几乎不起作用，观感
    // 随壁纸漂移（用户反馈「脏脏的」）。官方两层结构规定 Mica 只做基底，内容层
    // 用 `LayerFillColorDefault`（浅色 #80FFFFFF = 白 50%）、卡片用
    // `CardBackgroundFillColorDefault`（#B3FFFFFF = 白 70%）—— 见
    // https://learn.microsoft.com/windows/apps/design/style/mica 的 App layering 节。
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

/// 毛玻璃模式下给 NavigationView 的资源覆盖（WinUI 用**主题资源**而非属性控制
/// NavigationView 背景，资源键名见 MS Learn《NavigationView / Pane Backgrounds》）：
/// * `NavigationViewContentBackground` = 全透明 —— 官方文档明确不透明背景盖住材质；
/// * `NavigationViewExpandedPaneBackground` / `...DefaultPaneBackground` =
///   白色按 [`GlassPolicy::pane`] alpha（保留层次又高度透光）。
pub fn navigation_glass_resources() -> ResourceOverrides {
    let pane = Color::argb(current().pane, 0xFF, 0xFF, 0xFF);
    ResourceOverrides::new()
        .set("NavigationViewContentBackground", Color::transparent())
        .set("NavigationViewExpandedPaneBackground", pane)
        .set("NavigationViewDefaultPaneBackground", pane)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    // 策略预设是编译期常量 ⇒ 用模块级 `const _` 做编译期锚定断言（clippy
    // assertions_on_constants 会拦运行期常量断言；编译期判定让违规直接编译失败）：
    // 关 = 全不透明 Mica（默认外观逐像素不变）；开 = 卡片最实 > 次级 > 页面最透。
    const _: () = {
        assert!(matches!(OPAQUE.backdrop, GlassBackdrop::Mica));
        assert!(OPAQUE.page == 255 && OPAQUE.card == 255);
        assert!(OPAQUE.secondary == 255 && OPAQUE.pane == 255);
        // 2026-12-14 P1：开毛玻璃也用裸 Mica（失焦回退色差更小）。
        assert!(matches!(GLASS.backdrop, GlassBackdrop::Mica));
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
