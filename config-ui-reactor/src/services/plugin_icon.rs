//! 插件图标解析（**纯逻辑，零 UI 依赖**）。
//!
//! 职责分两段：
//! * [`select`] / [`resolve`] 把清单声明 + 主题 + 插件根目录 → 一个**已通过安全校验**
//!   的绝对路径，或给出「该用占位图」的原因（纯函数，不碰文件系统）；
//! * [`check`] 判定这个路径**能不能画**（普通文件 / 非空 / 扩展名受支持），并给出
//!   可区分的原因。
//!
//! 本模块**建控件之外的事都做完了**：UI 层（`ui::plugin_icon`）只负责把路径变成
//! `Image`、以及在 WinUI 异步解码失败时切占位图 —— 那是唯一无法预先判定的失败。
//!
//! # 为什么要独立成模块
//!
//! 图标是**装饰字段**：它的任何问题（未声明 / 路径不安全 / 文件缺失 / 格式损坏）
//! 都只能让**这一张卡**退回占位图，绝不能让插件页其它卡片受影响，更不能让插件
//! 加载失败。把这个判定收在一个无副作用的函数里，才能把"每条回退分支都走到"
//! 变成可断言的单测，而不是靠人眼在界面上找空白。
//!
//! # 路径安全（防御纵深）
//!
//! 后端 `generator::plugins::validate_manifest_body` 已在加载期拒绝不安全的 `icon`。
//! 面板侧**仍然再校验一次**，因为：面板是**直接读文件系统**的那一方；而 HTTP 模式下
//! 清单可能来自旧版后端（未做此校验）。两处口径一致：拒绝绝对路径、盘符、`..` 穿越。

use std::path::{Path, PathBuf};

/// 图标解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconSource {
    /// 清单声明了图标且路径安全：`path` = 插件目录下的绝对路径。
    Declared(PathBuf),
    /// 应显示占位图。`reason` 供日志/诊断，**不**展示给终端用户。
    Placeholder(&'static str),
}

/// 清单未声明图标时的占位原因。
pub const REASON_UNDECLARED: &str = "manifest 未声明 icon";
/// 清单声明了但路径不安全时的占位原因。
pub const REASON_UNSAFE: &str = "icon 路径不安全 (须为插件目录内的相对路径)";
/// 图标文件不存在 / 不是普通文件 / 为空时的占位原因。
pub const REASON_MISSING: &str = "icon 文件不存在或为空";
/// 扩展名不在 WinUI 可解码集合内时的占位原因。
pub const REASON_UNSUPPORTED: &str = "icon 扩展名不受支持";
/// 文件可用（存在、非空、扩展名受支持），但 WinUI **解码失败**时的占位原因
/// （损坏的图片、WinUI 不支持的 SVG 语法）。由 UI 层在收到 `ImageFailed` 时使用。
pub const REASON_DECODE_FAILED: &str = "icon 解码失败 (文件损坏或格式不受 WinUI 支持)";

/// WinUI `Image` 能解码的扩展名。
///
/// `svg` 走 `SvgImageSource`（按扩展名分流，见 vendor `native/winui/generated.rs`），
/// 其余走 `BitmapImage`（WIC 解码）。**白名单而非黑名单**：不在表内的扩展名
/// 直接占位，不把注定失败的解码交给 WinUI —— 那样只会多一次异步失败。
pub const SUPPORTED_EXTENSIONS: [&str; 8] =
    ["svg", "png", "jpg", "jpeg", "bmp", "gif", "ico", "webp"];

/// 由插件根目录与清单 `icon` 声明解析图标来源。
///
/// * `icon = None` / 空白 ⇒ `Placeholder(REASON_UNDECLARED)`
/// * 路径不安全（绝对 / 盘符 / `..` / `.` 段）⇒ `Placeholder(REASON_UNSAFE)`
/// * 否则 ⇒ `Declared(plugins_dir/id/icon)`
///
/// `plugins_dir` 不可得时（`None`，直连模式且未指定部署根）一律视为占位：
/// 没有根目录就无法安全拼接任何路径。
pub fn resolve(plugins_dir: Option<&Path>, plugin_id: &str, icon: Option<&str>) -> IconSource {
    let Some(dir) = plugins_dir else {
        return IconSource::Placeholder(REASON_UNDECLARED);
    };
    let Some(icon) = icon.map(str::trim).filter(|s| !s.is_empty()) else {
        return IconSource::Placeholder(REASON_UNDECLARED);
    };
    if !is_safe_relative(icon) {
        return IconSource::Placeholder(REASON_UNSAFE);
    }
    IconSource::Declared(dir.join(plugin_id).join(icon))
}

/// 插件目录内相对路径的安全判定。
///
/// 口径与后端 `generator::plugins::safe_plugin_rel_file` **逐条一致**（那边是私有函数，
/// 两 crate 间不再抽公共依赖 —— 这里是同一规则的第二道防线，口径漂移由两侧单测各自钉住）：
/// 非空、不以 `/` 或 `\\` 开头、不含盘符冒号、无 `..` / `.` 段。
pub fn is_safe_relative(file: &str) -> bool {
    if file.is_empty() || file.starts_with('/') || file.starts_with('\\') || file.contains(':') {
        return false;
    }
    file.split(['/', '\\'])
        .all(|segment| segment != ".." && segment != ".")
}

/// 扩展名（小写、不含点）是否在可解码集合内。
pub fn is_supported_format(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.as_str()))
}

/// 可用性判定 + **失败原因**（诊断用；这是 `REASON_MISSING` / `REASON_UNSUPPORTED`
/// 的唯一消费者 —— 没有它，这两个常量就是无人读取的死 API）。
///
/// 这是「文件能不能画」的**唯一判定点**：普通文件 + 非空 + 扩展名受支持。
/// 调用方要么据此直接占位，要么带着 `Err` 里的原因去记诊断日志。
pub fn check(path: &Path) -> Result<(), &'static str> {
    if !is_supported_format(path) {
        return Err(REASON_UNSUPPORTED);
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        _ => Err(REASON_MISSING),
    }
}

/// 按当前主题挑选图标声明（**纯函数**；回落规则与 PowerToys 的
/// `IcoPathDark` / `IcoPathLight` 同向）。
///
/// | 声明 \\ 主题 | 浅色 | 深色 |
/// |---|---|---|
/// | 只有 `icon` | `icon` | `icon` |
/// | 只有 `iconDark` | **`iconDark`** | `iconDark` |
/// | 两者都有 | `icon` | `iconDark` |
/// | 都无 | 占位 | 占位 |
///
/// 🔴「只有 `iconDark` + 浅色主题」取 `iconDark`：**互补回落**优先于"主题严格匹配"。
/// 插件的本意是"我有个图标"，让它因为少声明一份而消失，比颜色略不搭更糟 ——
/// 这也是 PowerToys 的做法（两个字段都可选，缺一用另一个）。
pub fn select<'a>(
    light: Option<&'a str>,
    dark: Option<&'a str>,
    dark_mode: bool,
) -> Option<&'a str> {
    fn norm(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|text| !text.is_empty())
    }
    let light = norm(light);
    let dark = norm(dark);
    if dark_mode {
        dark.or(light)
    } else {
        light.or(dark)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r"D:\KeyFlux\data\plugins";

    /// 测试用临时目录：**离开作用域即删除**。
    ///
    /// 🔴 两处都踩过坑，缘于同一个疏忽 —— 测试自造的临时产物没人清：
    /// ① 路径带进程 id ⇒ 每次 `cargo test` 新建一个且永不回收（实测堆了 19 个）；
    /// ② 改成固定路径后不增长，但**每轮仍留 3 个**。
    /// 现在路径固定 + `Drop` 自动删除：跑完零残留，并行测试也不会互踩
    /// （tag 在单个 test 二进制内唯一）。
    struct TempDir(PathBuf);

    impl std::ops::Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // 清理失败只可能是句柄未释放 / 权限问题，对测试结论无影响，静默即可。
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("kf-icon-test-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        TempDir(dir)
    }

    fn declared_path(source: &IconSource) -> &Path {
        match source {
            IconSource::Declared(path) => path,
            other => panic!("应为 Declared，实际 {other:?}"),
        }
    }

    #[test]
    fn undeclared_icon_yields_placeholder() {
        assert_eq!(
            resolve(Some(Path::new(ROOT)), "a", None),
            IconSource::Placeholder(REASON_UNDECLARED)
        );
        for blank in ["", "   ", "\t"] {
            assert_eq!(
                resolve(Some(Path::new(ROOT)), "a", Some(blank)),
                IconSource::Placeholder(REASON_UNDECLARED),
                "{blank:?} 应视为未声明"
            );
        }
    }

    /// 没有插件根目录（直连模式）⇒ 即使声明了图标也只能占位：不能凭空拼路径。
    #[test]
    fn missing_plugins_dir_yields_placeholder() {
        assert_eq!(
            resolve(None, "a", Some("icon.svg")),
            IconSource::Placeholder(REASON_UNDECLARED)
        );
    }

    #[test]
    fn declared_icon_resolves_under_plugin_dir() {
        let source = resolve(Some(Path::new(ROOT)), "appsearch", Some("icon.svg"));
        let path = declared_path(&source);
        assert_eq!(path, Path::new(ROOT).join("appsearch").join("icon.svg"));

        // 声明两侧的空白不算路径的一部分
        let source = resolve(Some(Path::new(ROOT)), "a", Some("  img/logo.png  "));
        let path = declared_path(&source);
        assert_eq!(path, Path::new(ROOT).join("a").join("img/logo.png"));

        // 子目录里的图标也合法
        let source = resolve(Some(Path::new(ROOT)), "a", Some("assets/icon.png"));
        let path = declared_path(&source);
        assert_eq!(path, Path::new(ROOT).join("a").join("assets/icon.png"));
    }

    /// 🔴 路径穿越必须挡住：否则一个恶意/笔误的清单能让面板去读插件目录之外的文件。
    #[test]
    fn unsafe_paths_yield_placeholder() {
        for bad in [
            "../secret.svg",
            "a/../../x.svg",
            "/abs/icon.svg",
            "\\unc\\share\\icon.svg",
            "C:\\icons\\a.svg",
            "./icon.svg",
            "a/./b.svg",
        ] {
            assert_eq!(
                resolve(Some(Path::new(ROOT)), "a", Some(bad)),
                IconSource::Placeholder(REASON_UNSAFE),
                "{bad:?} 必须被判为不安全"
            );
        }
    }

    #[test]
    fn is_safe_relative_matches_backend_rules() {
        for good in [
            "icon.svg",
            "img\\logo.svg",
            "assets/icon.png",
            "a-b/c_d.svg",
        ] {
            assert!(is_safe_relative(good), "{good} 应安全");
        }
        for bad in ["", "/a", "\\a", "C:a", "a:b", "..", "a/..", ".", "a/./b"] {
            assert!(!is_safe_relative(bad), "{bad:?} 应不安全");
        }
    }

    /// A4：文件缺失 / 空文件 / 格式不支持 ⇒ `check` 报错 ⇒ 占位。
    ///
    /// 这三条是「图标坏掉」的三种真实形态，必须在**不启动 UI** 的前提下可断言。
    /// （原 `is_available` 布尔入口已删：它只是 `check().is_ok()` 的一行包装，
    /// 生产代码全部走 `check`，留着等于同一件事的第二个入口。）
    #[test]
    fn check_rejects_missing_empty_and_unsupported() {
        let dir = temp_dir("availability");

        // 1. 文件不存在
        let missing = dir.join("missing.svg");
        assert!(check(&missing).is_err(), "不存在的文件必须不可用");

        // 2. 空文件（截断的图标）
        let empty = dir.join("empty.svg");
        std::fs::write(&empty, b"").unwrap();
        assert!(check(&empty).is_err(), "空文件必须不可用");

        // 3. 扩展名不受支持（哪怕内容看着像图片）
        let unsupported = dir.join("logo.txt");
        std::fs::write(&unsupported, b"<svg/>").unwrap();
        assert!(check(&unsupported).is_err(), ".txt 不在可解码集合内");
        let no_ext = dir.join("logo");
        std::fs::write(&no_ext, b"data").unwrap();
        assert!(check(&no_ext).is_err(), "无扩展名不可用");

        // 4. 正常文件
        let ok = dir.join("icon.svg");
        std::fs::write(&ok, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        assert!(check(&ok).is_ok(), "非空 .svg 必须可用");

        // 5. 扩展名大小写不敏感
        let upper = dir.join("ICON.PNG");
        std::fs::write(&upper, b"\x89PNG fake").unwrap();
        assert!(check(&upper).is_ok(), ".PNG 应识别为受支持");
    }

    /// 目录不算文件：把目录路径当 icon 时必须判不可用（否则会交给 WinUI 去解码目录）。
    #[test]
    fn availability_rejects_directories() {
        let dir = temp_dir("dircase");
        let sub = dir.join("sub.svg");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(check(&sub).is_err(), "目录不可用");
    }

    /// A1：`check` 必须给出**可区分的原因** —— 三条失败分支不能被压成一个 `false`。
    /// 这两个常量此前零消费者（自查发现的缺陷），本用例把它们钉在真实路径上。
    #[test]
    fn check_reports_distinct_reasons() {
        let dir = temp_dir("reasons");

        let missing = dir.join("nope.svg");
        assert_eq!(check(&missing), Err(REASON_MISSING), "不存在 ⇒ 缺失原因");

        let empty = dir.join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(check(&empty), Err(REASON_MISSING), "空文件 ⇒ 缺失原因");

        let unsupported = dir.join("a.txt");
        std::fs::write(&unsupported, b"x").unwrap();
        assert_eq!(
            check(&unsupported),
            Err(REASON_UNSUPPORTED),
            "扩展名不受支持 ⇒ 独立原因（不能报成缺失）"
        );

        let ok = dir.join("ok.svg");
        std::fs::write(&ok, b"<svg/>").unwrap();
        assert_eq!(check(&ok), Ok(()));
    }

    /// A3：选路四组合 + 互补回落。
    ///
    /// 表格里的每一格都在这里钉住；「只有 dark + 浅色」取 dark 是有意的健壮性选择
    /// （见 `select` 文档的 🔴 段）。
    #[test]
    fn select_covers_all_combinations() {
        // 都无 ⇒ 占位
        assert_eq!(select(None, None, false), None);
        assert_eq!(select(None, None, true), None);

        // 只有 light ⇒ 两种主题都用 light
        assert_eq!(select(Some("L"), None, false), Some("L"));
        assert_eq!(select(Some("L"), None, true), Some("L"));

        // 只有 dark ⇒ 深色用 dark；浅色**互补回落**到 dark（不占位）
        assert_eq!(select(None, Some("D"), true), Some("D"));
        assert_eq!(select(None, Some("D"), false), Some("D"));

        // 两者都有 ⇒ 各取本主题的那一份
        assert_eq!(select(Some("L"), Some("D"), false), Some("L"));
        assert_eq!(select(Some("L"), Some("D"), true), Some("D"));

        // 空白等同未声明（清单里写空串不该覆盖另一份）
        assert_eq!(select(Some(""), Some("D"), false), Some("D"));
        assert_eq!(select(Some("  "), Some("  "), true), None);
        assert_eq!(
            select(Some(" L "), None, false),
            Some("L"),
            "两侧空白不计入路径"
        );
    }
}
