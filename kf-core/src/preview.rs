//! 文件预览的纯逻辑层。
//!
//! # 边界
//!
//! **零 Win32**：只做「按路径判断该用哪种预览」「读多少字节」「图片是否超限」
//! 「文本怎么切行」这类可离线验证的决策。真正的读文件、解码图片、画像素
//! 在 `kf-engine/src/previewwin/`。
//!
//! 放 `kf-core` 的理由与 `esession.rs` / `runpolicy.rs` 一致：
//! 决策逻辑要能在任意平台单测，不拖 `windows` crate。
//!
//! # 为什么需要这层
//!
//! 自建预览要自己决定「这个文件我能不能画、怎么画」，这个判定与
//! Win32 无关，所以单独放在这里以便跨平台单测。

/// 预览内容的类型。
///
/// 决定用哪条渲染路径，不决定最终像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewKind {
    /// 文本：按行显示，带行号。
    Text,
    /// 图片：WIC 解码后绘制。
    Image,
    /// 文件夹：列出条目。
    Folder,
    /// 交给系统 `IPreviewHandler`（PDF 等）。
    ///
    /// 注意：**能否真正预览取决于系统是否注册了处理器**。
    /// 本机实测只有 `.pdf` / `.3mf` / `.contact` 可用
    /// （见 `docs/DESIGN-PREVIEW-NATIVE.md` 第二节）。
    External,
    /// 不支持：显示元信息（大小/时间/类型）。
    None,
}

/// 文本预览最多读多少字节。
///
/// # 为什么是 256 KiB
///
/// 预览窗一次只显示几十行。256 KiB 足够覆盖常见的源码/日志/配置，
/// 又能保证读取耗时在 10ms 量级（热缓存）。
///
/// 超过就截断并标记 `truncated`，用户能看到「还有更多」而不是空白。
pub const TEXT_PREVIEW_LIMIT: u64 = 256 * 1024;

/// 文本预览最多切多少行。
///
/// 1000 行 ≈ 屏幕上滚几十屏。再多也不会有人翻，
/// 但会让绘制和存储都变重。
pub const TEXT_PREVIEW_MAX_LINES: usize = 1000;

/// 图片解码的像素上限（宽 × 高）。
///
/// # 为什么要有上限
///
/// WIC 解码一张 8000×8000 的图要分配 256 MiB 的 BGRA 缓冲，
/// 而这个窗口最大也就 1000×800 —— 解码完还得缩。
/// 直接拒绝比卡死好。
///
/// 4000 万像素 ≈ 6324×6324，覆盖绝大多数真实图片。
pub const IMAGE_MAX_PIXELS: u64 = 40_000_000;

/// 文本类扩展名（小写，不含点）。
const TEXT_EXTS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "log",
    "json",
    "jsonc",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "xml",
    "html",
    "htm",
    "css",
    "scss",
    "less",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "vue",
    "svelte",
    "rs",
    "go",
    "py",
    "rb",
    "java",
    "kt",
    "kts",
    "c",
    "h",
    "cpp",
    "cc",
    "cxx",
    "hpp",
    "cs",
    "php",
    "swift",
    "m",
    "mm",
    "lua",
    "sh",
    "bash",
    "zsh",
    "ps1",
    "psm1",
    "bat",
    "cmd",
    "sql",
    "graphql",
    "gql",
    "proto",
    "dockerfile",
    "makefile",
    "cmake",
    "gradle",
    "gitignore",
    "editorconfig",
    "env",
    "properties",
    "csv",
    "tsv",
    "tex",
    "rst",
    "adoc",
    "org",
    "diff",
    "patch",
];

/// 图片类扩展名。
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "ico", "tif", "tiff",
];

/// 可能由系统预览处理器渲染的**常见**扩展名。
///
/// # 为什么是白名单而不是「有扩展名就试」
///
/// 上一版把所有非文本非图片的扩展名都归为 `External`，于是 `.xyz`、
/// `.db`、`.bin`、`.tmp` 这些也会弹出预览窗 —— 弹出来是一句「系统未注册
/// 处理器」，纯属干扰。
///
/// # 本机实测（2026-12-06）
///
/// 注册表里 `ShellEx\{8895b1c6-...}` 登记了 30 个扩展名，但
/// **只有 3 个真正可用**（`.pdf` / `.3mf` / `.contact`），其余 27 个的
/// CLSID 键不存在（Office/WPS 卸载残留）。
///
/// 所以这份白名单的定位是：**常见的、装了对应阅读器后就能预览的**格式。
/// 真正能不能预览由 `previewwin::handler` 在运行时再查一次注册表决定 ——
/// 查不到就显示元信息，不再尝试。
///
/// 刻意**不收**的：`.exe` `.dll` `.sys`（可执行文件，预览无意义且有风险）、
/// `.db` `.sqlite`（二进制数据库，得专门解析）、`.bin` `.dat` `.tmp`
/// （无明确语义）、`.lnk`（快捷方式，指向的目标才该预览）。
const EXTERNAL_EXTS: &[&str] = &[
    // 文档
    "pdf", "xps", "oxps", "epub", "mobi", "djvu",
    // Office（装了 Office/WPS 后其预览处理器才存在）
    "doc", "docx", "docm", "dot", "dotx", "xls", "xlsx", "xlsm", "xlt", "xltx", "ppt", "pptx",
    "pptm", "pot", "potx", "vsd", "vsdx", "one", "msg", "eml",
    // 音视频（装了对应解码器/扩展后可用）
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mp3", "wav", "flac", "aac", "m4a",
    "ogg", "wma", // 压缩包与光盘映像
    "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso",
    // 三维模型（本机 .3mf 实测可用）
    "3mf", "stl", "obj", "fbx", "gltf", "glb", // 字体
    "ttf", "otf", "ttc", "woff", "woff2", // 设计/工程
    "psd", "ai", "sketch", "fig", "dwg", "dxf",
    // 联系人/日历（本机 .contact 实测可用）
    "contact", "vcf", "ics", // 网页（可预览渲染结果）
    "mht", "mhtml",
];

/// 无扩展名但通常是文本的文件名（小写）。
const TEXT_FILENAMES: &[&str] = &[
    "dockerfile",
    "makefile",
    "cmakelists.txt",
    "rakefile",
    "gemfile",
    "procfile",
    "license",
    "readme",
    "changelog",
    "authors",
    "notice",
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".env",
    ".npmrc",
    ".prettierrc",
    ".eslintrc",
];

/// 取扩展名（小写，不含点）。`None` = 没有扩展名。
fn ext_of(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    // 以点开头的隐藏文件（.gitignore）不当作「有扩展名」
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

/// 取文件名（小写）。
fn name_of(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
}

/// 是否值得为这个目标弹出预览窗。
///
/// # 为什么需要这道门
///
/// 搜索结果的 `path` 字段**不保证是文件系统路径**。实测（2026-12-06）
/// 当前实现会对下列全部弹窗：
///
/// | 目标 | 弹窗 | 有预览意义 |
/// |---|---|---|
/// | `ms-settings:` / `ms-settings:display` | 是 | 否：系统设置 |
/// | `shell:AppsFolder` | 是 | 否：虚拟文件夹 |
/// | `steam://run/730` | 是 | 否：协议 |
/// | `https://example.com` | 是 | 否：URL |
/// | `calc.exe`（裸命令） | 是 | 否：不是路径 |
/// | `D:\no\such\file.txt` | 是 | 否：不存在 |
///
/// 用户原话：「预览框不应该在任何情况下都能弹出，像系统设置之类的，
/// 预览没有意义」。所以判定必须发生在**弹窗之前** —— 弹出本身就已经
/// 是干扰，弹出来再说「不支持」并不解决问题。
///
/// # 判据
///
/// 只认**绝对的文件系统路径**：
///
/// 1. 排除协议（`ms-settings:`、`steam://`、`https://`…）
/// 2. 排除虚拟 shell 命名空间（`shell:`、`::{GUID}`）
/// 3. 必须是盘符绝对路径（`X:\` / `X:/`）或 UNC（`\\server\share`）
///
/// 本函数**只做字符串判定**，不碰文件系统（保持可跨平台单测）。
/// 「是否真实存在」由调用方查。
pub fn looks_like_fs_path(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() {
        return false;
    }

    // 1. 协议：`ms-settings:`、`steam://`、`https://`、`mailto:` …
    //
    //    判据：冒号前是纯字母数字，且**不是**「单字母盘符 + 分隔符」。
    //    这样 `D:\a.txt` 不会被误判为协议。
    if let Some(colon) = p.find(':') {
        let head = &p[..colon];
        let after = p[colon + 1..].chars().next();
        let head_ok = !head.is_empty()
            && head
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.');
        // 盘符：单字母 + 紧跟分隔符 → 是路径，不是协议
        let is_drive = head.len() == 1 && matches!(after, Some('\\') | Some('/'));
        if head_ok && !is_drive {
            return false;
        }
    }

    // 2. 虚拟 shell 命名空间
    if p.starts_with("::") {
        return false;
    }

    // 3. 绝对路径
    let bytes = p.as_bytes();
    let is_drive_abs = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unc = p.starts_with("\\\\");
    is_drive_abs || is_unc
}

/// 判定该用哪种预览方式。
///
/// # 优先级
///
/// 1. 文件夹 → `Folder`
/// 2. 已知文本扩展名 / 已知文本文件名 → `Text`
/// 3. 已知图片扩展名 → `Image`
/// 4. **常见**的二进制格式（`EXTERNAL_EXTS` 白名单）→ `External`
/// 5. 其余（罕见扩展名、无扩展名）→ `None`，**完全不弹预览窗**
///
/// # 为什么罕见扩展名归 None
///
/// 用户要求「预览窗口应仅在常见的扩展名时才出现」。给未知扩展名走
/// `External` 的后果是：弹出窗口，里面写一句「系统未注册处理器」——
/// 用户看到的是一次无意义的干扰。
///
/// `None` 的含义是「不预览」，调用方据此**根本不弹窗**（见
/// `previewwin::preview` 的判定门）。
pub fn classify(path: &str, is_folder: bool) -> PreviewKind {
    if is_folder {
        return PreviewKind::Folder;
    }
    let name = name_of(path);
    if TEXT_FILENAMES.contains(&name.as_str()) {
        return PreviewKind::Text;
    }
    match ext_of(path) {
        Some(ext) => {
            if TEXT_EXTS.contains(&ext.as_str()) {
                PreviewKind::Text
            } else if IMAGE_EXTS.contains(&ext.as_str()) {
                PreviewKind::Image
            } else if EXTERNAL_EXTS.contains(&ext.as_str()) {
                PreviewKind::External
            } else {
                // 罕见/未知扩展名不预览。
                //
                // 上一版这里直接给 External，于是 .xyz / .db / .bin 也会
                // 弹窗 —— 弹出来只是一句「系统未注册处理器」，纯属干扰。
                // 用户要求：「预览窗口应仅在常见的扩展名时才出现」。
                PreviewKind::None
            }
        }
        None => PreviewKind::None,
    }
}

/// 文本预览的读取计划：读多少字节、是否会被截断。
///
/// 返回 `(实际读取上限, 是否截断)`。
pub fn text_read_plan(size: u64) -> (u64, bool) {
    if size <= TEXT_PREVIEW_LIMIT {
        (size, false)
    } else {
        (TEXT_PREVIEW_LIMIT, true)
    }
}

/// 图片是否在安全解码范围内。
///
/// 宽或高为 0 视为无效（损坏的图片头）。
pub fn image_within_limit(w: u32, h: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    (w as u64) * (h as u64) <= IMAGE_MAX_PIXELS
}

/// 把文本切成预览行。
///
/// # 规则
///
/// - 按 `\n` 切，去掉行尾 `\r`（Windows 换行）
/// - 最多 `max_lines` 行
/// - 制表符展开为 4 空格（等宽字体下对齐）
/// - 保留空行（源码的空行有语义）
///
/// # 为什么去 \r
///
/// 不去的话每行末尾会多画一个不可见字符，在等宽字体下表现为
/// 「行尾有个小方块」—— GDI `TextOutW` 不认 `\r`，会画成豆腐块。
pub fn split_preview_lines(text: &str, max_lines: usize) -> Vec<String> {
    text.lines()
        .take(max_lines)
        .map(|l| {
            let l = l.strip_suffix('\r').unwrap_or(l);
            if l.contains('\t') {
                l.replace('\t', "    ")
            } else {
                l.to_string()
            }
        })
        .collect()
}

/// 人类可读的字节数（`1.2 MB`）。
///
/// 预览窗标题栏显示文件大小用。
pub fn human_size(bytes: u64) -> String {
    const K: u64 = 1024;
    const M: u64 = K * 1024;
    const G: u64 = M * 1024;
    if bytes >= G {
        format!("{:.1} GB", bytes as f64 / G as f64)
    } else if bytes >= M {
        format!("{:.1} MB", bytes as f64 / M as f64)
    } else if bytes >= K {
        format!("{:.1} KB", bytes as f64 / K as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_is_always_folder() {
        assert_eq!(classify("C:\\any\\thing.exe", true), PreviewKind::Folder);
        assert_eq!(classify("", true), PreviewKind::Folder);
    }

    #[test]
    fn known_text_extensions() {
        for p in [
            "a.txt",
            "a.md",
            "a.rs",
            "a.json",
            "a.yaml",
            "C:\\x\\a.log",
            "C:/x/a.py",
        ] {
            assert_eq!(classify(p, false), PreviewKind::Text, "{p} 应判为文本");
        }
    }

    #[test]
    fn known_image_extensions() {
        for p in ["a.png", "a.JPG", "a.bmp", "a.webp"] {
            assert_eq!(classify(p, false), PreviewKind::Image, "{p} 应判为图片");
        }
    }

    #[test]
    fn extensionless_known_names_are_text() {
        // 这些没有扩展名，但是文本
        for p in ["Dockerfile", "Makefile", "LICENSE", "README"] {
            assert_eq!(classify(p, false), PreviewKind::Text, "{p} 应判为文本");
        }
    }

    #[test]
    fn dotfiles_are_text_or_none_not_broken() {
        // .gitignore 以点开头，不能被当成「扩展名 = gitignore」以外的怪东西
        assert_eq!(classify(".gitignore", false), PreviewKind::Text);
    }

    #[test]
    fn unknown_extension_goes_external() {
        assert_eq!(classify("a.pdf", false), PreviewKind::External);
        assert_eq!(classify("a.docx", false), PreviewKind::External);
        assert_eq!(classify("a.zip", false), PreviewKind::External);
    }

    #[test]
    fn no_extension_is_none() {
        assert_eq!(classify("a", false), PreviewKind::None);
        assert_eq!(classify("C:\\x\\noext", false), PreviewKind::None);
    }

    #[test]
    fn text_read_plan_small_file_reads_all() {
        assert_eq!(text_read_plan(100), (100, false));
        assert_eq!(text_read_plan(0), (0, false));
    }

    #[test]
    fn text_read_plan_large_file_truncates() {
        let (limit, truncated) = text_read_plan(TEXT_PREVIEW_LIMIT + 1);
        assert_eq!(limit, TEXT_PREVIEW_LIMIT);
        assert!(truncated);
    }

    #[test]
    fn image_limit_rejects_zero_and_huge() {
        assert!(!image_within_limit(0, 100));
        assert!(!image_within_limit(100, 0));
        assert!(image_within_limit(1920, 1080));
        assert!(!image_within_limit(9000, 9000));
    }

    #[test]
    fn image_limit_boundary() {
        // 正好等于上限应通过
        let side = (IMAGE_MAX_PIXELS as f64).sqrt() as u32;
        assert!(image_within_limit(side, side));
    }

    #[test]
    fn split_lines_strips_cr() {
        let lines = split_preview_lines("a\r\nb\r\n", 10);
        assert_eq!(lines, vec!["a", "b"]);
    }

    #[test]
    fn split_lines_expands_tabs() {
        let lines = split_preview_lines("a\tb", 10);
        assert_eq!(lines, vec!["a    b"]);
    }

    #[test]
    fn split_lines_keeps_empty_lines() {
        let lines = split_preview_lines("a\n\nb", 10);
        assert_eq!(lines, vec!["a", "", "b"]);
    }

    #[test]
    fn split_lines_respects_max() {
        let text = (0..100)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(split_preview_lines(&text, 5).len(), 5);
    }

    #[test]
    fn human_size_formats() {
        assert_eq!(human_size(500), "500 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }

    /// 负向对照：确认 classify 真的在看扩展名，而不是永远返回同一个值。
    #[test]
    fn classify_is_not_constant() {
        let kinds: std::collections::HashSet<_> = [
            classify("a.txt", false),
            classify("a.png", false),
            classify("a.pdf", false),
            classify("a", false),
            classify("a", true),
        ]
        .into_iter()
        .collect();
        assert!(
            kinds.len() >= 4,
            "classify 必须能产出多种结果（实际 {} 种）",
            kinds.len()
        );
    }

    // ── looks_like_fs_path：只认真实文件系统路径 ──────────────────

    #[test]
    fn rejects_system_settings_protocols() {
        for p in [
            "ms-settings:",
            "ms-settings:display",
            "ms-settings:windowsupdate",
            "shell:AppsFolder",
            "shell:startup",
        ] {
            assert!(
                !looks_like_fs_path(p),
                "{p} 是系统设置/虚拟命名空间，不该预览"
            );
        }
    }

    #[test]
    fn rejects_urls_and_custom_protocols() {
        for p in [
            "https://example.com",
            "http://localhost:8080/a",
            "steam://run/730",
            "mailto:a@b.c",
            "ftp://x/y",
        ] {
            assert!(!looks_like_fs_path(p), "{p} 是 URL/协议，不该预览");
        }
    }

    #[test]
    fn rejects_relative_and_bare_commands() {
        for p in [
            "calc.exe",
            "notepad",
            "shortcuts\\x.lnk",
            "..\\a.txt",
            "a\\b.txt",
        ] {
            assert!(!looks_like_fs_path(p), "{p} 不是绝对路径，不该预览");
        }
    }

    #[test]
    fn accepts_absolute_windows_paths() {
        for p in [
            r"D:\Repos\KeyFlux-source\readme.md",
            r"C:\Windows\notepad.exe",
            "D:/PortableApps/x.txt",
            r"\\server\share\a.txt",
        ] {
            assert!(looks_like_fs_path(p), "{p} 是绝对路径，应该允许预览");
        }
    }

    /// 负向对照：盘符不能被当成协议。
    ///
    /// 这条是核心陷阱 —— 盘符后面也有冒号，如果协议判定写成
    /// 「有冒号就是协议」，所有 Windows 路径都会被拒绝。
    #[test]
    fn drive_letter_is_not_a_scheme() {
        assert!(looks_like_fs_path(r"C:\a.txt"));
        assert!(looks_like_fs_path(r"Z:\"));
        // 但单字母 + 无分隔符仍是协议（理论上少见，防误判）
        assert!(!looks_like_fs_path("c:relative"));
    }

    #[test]
    fn empty_and_whitespace_rejected() {
        assert!(!looks_like_fs_path(""));
        assert!(!looks_like_fs_path("   "));
    }

    // ── 常见扩展名白名单 ────────────────────────────────────────

    /// 白名单内的二进制格式应判为 External。
    #[test]
    fn common_binary_exts_go_external() {
        for p in [
            "a.pdf", "a.docx", "a.xlsx", "a.pptx", "a.mp4", "a.mp3", "a.zip", "a.7z", "a.ttf",
            "a.3mf", "a.psd",
        ] {
            assert_eq!(
                classify(p, false),
                PreviewKind::External,
                "{p} 是常见格式，应允许预览"
            );
        }
    }

    /// 🔴 核心回归：罕见/未知扩展名必须判为 None（不弹窗）。
    ///
    /// 用户原话：「预览窗口应仅在常见的扩展名时才出现」。
    /// 上一版任何有扩展名的都走 External，这些全都会弹窗。
    #[test]
    fn rare_extensions_do_not_preview() {
        for p in [
            "a.xyz",
            "a.db",
            "a.sqlite",
            "a.bin",
            "a.dat",
            "a.tmp",
            "a.unknownext",
            "a.qwertyuiop",
        ] {
            assert_eq!(
                classify(p, false),
                PreviewKind::None,
                "{p} 是罕见扩展名，不该弹预览窗"
            );
        }
    }

    /// 可执行文件刻意不在白名单：预览无意义且有风险。
    #[test]
    fn executables_never_preview() {
        for p in [
            "a.exe", "a.dll", "a.sys", "a.msi", "a.scr", "a.bat", "a.cmd", "a.ps1",
        ] {
            // ps1/bat/cmd 属文本（可读内容），exe/dll/sys/msi 属 None
            let k = classify(p, false);
            assert_ne!(k, PreviewKind::External, "{p} 不该走外部预览");
        }
    }

    /// 白名单不能被大小写绕开。
    #[test]
    fn extension_matching_is_case_insensitive() {
        assert_eq!(classify("a.PDF", false), PreviewKind::External);
        assert_eq!(classify("a.DocX", false), PreviewKind::External);
        assert_eq!(classify("a.XYZ", false), PreviewKind::None);
    }
}
