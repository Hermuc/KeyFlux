//! 方案 A 与方案 B 的接口差异 —— 可编译的最小对照。
//!
//! 这不是文档，是**能编译的代码**：两种形态各写一份，
//! 看它们分别要求什么、放弃什么。

use kf_core::apibridge::ApiView;

// ═══════════════════════════════════════════════════════
// 方案 A：编译进主程序
// ═══════════════════════════════════════════════════════

/// 插件入口的**天然**形态。
///
/// 注意签名里的 `&ApiView` —— 一个带 `BTreeSet`、`Vec`、`String` 的 Rust 结构体。
/// 它跨不过 C ABI（见方案 B）。
pub fn everything_search_main(api: &ApiView) -> Result<(), String> {
    // 权限在编译期就是已知类型，可以直接 match
    use kf_core::apibridge::Namespace;
    if !api.has(Namespace::Selection) {
        return Err("缺少 selection 权限".to_string());
    }
    // 真实插件在这里调 selection / window / run 等能力
    Ok(())
}

/// 编译期注册表：名字 → 入口。
///
/// `PluginHost::run_entry(entry_func, api)` 的注释（`pluginmgr.rs:122`）说的
/// 「编译期注册表即可」就是这张表。
pub fn dispatch_a(entry_func: &str, api: &ApiView) -> Result<(), String> {
    match entry_func {
        "EverythingSearchMain" => everything_search_main(api),
        // 新增插件 = 在这里加一行 + 重新编译
        other => Err(format!("未知入口: {other}")),
    }
}

// ═══════════════════════════════════════════════════════
// 方案 B：动态库（C ABI）
// ═══════════════════════════════════════════════════════

/// 跨 DLL 边界**唯一**能传的东西：C 兼容类型。
///
/// # 为什么不能直接传 `&ApiView`
///
/// `ApiView` 里有 `BTreeSet<Namespace>` / `Vec<Permission>` / `String`。
/// 它们的**内存布局 Rust 不保证**（`repr(Rust)`），而且不同编译器版本可能不同。
/// 跨 DLL 传引用等于赌两边用同一个编译器、同一份 std —— 升级 rustc 就崩。
///
/// 所以方案 B 必须重新设计一个扁平结构：
#[repr(C)]
pub struct CApiView {
    /// 权限位掩码。bit0=selection bit1=window bit2=run bit3=send bit4=config bit5=events
    pub granted_mask: u32,
    /// 插件 id，NUL 结尾 UTF-8。
    pub plugin_id: *const std::ffi::c_char,
}

/// 方案 B 的入口签名。
///
/// 插件侧必须 `extern "C"`，且**不能 panic**（panic 跨 FFI 边界是未定义行为，
/// 要 `catch_unwind` 包住）。这里只作对照说明，用安全函数指针类型示意签名。
pub type CEntryFn = extern "C" fn(api: *const CApiView) -> i32;

/// 方案 B 的派发。
///
/// # 为什么参数是函数指针而不是 `&Library`
///
/// 真实实现会用 `libloading` 按名字取符号。
/// 但**引入一个依赖只为写一份对照说明是不划算的** ——
/// 本函数把「取到符号之后」的部分写出来，那正是 B 的代价所在。
///
/// 取符号那一步（`LoadLibrary` + `GetProcAddress`）不改变下面的结论。
pub fn dispatch_b(entry_fn: CEntryFn, api: &ApiView) -> Result<(), String> {
    // 把 ApiView 摊平成 C 结构 —— 每个插件调用都要做一次
    let mask = api.granted().iter().fold(0u32, |acc, ns| {
        use kf_core::apibridge::Namespace;
        let bit = match ns {
            Namespace::Selection => 1,
            Namespace::Window => 2,
            Namespace::Run => 4,
            Namespace::Send => 8,
            Namespace::Config => 16,
            Namespace::Events => 32,
            // 2026-12-02 新增；位掩码顺延，不复用已占用的位
            Namespace::Paths => 64,
            // 2026-12-04 新增；同样顺延
            Namespace::Network => 128,
            // 2026-12-05 从 Selection 拆出；同样顺延
            Namespace::Clipboard => 256,
        };
        acc | bit
    });
    let cstr = std::ffi::CString::new(api.plugin_id()).map_err(|e| e.to_string())?;
    let capi = CApiView {
        granted_mask: mask,
        plugin_id: cstr.as_ptr(),
    };

    // 对照说明：真实插件加载需要按符号 ABI 校验并用 unsafe 调用；插件侧必须 catch panic。
    let rc = entry_fn(&capi);
    if rc != 0 {
        return Err(format!("插件返回错误码 {rc}"));
    }
    Ok(())
}

fn main() {
    // 这个文件只是对照说明，不执行
    println!("A: 直接传 &ApiView；B: 必须摊平成 #[repr(C)] 结构");
}
