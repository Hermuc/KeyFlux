//! 把 bundled（官方）插件同步进 `<OutDir>/data/plugins`，再执行 tombstone 清单 ——
//! 原 `tools/sync-plugins.ps1` 的 Rust 移植。
//!
//! tombstone（`config.options.plugins.removed`，2026-10-02 P4）：任何被用户删除的 bundled
//! 插件目录在复制**之后**再删掉，令"用户删了"胜过"随包出货"。
//!
//! 复制语义与 Makefile sync-plugins 的内联 robocopy 一致：**无 /MIR** —— 只增/改，绝不动
//! 用户导入的插件。退出码：0 = 成功（含无 config.json / config 不可读）；1 = 源缺失或 robocopy 失败。

use std::fs;
use std::path::{Path, PathBuf};

use crate::util::{repo_root, robocopy_ok, run_robocopy};

/// CLI 入口。`args` 第一个非旗标即 `-OutDir`（必填）。
pub fn run(args: &[String]) -> i32 {
    let mut out_dir: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-OutDir" | "--out-dir" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    out_dir = Some(v.clone());
                }
            }
            other => {
                if out_dir.is_none() {
                    out_dir = Some(other.to_string());
                }
            }
        }
        i += 1;
    }
    let Some(out_dir) = out_dir else {
        eprintln!("usage: devtools sync-plugins -OutDir <dir>");
        return 1;
    };

    let repo = repo_root();
    let src = repo.join("plugins/examples");
    let out = PathBuf::from(&out_dir);
    let dst = out.join("data/plugins");

    if !src.is_dir() {
        eprintln!("[FAIL] bundled plugin source not found: {}", src.display());
        return 1;
    }
    if fs::create_dir_all(&dst).is_err() {
        eprintln!("[FAIL] 无法创建目标目录: {}", dst.display());
        return 1;
    }

    // 🔴 只同步 **bundled** 插件（2026-12-05 审查发现的口径分叉）：
    //   原实现用 robocopy /E **全量复制** plugins/examples，不看 bundled；
    //   而 `list_plugin_dirs`（check-plugin-mirror 与 sync-plugin-mirror 用）
    //   已经按 bundled 过滤。于是 examples 下一旦出现 `bundled: false` 的
    //   插件，门禁会绿（把它排除），但真正的部署仍把它复制进生产树。
    //
    //   改成逐个复制 bundled 目录，两条路径共用同一份判定。
    let ids = list_plugin_dirs(&src);
    if ids.is_empty() {
        eprintln!("[FAIL] plugins/examples 下没有可同步的 bundled 插件");
        return 1;
    }
    // robocopy 退出码 0-7 为成功（位标志）；>= 8 为失败。
    for id in &ids {
        if let Err(error) = sync_plugin_dir(&src, &dst, id) {
            eprintln!("[FAIL] {error}");
            return 1;
        }
    }

    // --- tombstone：删除用户已删的 bundled 插件 ---
    let config_path = out.join("data/config.json");
    if !config_path.is_file() {
        println!("[ok] sync-plugins done (no config.json, no tombstones)");
        return 0;
    }

    let removed: Vec<String> = match fs::read_to_string(&config_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    {
        Some(v) => v
            .get("options")
            .and_then(|o| o.get("plugins"))
            .and_then(|p| p.get("removed"))
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        None => {
            println!("[warn] config.json unreadable, tombstones skipped");
            return 0;
        }
    };

    for id in &removed {
        if id.trim().is_empty() {
            continue;
        }
        let dir = dst.join(id);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(&dir);
            println!("[tombstone] removed bundled plugin: {id}");
        }
    }

    println!("[ok] sync-plugins done");
    0
}

// ═══════════════════════════════════════════════════════════════
// 合法插件目录枚举（P0）
// ═══════════════════════════════════════════════════════════════

/// 同步一个 bundled 插件目录；Rust 源码/构建目录不进部署树。
fn sync_plugin_dir(src: &Path, dst: &Path, id: &str) -> Result<(), String> {
    let src_s = src.join(id).to_string_lossy().into_owned();
    let dst_s = dst.join(id).to_string_lossy().into_owned();
    let code = run_robocopy(&[
        &src_s,
        &dst_s,
        "/E",
        "/XD",
        "target",
        "src",
        "/XF",
        "Cargo.toml",
        "Cargo.lock",
        "/NFL",
        "/NDL",
        "/NJH",
        "/NJS",
    ])
    .map_err(|e| format!("robocopy {id}: {e}"))?;
    if !robocopy_ok(code) {
        return Err(format!("robocopy {id} exit {code}"));
    }
    Ok(())
}

/// 插件 ID 的合法性规则 —— 与 `config-ui-reactor/src/generator/plugins.rs` 的
/// `ids::lower_ident(id, Some(32))` 保持一致：`^[a-z][a-z0-9_]{0,31}$`。
///
/// # 为什么要有单一真源
///
/// 2026-12-03 实测：`make sync-plugin-mirror` 曾把两个插件 ID 硬编码在 Makefile 里，
/// 而 `check-plugins-mirror` 是 `diff` 全目录比对 ⇒ 新增第三个插件后 check 报红，
/// 但修复命令不处理它，反报 "mirror still out of sync" —— 死锁，无路可走。
///
/// 现在两侧共用本函数，口径不可能再分叉。
pub fn is_valid_plugin_id(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    // 首字符必须是 a-z（不接受大写、数字、下划线）。
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    // 其余只允许 a-z 0-9 _。
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// 枚举 `root` 下的**合法插件目录名**（升序）。
///
/// 判据（三条全满足）：
///   1. 是目录
///   2. 目录内含 `plugin.json`（无清单的不是插件，可能是 `bin/` 之类）
///   3. 目录名满足 [`is_valid_plugin_id`]
///
/// # 为什么不看 `plugin.json` 里的 `id` 字段
///
/// 目录名才是磁盘上的真实标识 —— 镜像同步、robocopy 目标路径都按目录名走。
/// 清单里的 `id` 由加载期校验，与本函数无关。
///
/// 返回升序，令输出稳定（目录遍历顺序不保证）。
pub fn list_plugin_dirs(root: &std::path::Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| e.path().join("plugin.json").is_file())
        // 🔴 目录名与 manifest.id 必须一致 —— 引擎按 manifest.id 拼脚本路径，
        //    不一致时插件静默失败。镜像同步也跳过它，让问题在源头暴露。
        .filter(|e| dir_matches_manifest_id(&e.path()).is_ok())
        // 🔴 只同步 **bundled**（官方随包）插件。
        //
        // 本模块文档第一行就写着「把 bundled（官方）插件同步进 <OutDir>/data/plugins」，
        // 但 2026-12-05 之前这里**没有实现这个判定** —— 于是用户/探针插件
        // （如 `zz_trans`，`bundled: false`）也被算进镜像，导致 `check-plugin-mirror` 报
        // `missing in target: zz_trans` 的假红。
        .filter(|e| is_bundled_plugin(&e.path()))
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|name| is_valid_plugin_id(name))
        .collect();
    ids.sort();
    ids
}

/// 该插件目录是否声明 `"bundled": true`。
///
/// # 缺失字段按 `true` 处理
///
/// `bundled` 是后加的字段（早期清单没有）。把「缺失」当 `false` 会让
/// **所有老插件突然退出镜像同步** —— 那是比假红严重得多的静默故障。
/// 所以只有**显式** `false` 才排除。
fn is_bundled_plugin(dir: &std::path::Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join("plugin.json")) else {
        return false; // 读不到清单的目录前面已被过滤掉, 这里只是兜底
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    v.get("bundled").and_then(|b| b.as_bool()).unwrap_or(true)
}

/// 目录名与 `plugin.json` 的 `id` 是否一致。
///
/// # 为什么要检查
///
/// 引擎的 `run_entry` 用 `plugins_dir.join(manifest.id).join(entry.file)`
/// 拼脚本路径。两者不一致时路径指向不存在的目录 ⇒ 插件静默失败。
///
/// 设置面板（`config-ui-reactor` 的 `read_manifest`）早已校验这条；
/// 引擎侧 2026-12-04 才补上。镜像同步若不同步校验，会把一个
/// **引擎加载不了的目录**复制过去，让问题在更晚的阶段才暴露。
pub fn dir_matches_manifest_id(dir: &std::path::Path) -> Result<(), String> {
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let manifest_path = dir.join("plugin.json");
    let Ok(text) = fs::read_to_string(&manifest_path) else {
        return Err(format!("读不到 {}", manifest_path.display()));
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Err("plugin.json 不是合法 JSON".to_string());
    };
    let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
        return Err("plugin.json 缺少 id".to_string());
    };
    if id != dir_name {
        return Err(format!("目录名 {dir_name:?} 与 manifest id {id:?} 不一致"));
    }
    Ok(())
}

// ── CLI：枚举合法插件目录 ─────────────────────────────────────

/// `devtools list-plugin-dirs [<root>]` —— 每行一个合法插件目录名（升序）。
///
/// 供 `make sync-plugin-mirror` 消费：Makefile 不再硬编码任何 ID。
/// 默认 root = `plugins/examples`（相对仓库根）。
pub fn run_list(args: &[String]) -> i32 {
    let root = match args.first() {
        Some(p) => PathBuf::from(p),
        None => repo_root().join("plugins/examples"),
    };
    if !root.is_dir() {
        eprintln!("[FAIL] plugin root not found: {}", root.display());
        return 1;
    }
    let ids = list_plugin_dirs(&root);
    if ids.is_empty() {
        eprintln!("[FAIL] no valid plugin under {}", root.display());
        return 1;
    }
    for id in &ids {
        println!("{id}");
    }
    0
}

// ── CLI：校验镜像是否一致 ─────────────────────────────────────

/// `devtools check-plugin-mirror [<src> <dst>]` —— 校验 `dst` 与 `src` 的**合法插件目录**一致。
///
/// # 与 `diff -rq` 的区别
///
/// `diff` 比对整个目录树，会把「无 plugin.json 的目录」「ID 非法的目录」也算作差异，
/// 于是 sync（只同步合法插件）之后 check 仍然报红 —— 口径不一致。
/// 本函数只比对 [`list_plugin_dirs`] 的结果，与 sync 完全同源。
///
/// 退出码：0 = 一致；1 = 有差异（逐条打印）。
pub fn run_check(args: &[String]) -> i32 {
    let repo = repo_root();
    let src = args
        .first()
        .map_or_else(|| repo.join("plugins/examples"), PathBuf::from);
    let dst = args
        .get(1)
        .map_or_else(|| repo.join("data/plugins"), PathBuf::from);

    if !src.is_dir() {
        eprintln!("[FAIL] source not found: {}", src.display());
        return 1;
    }
    if !dst.is_dir() {
        eprintln!("[FAIL] target not found: {}", dst.display());
        return 1;
    }

    let want = list_plugin_dirs(&src);
    let got = list_plugin_dirs(&dst);

    let mut bad = 0usize;
    for id in &want {
        if !got.contains(id) {
            eprintln!("  missing in target: {id}");
            bad += 1;
        }
    }
    for id in &got {
        if !want.contains(id) {
            eprintln!("  extra in target: {id}");
            bad += 1;
        }
    }

    if bad > 0 {
        eprintln!("[FAIL] plugin mirror drift ({bad} difference(s))");
        eprintln!("  fix: make sync-plugin-mirror");
        return 1;
    }
    println!("[ok] plugin mirror in sync ({} plugin(s))", want.len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缺 -OutDir ⇒ usage + exit 1。
    #[test]
    fn missing_outdir_fails() {
        assert_eq!(run(&[]), 1);
    }

    #[test]
    fn robocopy_convention() {
        assert!(robocopy_ok(0));
        assert!(robocopy_ok(7));
        assert!(!robocopy_ok(8));
    }
    // ── P1：合法插件目录枚举的回归测试 ───────────────────────────

    /// 建一个临时插件根目录，按 `specs` 造子目录。
    ///
    /// `specs` 每项：`(目录名, 是否写 plugin.json)`。
    fn tmp_root(tag: &str, specs: &[(&str, bool)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("kf-plugin-probe-{tag}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (name, with_manifest) in specs {
            let d = root.join(name);
            fs::create_dir_all(&d).unwrap();
            if *with_manifest {
                // 🔴 plugin.json 必须写**与目录名一致**的 id ——
                //    list_plugin_dirs 会校验一致性（见 dir_matches_manifest_id）。
                fs::write(d.join("plugin.json"), format!(r#"{{"id":"{name}"}}"#)).unwrap();
            }
        }
        root
    }

    /// 三条判据的正反例 —— 与 `plugins.rs:358` 的 ID 规则对齐。
    #[test]
    fn plugin_id_rule_matches_generator() {
        for ok in ["a", "abc", "a1", "a_b", "quick_switch", "everything_search"] {
            assert!(is_valid_plugin_id(ok), "应合法: {ok}");
        }
        // 反例：大写开头、数字开头、下划线开头、含连字符/点/空格、空、超长。
        for bad in ["BadName", "1abc", "_probe", "a-b", "a.b", "a b", ""] {
            assert!(!is_valid_plugin_id(bad), "应非法: {bad:?}");
        }
        // 32 字符是上限（含），33 超限。
        assert!(is_valid_plugin_id(&"a".repeat(32)));
        assert!(!is_valid_plugin_id(&"a".repeat(33)));
    }

    /// 🔴 核心回归：新增插件必须被枚举到，非插件目录必须被跳过。
    ///
    /// 这直接守住 2026-12-03 的死锁：硬编码 ID 时，新增的插件永远不被 sync 处理。
    #[test]
    fn lists_only_valid_plugin_dirs() {
        let root = tmp_root(
            "mixed",
            &[
                ("alpha", true),       // 合法插件
                ("beta_two", true),    // 合法插件（带下划线）
                ("nomanifest", false), // 无 plugin.json → 跳过
                ("BadName", true),     // 大写开头 → 跳过
                ("_probe", true),      // 下划线开头 → 跳过
                ("has-dash", true),    // 含连字符 → 跳过
            ],
        );
        let got = list_plugin_dirs(&root);
        assert_eq!(got, vec!["alpha", "beta_two"], "只应枚举合法插件，且升序");
        let _ = fs::remove_dir_all(&root);
    }

    /// 空目录（零个子目录）→ 返回空，不 panic。
    #[test]
    fn empty_root_yields_empty_list() {
        let root = tmp_root("empty", &[]);
        assert!(list_plugin_dirs(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// 根目录不存在 → 返回空，不 panic。
    #[test]
    fn missing_root_yields_empty_list() {
        let ghost = std::env::temp_dir().join("kf-plugin-probe-does-not-exist");
        let _ = fs::remove_dir_all(&ghost);
        assert!(list_plugin_dirs(&ghost).is_empty());
    }

    /// 嵌套目录：只认**第一层**子目录，不递归。
    ///
    /// 理由：插件目录是扁平的（`data/plugins/<id>/`），递归会把插件内部的
    /// `lua/`、`bin/` 误当成插件。
    #[test]
    fn does_not_recurse_into_nested_dirs() {
        let root = tmp_root("nested", &[("outer", true)]);
        // 在 outer 内部再造一个「看起来像插件」的目录
        let inner = root.join("outer").join("inner");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("plugin.json"), r#"{"id":"inner"}"#).unwrap();

        assert_eq!(list_plugin_dirs(&root), vec!["outer"], "不该递归到 inner");
        let _ = fs::remove_dir_all(&root);
    }

    /// 新增一个插件后，枚举结果必须包含它 —— 这就是死锁的回归点。
    #[test]
    fn adding_a_plugin_is_picked_up() {
        let root = tmp_root("grow", &[("first", true)]);
        assert_eq!(list_plugin_dirs(&root), vec!["first"]);

        // 模拟「第二个 agent 新增了一个插件」
        let d = root.join("second");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("plugin.json"), r#"{"id":"second"}"#).unwrap();

        assert_eq!(
            list_plugin_dirs(&root),
            vec!["first", "second"],
            "新增插件必须被枚举到，否则 sync 永远漏掉它（2026-12-03 死锁）"
        );
        let _ = fs::remove_dir_all(&root);
    }
    /// 目录名与 manifest.id 不一致 ⇒ 不算合法插件。
    ///
    /// # 守的是什么
    ///
    /// 引擎 `run_entry` 用 `plugins_dir.join(manifest.id).join(entry.file)`
    /// 拼脚本路径。目录名与 id 不一致时路径指向不存在的目录 ⇒ 插件静默失败。
    ///
    /// 实测（2026-12-04）：目录 `dirname_probe/` + id `different_id`：
    ///   failed = [("different_id", "入口执行失败")]
    ///
    /// 多 agent 并行开发时最容易踩：一人写目录名、一人写 id，各自都「看起来对」。
    #[test]
    fn dir_name_must_match_manifest_id() {
        let root = tmp_root("idmatch", &[]);

        // 一致：合法
        let ok = root.join("good_plugin");
        fs::create_dir_all(&ok).unwrap();
        fs::write(ok.join("plugin.json"), r#"{"id":"good_plugin"}"#).unwrap();
        assert!(dir_matches_manifest_id(&ok).is_ok(), "一致时应通过");

        // 不一致：拒绝
        let bad = root.join("wrong_dir");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("plugin.json"), r#"{"id":"different_id"}"#).unwrap();
        let e = dir_matches_manifest_id(&bad).unwrap_err();
        assert!(e.contains("不一致"), "错误应说明不一致：{e}");

        // 枚举时跳过不一致的
        let ids = list_plugin_dirs(&root);
        assert_eq!(ids, vec!["good_plugin"], "不一致的目录应被跳过");

        let _ = fs::remove_dir_all(&root);
    }
}
