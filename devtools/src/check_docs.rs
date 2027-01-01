//! 文档索引 / 链接 / 历史标记 / 来源引用校验（`devtools check-docs`）。
//!
//! 规则（离线、只读、毫秒级；本地 `make check-docs` 与 CI 共用）：
//! - **R1 覆盖**：`docs/*.md`（除 `README.md`）与 `docs/design/*.md` 必须在 `docs/README.md` 中有相对链接；
//! - **R2 链接**：`docs/README.md` 中所有相对 `.md` 链接的目标必须存在；
//! - **R3 历史互证**：索引表里标记「历史」的文档，正文前 12 行必须含「历史」字样；
//! - **R4 来源引用**：`docs/TECH-DEBT.md` 反引号内带目录前缀的 `*.md` 路径必须存在。
//!
//! 用法：`devtools check-docs [--repo <dir>]`；退出码 0 = 通过，1 = 有违规，2 = 用法错误。

use std::path::{Path, PathBuf};

use crate::util::repo_root;

pub fn run(args: &[String]) -> i32 {
    let mut root: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("check-docs: --repo requires a path");
                    return 2;
                };
                root = Some(PathBuf::from(v));
            }
            other => {
                eprintln!("check-docs: unknown argument {other}");
                return 2;
            }
        }
        i += 1;
    }
    let repo = root.unwrap_or_else(repo_root);
    let docs_dir = repo.join("docs");
    let index_path = docs_dir.join("README.md");
    let Ok(index) = std::fs::read_to_string(&index_path) else {
        println!("check-docs: R0 docs/README.md missing");
        return 1;
    };
    let violations = check(&repo, &docs_dir, &index);
    if violations.is_empty() {
        println!("check-docs: OK");
        return 0;
    }
    for v in &violations {
        println!("check-docs: {v}");
    }
    println!("check-docs: {} violation(s)", violations.len());
    1
}

/// 索引里是否链接了 `docs/<rel>`（接受 `](./rel)` 与 `](rel)` 两种写法）。
fn index_links(index: &str, rel: &str) -> bool {
    let a = format!("](./{rel})");
    let b = format!("]({rel})");
    index.lines().any(|l| l.contains(&a) || l.contains(&b))
}

/// 提取一行里所有 markdown 链接目标 `](...)`。
fn link_targets(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(pos) = rest.find("](") {
        let after = &rest[pos + 2..];
        let Some(end) = after.find(')') else { break };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

/// 提取一行里所有反引号内片段。
fn backtick_spans(line: &str) -> Vec<&str> {
    line.split('`').skip(1).step_by(2).collect()
}

/// 把 `docs/` 下的相对链接目标规范化成仓库相对路径；越出仓库返回 `None`。
fn normalize_docs_target(target: &str) -> Option<String> {
    let path = target.split('#').next().unwrap_or(target);
    if !path.ends_with(".md") {
        return None;
    }
    let mut parts: Vec<&str> = vec!["docs"];
    let normalized = path.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn check(repo: &Path, docs_dir: &Path, index: &str) -> Vec<String> {
    let mut v = Vec::new();

    // R1：docs/*.md（除 README）与 docs/design/*.md 全部被索引收录。
    let mut listed: Vec<(String, String)> = Vec::new(); // (rel-to-docs, abs style)
    if let Ok(rd) = std::fs::read_dir(docs_dir) {
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_file()
                && p.extension().and_then(|x| x.to_str()) == Some("md")
                && p.file_name().and_then(|x| x.to_str()) != Some("README.md")
            {
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                listed.push((name, "docs".into()));
            }
        }
    }
    let design_dir = docs_dir.join("design");
    if let Ok(rd) = std::fs::read_dir(&design_dir) {
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("md") {
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                listed.push((format!("design/{name}"), "docs".into()));
            }
        }
    }
    for (rel, dir) in &listed {
        if !index_links(index, rel) {
            v.push(format!("R1 docs/README.md 未收录 {dir}/{rel}"));
        }
    }
    // 说明：`docs/design/*.md` 的 `rel` 已含 `design/`，`dir` 为 `docs` 前缀。

    // R2 + R3：索引内的相对 .md 链接必须存在；标「历史」的行要求正文前 12 行含「历史」。
    for (lineno, line) in index.lines().enumerate() {
        for target in link_targets(line) {
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
                || target.starts_with('#')
            {
                continue;
            }
            let Some(rel) = normalize_docs_target(target) else {
                continue;
            };
            let abs = repo.join(&rel);
            if !abs.is_file() {
                v.push(format!(
                    "R2 docs/README.md:{} 链接目标不存在: {target}",
                    lineno + 1
                ));
                continue;
            }
            if line.contains("历史") {
                let head: String = std::fs::read_to_string(&abs)
                    .unwrap_or_default()
                    .lines()
                    .take(12)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !head.contains("历史") {
                    v.push(format!(
                        "R3 {rel} 索引标「历史」但正文前 12 行无「历史」标记"
                    ));
                }
            }
        }
    }

    // R4：TECH-DEBT.md 反引号内的仓库相对 .md 引用必须存在。
    let debt = docs_dir.join("TECH-DEBT.md");
    if let Ok(text) = std::fs::read_to_string(&debt) {
        for (lineno, line) in text.lines().enumerate() {
            for span in backtick_spans(line) {
                let s = span.trim();
                if s.contains('/') && s.ends_with(".md") {
                    let rel = s.trim_start_matches("./");
                    if !repo.join(rel).is_file() {
                        v.push(format!(
                            "R4 docs/TECH-DEBT.md:{} 引用文件不存在: {s}",
                            lineno + 1
                        ));
                    }
                }
            }
        }
    }

    v
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRepo(PathBuf);

    impl TempRepo {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!(
                "kf-check-docs-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(p.join("docs/design")).unwrap();
            Self(p)
        }

        fn write(&self, rel: &str, content: &str) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, content).unwrap();
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run_check(t: &TempRepo) -> Vec<String> {
        let index = std::fs::read_to_string(t.0.join("docs/README.md")).unwrap();
        check(&t.0, &t.0.join("docs"), &index)
    }

    #[test]
    fn clean_tree_passes() {
        let t = TempRepo::new("clean");
        t.write("docs/README.md", "| [A.md](./A.md) | **权威** | x |\n");
        t.write("docs/A.md", "# A\n");
        assert!(run_check(&t).is_empty(), "{:?}", run_check(&t));
    }

    #[test]
    fn r1_reports_unindexed_doc() {
        let t = TempRepo::new("r1");
        t.write("docs/README.md", "| [A.md](./A.md) | x |\n");
        t.write("docs/A.md", "# A\n");
        t.write("docs/B.md", "# B\n");
        t.write("docs/design/D.md", "# D\n");
        let v = run_check(&t);
        assert!(
            v.iter()
                .any(|x| x.contains("R1") && x.contains("docs/B.md")),
            "{v:?}"
        );
        assert!(
            v.iter()
                .any(|x| x.contains("R1") && x.contains("docs/design/D.md")),
            "{v:?}"
        );
    }

    #[test]
    fn r2_reports_broken_link() {
        let t = TempRepo::new("r2");
        t.write("docs/README.md", "| [X](./missing.md) | x |\n");
        let v = run_check(&t);
        assert!(
            v.iter()
                .any(|x| x.contains("R2") && x.contains("missing.md")),
            "{v:?}"
        );
    }

    #[test]
    fn r3_requires_history_mark_when_indexed_as_history() {
        let t = TempRepo::new("r3");
        t.write("docs/README.md", "| [A.md](./A.md) | 历史 | x |\n");
        t.write("docs/A.md", "# A\n正文\n");
        // R3 期望：索引标历史而正文无历史标记 → 违规
        let v = run_check(&t);
        assert!(
            v.iter()
                .any(|x| x.contains("R3") && x.contains("docs/A.md")),
            "{v:?}"
        );
        t.write("docs/A.md", "# A\n> 历史文档：x\n");
        assert!(run_check(&t).is_empty(), "{:?}", run_check(&t));
    }

    #[test]
    fn r4_reports_missing_tech_debt_source() {
        let t = TempRepo::new("r4");
        t.write(
            "docs/README.md",
            "| [TECH-DEBT.md](./TECH-DEBT.md) | x |\n| [ok.md](./ok.md) | x |\n",
        );
        t.write(
            "docs/TECH-DEBT.md",
            "来源：`docs/design/nope.md` 与 `docs/ok.md`\n",
        );
        t.write("docs/ok.md", "# ok\n");
        let v = run_check(&t);
        assert!(
            v.iter()
                .any(|x| x.contains("R4") && x.contains("docs/design/nope.md")),
            "{v:?}"
        );
        assert!(!v.iter().any(|x| x.contains("docs/ok.md")), "{v:?}");
    }
}
