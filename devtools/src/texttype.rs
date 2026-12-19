//! 文本特征双端一致性对账 —— 原 `tools/texttype_conformance.py` 的 **Rust 移植**。
//!
//! 内置文本特征 (url/path/magnet/bilibili/plain) 的**取值与顺序**由两处独立声明承载：
//! * 面板镜像：`config-ui-reactor/src/services/selected_action.rs` 的 `TEXT_TYPES`；
//! * 运行时：`kf-core/src/textmatch.rs` 的 `SPECS` 注册表与 `match_text_type` 命中逻辑。
//!
//! 两处靠共享向量 `testdata/text_types.json` 钉死。本工具把契约变成可执行断言。
//!
//! # 🔴 2026-12-01：运行时侧从 AHK 换成 Rust
//!
//! 原实现解析 `bin/lib/rules/SelectedAction.ahk`（AHK 注册表），并从 AHK 源
//! 逐字提取 `MatchTextType` 函数体、起 `AutoHotkey64.exe` 探针求值。
//! AHK 引擎退场后这两个文件都删了 —— 但**对账这件事仍然必要**：
//! 面板（用户看到的顺序）与引擎（实际命中判定）必须一致。
//!
//! 运行时侧换成 `kf-core/src/textmatch.rs::SPECS`，它是 AHK `MatchTextType`
//! 的 Rust 替代者（该文件注释明确写了「由 devtools texttype-conformance 对账」）。
//!
//! 校验分两层：
//! 1. **静态对账**：解析两侧注册表，逐项比对 value 与顺序，并断言与向量
//!    `types` 完全一致；兜底特征唯一且居末。
//! 2. **向量自洽**：`cases` 的 `expectTypes` 只引用已知特征、兜底 `plain`
//!    不与其他特征并列；命中求值由 `kf-core/src/textmatch.rs` 单测覆盖
//!    （devtools 刻意不依赖 kf-core，保持 CI 闸门秒级构建）。
//!
//! 退出码：0 = 全过；1 = 注册表/向量失配；2 = 基础设施错误（文件缺失 / 解析失败）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

const RUST_SRC: &str = "config-ui-reactor/src/services/selected_action.rs";
/// 运行时侧注册表 —— AHK `SelectedAction.ahk` 的 Rust 替代者。
const RUNTIME_SRC: &str = "kf-core/src/textmatch.rs";
const VECTOR: &str = "testdata/text_types.json";

/// 面板侧的一行：`("url", "1059")`。
fn re_rust_row() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"\("([a-z]+)",\s*"(\d+)"\)"#).expect("rust row regex"))
}

/// 运行时侧的一个 `FeatureSpec { value: "url", named: true }`。
fn re_spec_block() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r#"value:\s*"([a-z]+)",\s*named:\s*(true|false)"#).expect("spec regex")
    })
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// 解析面板 `TEXT_TYPES` 的取值序列。
fn parse_rust_registry(repo: &Path) -> Option<Vec<String>> {
    let text = read_text(&repo.join(RUST_SRC.replace('/', std::path::MAIN_SEPARATOR_STR)))?;
    let start = text.find("pub const TEXT_TYPES")?;
    let tail = &text[start..];
    let end = tail.find("];")?;
    let block = &tail[..end];
    let values: Vec<String> = re_rust_row()
        .captures_iter(block)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect();
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

/// 运行时侧注册表：`(value, named)`。
fn parse_runtime_registry(repo: &Path) -> Option<Vec<(String, bool)>> {
    let text = read_text(&repo.join(RUNTIME_SRC.replace('/', std::path::MAIN_SEPARATOR_STR)))?;
    let start = text.find("pub const SPECS")?;
    let tail = &text[start..];
    let end = tail.find("];")?;
    let block = &tail[..end];
    let rows: Vec<(String, bool)> = re_spec_block()
        .captures_iter(block)
        .filter_map(|c| {
            let v = c.get(1)?.as_str().to_string();
            let named = c.get(2)?.as_str() == "true";
            Some((v, named))
        })
        .collect();
    if rows.is_empty() { None } else { Some(rows) }
}

pub fn run(_args: &[String]) -> i32 {
    let repo = PathBuf::from(".");
    let repo = fs::canonicalize(&repo).unwrap_or(repo);

    for rel in [RUST_SRC, RUNTIME_SRC, VECTOR] {
        let p = repo.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !p.is_file() {
            println!("[FAIL] 缺少文件: {rel}");
            return 2;
        }
    }

    let doc: serde_json::Value =
        match read_text(&repo.join(VECTOR.replace('/', std::path::MAIN_SEPARATOR_STR)))
            .and_then(|t| serde_json::from_str(&t).ok())
        {
            Some(v) => v,
            None => {
                println!("[FAIL] 向量文件无法解析: {VECTOR}");
                return 2;
            }
        };
    let types: Vec<String> = doc["types"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut failures: Vec<String> = Vec::new();

    // ---- 1. 注册表静态对账 ----
    match parse_rust_registry(&repo) {
        None => failures.push(format!("未能从 {RUST_SRC} 解析出任何注册表项")),
        Some(vals) if vals != types => {
            failures.push(format!("面板镜像取值/顺序 {vals:?} ≠ 向量 types {types:?}"))
        }
        Some(_) => {}
    }

    let runtime_rows = parse_runtime_registry(&repo);
    match &runtime_rows {
        None => failures.push(format!("未能从 {RUNTIME_SRC} 解析出 SPECS 注册表")),
        Some(rows) => {
            let vals: Vec<String> = rows.iter().map(|(v, _)| v.clone()).collect();
            if vals != types {
                failures.push(format!(
                    "运行时 SPECS 取值/顺序 {vals:?} ≠ 向量 types {types:?}"
                ));
            }
            // 结构性不变量：兜底项唯一且居末
            let fallbacks: Vec<String> = rows
                .iter()
                .filter(|(_, named)| !named)
                .map(|(v, _)| v.clone())
                .collect();
            let expected = types.last().cloned().unwrap_or_default();
            if fallbacks != vec![expected.clone()] {
                failures.push(format!(
                    "兜底特征必须唯一且居末, 实际 = {fallbacks:?} (types 末位 {expected:?})"
                ));
            }
        }
    }

    if !failures.is_empty() {
        for f in &failures {
            println!("[FAIL] {f}");
        }
        return 1;
    }
    println!(
        "[OK] 注册表静态对账: {} 项, 顺序 {}",
        types.len(),
        types.join(" / ")
    );

    check_vector_consistency(&doc, &types)
}

/// 断言向量用例自洽：`expectTypes` 只引用已知特征，兜底 `plain` 不与他人并列。
///
/// # 为什么只查自洽性、不自己求值
///
/// 求值实现 = `kf-core::textmatch::match_text_type`。devtools 刻意不依赖
/// kf-core（见 Cargo.toml：保持轻量，让 CI 闸门 job 秒级构建）。
/// 「源码级提取 + 自己求值」等于把命中逻辑抄一遍，抄错就失去对账意义 ——
/// 所以真正的命中判定交给 `textmatch` 自己的 18 个单测，这里只保证
/// **向量与特征表不脱节**（有人加了新特征却忘了更新向量，或反之）。
fn check_vector_consistency(doc: &serde_json::Value, types: &[String]) -> i32 {
    let cases = doc["cases"].as_array().cloned().unwrap_or_default();
    let type_set: std::collections::HashSet<&String> = types.iter().collect();
    let mut diffs: Vec<String> = Vec::new();
    for (ci, case) in cases.iter().enumerate() {
        let expected: Vec<String> = case["expectTypes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for e in &expected {
            if !type_set.contains(e) {
                diffs.push(format!("用例#{} 的 expectTypes 含未知特征 {e:?}", ci + 1));
            }
        }
        // plain 是兜底（"其余都不命中"），不该与其他特征并列。
        if expected.len() > 1 && expected.iter().any(|e| e == "plain") {
            diffs.push(format!(
                "用例#{} 把兜底 plain 与其他特征并列: {expected:?}",
                ci + 1
            ));
        }
    }
    if !diffs.is_empty() {
        for d in diffs.iter().take(20) {
            println!("[FAIL] 向量自洽性: {d}");
        }
        return 1;
    }
    println!(
        "[OK] 向量自洽性: {} 用例的 expectTypes 均落在 {} 个特征内",
        cases.len(),
        types.len()
    );
    0
}
