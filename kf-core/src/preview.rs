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
//! # 与 QuickLook 方案的区别
//!
//! 旧方案把一切交给外部程序，本模块不存在。自建预览需要自己决定
//! 「这个文件我能不能画」，所以有了这层。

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
    "txt", "md", "markdown", "log", "json", "jsonc", "yaml", "yml", "toml", "ini", "cfg", "conf",
    "xml", "html", "htm", "css", "scss", "less", "js", "mjs", "cjs", "ts", "tsx", "jsx", "vue",
    "svelte", "rs", "go", "py", "rb", "java", "kt", "kts", "c", "h", "cpp", "cc", "cxx", "hpp",
    "cs", "php", "swift", "m", "mm", "lua", "sh", "bash", "zsh", "ps1", "psm1", "bat", "cmd",
    "sql", "graphql", "gql", "proto", "dockerfile", "makefile", "cmake", "gradle", "gitignore",
    "editorconfig", "env", "properties", "csv", "tsv", "tex", "rst", "adoc", "org", "diff", "patch",
];

/// 图片类扩展名。
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "ico", "tif", "tiff",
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

/// 判定该用哪种预览方式。
///
/// # 优先级
///
/// 1. 文件夹 → `Folder`
/// 2. 已知文本扩展名 / 已知文本文件名 → `Text`
/// 3. 已知图片扩展名 → `Image`
/// 4. 其他有扩展名的 → `External`（交给系统处理器，可能没有）
/// 5. 无扩展名 → `None`
///
/// # 为什么无扩展名归 None 而不是 External
///
/// 无扩展名的文件系统处理器几乎必然没有。让它走 `External` 会
/// 每次尝试创建 COM 对象再失败，日志被噪声淹没。直接显示元信息更诚实。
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
            } else {
                PreviewKind::External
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
        let text = (0..100).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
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
        assert!(kinds.len() >= 4, "classify 必须能产出多种结果（实际 {} 种）", kinds.len());
    }
}
