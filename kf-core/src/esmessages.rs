//! Everything 搜索的错误语义与用户文案（ESE-08 / ESE-18）。
//!
//! # 为什么单独一个模块
//!
//! 错误**分类**（`EsError`）属于 `kf-core` 的纯逻辑，可以单测；
//! 文案**表**（[`zh`] / [`en`]）逐字照抄 AHK，需要与原文可对照。
//! 两者放在一起，改文案时不会漏改分类，反之亦然。
//!
//! # 对应 AHK
//!
//! | 环节 | AHK 位置 |
//! |---|---|
//! | 错误码常量 | `EverythingProviders.ahk:20-28` |
//! | 退出码 → 错误码 | `EverythingProviders.ahk:91-96` |
//! | 错误码 → 文案键 | `EverythingSession.ahk:501-515`（`_ErrorKey`） |
//! | 文案表 | `EverythingMessages.ahk` 的 `_zh` / `_en` |
//! | 显示 | `EverythingResults.ahk:70-72`（`ShowHint`：单行、副标题空） |
//!
//! # 🔴 文案必须逐字一致
//!
//! 中文文案是从 AHK 表**原样复制**的，包括标点（全角逗号、破折号 `—`）。
//! 用户会在两个版本间对照，措辞不同会让人以为行为也不同。

/// Everything 搜索的失败原因。
///
/// 对应 AHK 的 `ES_ERR_*` 常量（`EverythingProviders.ahk:20-28`）。
///
/// # 与「字符串错误」的区别
///
/// 旧实现把一切失败压成 `format!("es.exe 失败: {stderr}")`，调用方无法区分
/// 「Everything 没运行」和「导出文件写不进去」—— 而这两种情况用户要做的事
/// 完全不同（前者去启动 Everything，后者检查磁盘/权限）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EsError {
    /// es.exe 不存在或无法启动（`ES_ERR_NOT_FOUND` = `"es-not-found"`）。
    ///
    /// 对应 `EverythingProviders.ahk:87-89`：`RunWait` 抛错。
    NotFound,
    /// Everything 未运行（`ES_ERR_NOT_RUNNING` = `"everything-down"`）。
    ///
    /// 对应 `:91-92`：`code = 8`。
    NotRunning,
    /// es.exe 无法写导出文件（`ES_ERR_EXPORT` = `"export-failed"`）。
    ///
    /// 对应 `:93-94`：`code = 5`。
    Export,
    /// 其他查询失败（`ES_ERR_QUERY` = `"query-failed"`）。
    ///
    /// 对应 `:95-96`：其他非 0 退出码。
    Query,
    /// 检索词为空（`ES_ERR_EMPTY` = `"empty-query"`）。
    ///
    /// 没有对应的 es.exe 退出码：这是**调用方**在启动进程之前就该判掉的。
    Empty,
    /// es.exe 超时未返回（`ES_ERR_TIMEOUT` = `"es-timeout"`）。
    ///
    /// 没有对应的 es.exe 退出码：进程被我们主动 kill 了。
    ///
    /// # 为什么单独一个变体而不是归到 `Query`
    ///
    /// 用户要做的事完全不同：`Query` 是「换个词试试」，
    /// `Timeout` 是「Everything 在忙（多半在重建索引），等一下再搜」。
    /// 压成一句「查询失败」会让用户白折腾。
    Timeout,
}

impl EsError {
    /// 错误码字符串，与 AHK 的 `ES_ERR_*` 常量**逐字相同**。
    ///
    /// 保留它是因为日志与探针按这些字符串匹配（`open_guard_probe.ahk`）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "es-not-found",
            Self::NotRunning => "everything-down",
            Self::Export => "export-failed",
            Self::Query => "query-failed",
            Self::Empty => "empty-query",
            Self::Timeout => "es-timeout",
        }
    }

    /// 文案键，对应 AHK `_ErrorKey`（`EverythingSession.ahk:501-515`）。
    ///
    /// 注意 `NotFound` 与 `Export` 都落到 `err_es_not_found` / `err_query`：
    /// AHK 的 `_ErrorKey` 里**没有** `ES_ERR_EXPORT` 分支，它落到最后的
    /// `return "err_query"`。这里如实照抄，不「改进」——
    /// 改了会让同一故障在两版里显示不同文案。
    pub fn message_key(&self) -> &'static str {
        match self {
            Self::Empty => "hint_no_selection",
            Self::NotRunning => "err_not_running",
            Self::NotFound => "err_es_not_found",
            // AHK `_ErrorKey` 无 export 分支 ⇒ 落到 err_query
            Self::Export | Self::Query => "err_query",
            // 复用 err_query：本仓库没有 i18n 键表（message_key 只在
            // esmessages 内部流转），凭空造一个新键会让消费方查不到文案。
            // 区分超时靠 `code()`（"es-timeout"），那才是给日志与探针用的。
            Self::Timeout => "err_query",
        }
    }

    /// 把 es.exe 的退出码映射成错误。
    ///
    /// 对应 `EverythingProviders.ahk:91-96`：
    ///
    /// ```ahk
    /// if (code = 8)
    ///   return {ok: false, error: ES_ERR_NOT_RUNNING, items: []}
    /// if (code = 5)
    ///   return {ok: false, error: ES_ERR_EXPORT, items: []}
    /// if (code != 0)
    ///   return {ok: false, error: ES_ERR_QUERY, items: []}
    /// ```
    ///
    /// 返回 `None` 表示成功（退出码 0）。
    ///
    /// # 为什么 8 在前、5 在后
    ///
    /// 与 AHK 顺序一致。两者互斥，顺序不影响结果，但保持相同顺序
    /// 便于逐行对照原文。
    pub fn from_exit_code(code: i32) -> Option<Self> {
        match code {
            0 => None,
            8 => Some(Self::NotRunning),
            5 => Some(Self::Export),
            _ => Some(Self::Query),
        }
    }
}

/// 取文案。`zh = true` 返回中文，否则英文。
///
/// 逐字照抄 `EverythingMessages.ahk` 的 `_zh` / `_en`。
/// 未知键返回键名本身（与 AHK 的 `return key` 一致）——
/// 这样漏加的键会在界面上显形，而不是显示空白。
pub fn text(key: &str, zh: bool) -> &str {
    if zh {
        zh_text(key)
    } else {
        en_text(key)
    }
}

/// 中文文案表（`EverythingMessages.ahk` 的 `_zh`）。
pub fn zh_text(key: &str) -> &str {
    match key {
        "hint_no_selection" => "没有选中文字 — 继续输入检索词",
        "hint_empty" => "没有匹配的文件或文件夹",
        "err_item_missing" => "该项路径已失效，请重新检索",
        "err_es_not_found" => "未找到 es.exe（命令行通道不可用）",
        "err_not_running" => "Everything 未运行，且未能自动拉起（请检查 Everything 路径）",
        "err_no_path" => "未配置 everything.exe 路径（点插件卡片填写）",
        "err_query" => "Everything 查询失败",
        "err_launched_gui" => "未找到 es.exe — 已用 Everything 打开搜索结果",
        "title" => "Everything",
        other => other,
    }
}

/// 英文文案表（`EverythingMessages.ahk` 的 `_en`）。
pub fn en_text(key: &str) -> &str {
    match key {
        "hint_no_selection" => "Nothing selected — type your query",
        "hint_empty" => "No matching files or folders",
        "err_item_missing" => "This item's path is no longer valid — search again",
        "err_es_not_found" => "es.exe not found (CLI channel unavailable)",
        "err_not_running" => {
            "Everything is not running and could not be launched (check the path setting)"
        }
        "err_no_path" => "everything.exe path is not configured (click the plugin card)",
        "err_query" => "Everything query failed",
        "err_launched_gui" => "es.exe not found — opened the results in Everything",
        "title" => "Everything",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 退出码 8 = Everything 未运行（AHK `:91-92`）。
    #[test]
    fn exit_8_means_not_running() {
        assert_eq!(EsError::from_exit_code(8), Some(EsError::NotRunning));
    }

    /// 退出码 5 = 导出失败（AHK `:93-94`）。
    #[test]
    fn exit_5_means_export_failed() {
        assert_eq!(EsError::from_exit_code(5), Some(EsError::Export));
    }

    /// 退出码 0 = 成功，没有错误。
    #[test]
    fn exit_0_is_success() {
        assert_eq!(EsError::from_exit_code(0), None);
    }

    /// 其他非 0 一律是通用查询失败（AHK `:95-96`）。
    #[test]
    fn other_nonzero_codes_are_query_failures() {
        for code in [1, 2, 3, 4, 6, 7, 9, 255, -1] {
            assert_eq!(
                EsError::from_exit_code(code),
                Some(EsError::Query),
                "退出码 {code} 应归为 Query"
            );
        }
    }

    /// 错误码字符串与 AHK 常量逐字一致。
    ///
    /// 探针 `open_guard_probe.ahk` 按这些字符串匹配，改一个字就断。
    #[test]
    fn codes_match_the_ahk_constants_verbatim() {
        assert_eq!(EsError::NotFound.code(), "es-not-found");
        assert_eq!(EsError::NotRunning.code(), "everything-down");
        assert_eq!(EsError::Export.code(), "export-failed");
        assert_eq!(EsError::Query.code(), "query-failed");
        assert_eq!(EsError::Empty.code(), "empty-query");
    }

    /// 文案键映射与 AHK `_ErrorKey` 一致。
    ///
    /// 🔴 `Export` 落到 `err_query` 是**照抄**，不是笔误：
    /// AHK 的 `_ErrorKey` 里没有 export 分支，它落到最后的 `return "err_query"`。
    #[test]
    fn message_keys_match_ahk_error_key() {
        assert_eq!(EsError::Empty.message_key(), "hint_no_selection");
        assert_eq!(EsError::NotRunning.message_key(), "err_not_running");
        assert_eq!(EsError::NotFound.message_key(), "err_es_not_found");
        assert_eq!(EsError::Query.message_key(), "err_query");
        assert_eq!(
            EsError::Export.message_key(),
            "err_query",
            "AHK _ErrorKey 无 export 分支，落到 err_query"
        );
    }

    /// 每个文案键在两种语言里都有非空文案。
    #[test]
    fn every_message_key_has_both_languages() {
        let keys = [
            "hint_no_selection",
            "hint_empty",
            "err_item_missing",
            "err_es_not_found",
            "err_not_running",
            "err_no_path",
            "err_query",
            "err_launched_gui",
            "title",
        ];
        for k in keys {
            let z = text(k, true);
            let e = text(k, false);
            assert!(!z.is_empty(), "{k} 缺中文");
            assert!(!e.is_empty(), "{k} 缺英文");
            assert_ne!(z, k, "{k} 的中文不该回落到键名");
            assert_ne!(e, k, "{k} 的英文不该回落到键名");
        }
    }

    /// 中文文案逐字对照 AHK 原文（含全角标点）。
    #[test]
    fn chinese_text_matches_ahk_verbatim() {
        assert_eq!(
            zh_text("err_not_running"),
            "Everything 未运行，且未能自动拉起（请检查 Everything 路径）"
        );
        assert_eq!(
            zh_text("err_es_not_found"),
            "未找到 es.exe（命令行通道不可用）"
        );
        assert_eq!(zh_text("err_query"), "Everything 查询失败");
        assert_eq!(
            zh_text("hint_no_selection"),
            "没有选中文字 — 继续输入检索词",
            "破折号是全角 —，不是 --"
        );
    }

    /// 未知键回落成键名本身（AHK `return key`）。
    ///
    /// 这样漏加的键会在界面上显形，而不是显示空白让人无从追查。
    #[test]
    fn unknown_key_falls_back_to_the_key_itself() {
        assert_eq!(text("no_such_key", true), "no_such_key");
        assert_eq!(text("no_such_key", false), "no_such_key");
    }

    /// 每个错误都能取到非空、且不等于键名的文案。
    ///
    /// 这是「用户真的能看到一句人话」的守门测试。
    #[test]
    fn every_error_yields_readable_text() {
        let all = [
            EsError::NotFound,
            EsError::NotRunning,
            EsError::Export,
            EsError::Query,
            EsError::Empty,
        ];
        for e in all {
            let k = e.message_key();
            let msg = text(k, true);
            assert!(!msg.is_empty(), "{e:?} 文案为空");
            assert_ne!(msg, k, "{e:?} 的文案回落到键名 {k}，说明表里缺这条");
        }
    }
}
