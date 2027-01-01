//! 结果排序（唯一真源）。
//!
//! 语义沿用原命令框排序实现（已迁入本模块）：
//! - 唯一真实行为信号为 `run_count`（第一阶段恒 0，按结构先验退化）；
//! - 其余为结构先验：exact / prefix / substr / 深度 / 长度 / 目录 / 噪声重罚；
//! - 稳定排序：同分保持原顺序；整数打分可复现；
//! - 噪声条目**不享受** run_count 与 prefix/substr 加分，只保留 exact（且仍扣噪声罚分）。

use crate::model::{is_noise, is_noise_name, Hit};

/// 运行次数权重（每次 +20，封顶 100 次 ⇒ 上限 2000）。
const W_RUN: i64 = 20;
const RUN_CAP: u32 = 100;
/// 文件名主干与检索词完全相同（忽略大小写）。
const W_EXACT: i64 = 3000;
/// 文件名主干以检索词开头。
const W_PREFIX: i64 = 1500;
/// 文件名主干包含检索词（可能匹配的是父路径）。
const W_SUBSTR: i64 = 400;
/// 路径每深一层扣分。
const W_DEPTH: i64 = 30;
/// 文件名每多一个字符扣分。
const W_LEN: i64 = 5;
/// 文件夹轻惩罚。
const W_DIR: i64 = 200;
/// 落在噪声目录内的重罚（低于 W_EXACT，高于 W_PREFIX + run_count）。
const W_NOISE: i64 = 2500;

/// 打分入参（热路径里 `name_fold`/`stem_fold` 由调用方复用缓冲预折叠）。
pub(crate) struct ScoreInput<'a> {
    pub name: &'a str,
    pub depth: u32,
    pub run_count: u32,
    pub is_dir: bool,
    pub noise: bool,
    pub name_fold: &'a str,
    pub stem_fold: &'a str,
}

/// 单个命中项的打分。`query` 必须已归一（小写、去标点空白后的折叠形式）。
pub fn score(hit: &Hit, folded_query: &str) -> i64 {
    let name_fold = fold(&hit.name);
    let stem_fold = stem_fold(&hit.name);
    let inp = ScoreInput {
        name: &hit.name,
        depth: hit.path.matches('\\').count() as u32,
        run_count: hit.run_count,
        is_dir: hit.is_dir,
        noise: is_noise(&hit.path) || is_noise_name(&hit.name),
        name_fold: &name_fold,
        stem_fold: &stem_fold,
    };
    score_parts(&inp, folded_query)
}

/// 打分的核心（见 [`ScoreInput`]）。
pub(crate) fn score_parts(inp: &ScoreInput<'_>, folded_query: &str) -> i64 {
    if folded_query.is_empty() {
        return 0;
    }
    let is_noise = inp.noise || is_noise_name(inp.name);
    let mut s = 0i64;

    if !is_noise {
        s += i64::from(inp.run_count.min(RUN_CAP)) * W_RUN;
    }

    if inp.stem_fold == folded_query || inp.name_fold == folded_query {
        s += W_EXACT;
    } else if !is_noise {
        // 与匹配口径一致：用折叠形式（小写、去标点空白）判定 prefix/substr。
        if inp.name_fold.starts_with(folded_query) {
            s += W_PREFIX;
        } else if inp.name_fold.contains(folded_query) {
            s += W_SUBSTR;
        }
    }

    s -= i64::from(inp.depth.min(255)) * W_DEPTH;
    s -= i64::try_from(inp.name.chars().count()).unwrap_or(0) * W_LEN;
    if inp.is_dir {
        s -= W_DIR;
    }
    if is_noise {
        s -= W_NOISE;
    }
    s
}

/// 就地稳定排序（同分保持原顺序；测试用辅助）。
#[cfg(test)]
fn rank(hits: &mut Vec<Hit>, query: &str) {
    let q = fold(query);
    if q.trim().is_empty() {
        return;
    }
    let mut scored: Vec<(i64, usize)> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| (score(h, &q), i))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    let order: Vec<usize> = scored.into_iter().map(|(_, i)| i).collect();
    if order.iter().enumerate().all(|(pos, &orig)| pos == orig) {
        return;
    }
    let mut slots: Vec<Option<Hit>> = hits.drain(..).map(Some).collect();
    for src in order {
        if let Some(h) = slots[src].take() {
            hits.push(h);
        }
    }
}

/// 折叠：小写 + 去掉标点与空白，用于「忽略标点/空白」匹配与排序。
pub fn fold(s: &str) -> String {
    let mut out = String::new();
    fold_into(s, &mut out);
    out
}

/// 折叠写入复用缓冲（与 `fold` 同语义；查询热路径逐条复用，不分配）。
pub fn fold_into(s: &str, out: &mut String) {
    out.clear();
    for c in s.chars() {
        if is_separator(c) {
            continue;
        }
        for lc in c.to_lowercase() {
            out.push(lc);
        }
    }
}

/// 文件名主干切片（去掉最后一个扩展名）。
pub(crate) fn stem_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(pos) if pos > 0 => &name[..pos],
        _ => name,
    }
}

/// 文件名主干（去掉最后一个扩展名）折叠形式：`a.tar.gz` → `atar`。
pub fn stem_fold(name: &str) -> String {
    fold(stem_of(name))
}

/// 空白与 ASCII/Unicode 标点（目录分隔符、扩展名点号也视为分隔符）。
pub fn is_separator(c: char) -> bool {
    c.is_whitespace() || c.is_ascii_punctuation() || is_unicode_punct(c)
}

fn is_unicode_punct(c: char) -> bool {
    matches!(
        c,
        '\u{00A1}' | '\u{00AB}' | '\u{00B7}' | '\u{00BB}' | '\u{00BF}' | '\u{037E}' | '\u{0387}'
            | '\u{055A}'..='\u{055F}' | '\u{0589}' | '\u{058A}' | '\u{05BE}' | '\u{05C0}'
            | '\u{05C3}' | '\u{05C6}' | '\u{05F3}' | '\u{05F4}' | '\u{0609}' | '\u{060A}'
            | '\u{060C}' | '\u{060D}' | '\u{061B}' | '\u{061E}' | '\u{061F}' | '\u{066A}'..='\u{066D}'
            | '\u{06D4}' | '\u{0700}'..='\u{070D}' | '\u{07F7}'..='\u{07F9}' | '\u{0830}'..='\u{083E}'
            | '\u{0964}' | '\u{0965}' | '\u{0970}' | '\u{0DF4}' | '\u{0E4F}' | '\u{0E5A}'
            | '\u{0E5B}' | '\u{0F04}'..='\u{0F12}' | '\u{0F3A}'..='\u{0F3D}' | '\u{0F85}'
            | '\u{104A}' | '\u{104B}' | '\u{10FB}' | '\u{1361}'..='\u{1368}' | '\u{166D}'
            | '\u{166E}' | '\u{1680}' | '\u{16EB}'..='\u{16ED}' | '\u{1735}' | '\u{1736}'
            | '\u{17D4}'..='\u{17D6}' | '\u{17D8}'..='\u{17DA}' | '\u{1800}'..='\u{180A}'
            | '\u{1944}' | '\u{1945}' | '\u{1A1E}' | '\u{1A1F}' | '\u{1AA0}'..='\u{1AA6}'
            | '\u{1AA8}'..='\u{1AAD}' | '\u{1B5A}'..='\u{1B60}' | '\u{1BFC}'..='\u{1BFF}'
            | '\u{1C3B}'..='\u{1C3F}' | '\u{1C7E}' | '\u{1C7F}' | '\u{1CD3}' | '\u{2010}'..='\u{2027}'
            | '\u{2030}'..='\u{2043}' | '\u{2045}'..='\u{2051}' | '\u{2053}'..='\u{205E}'
            | '\u{207D}' | '\u{207E}' | '\u{208D}' | '\u{208E}' | '\u{2329}' | '\u{232A}'
            | '\u{2768}'..='\u{2775}' | '\u{27C5}' | '\u{27C6}' | '\u{27E6}'..='\u{27EF}'
            | '\u{2983}'..='\u{2998}' | '\u{29D8}'..='\u{29DB}' | '\u{29FC}' | '\u{29FD}'
            | '\u{2CF9}'..='\u{2CFC}' | '\u{2CFE}' | '\u{2CFF}' | '\u{2E00}'..='\u{2E2E}'
            | '\u{2E30}'..='\u{2E4F}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}'
            | '\u{3014}'..='\u{301F}' | '\u{3030}' | '\u{303D}' | '\u{30A0}' | '\u{30FB}'
            | '\u{FE30}'..='\u{FE52}' | '\u{FE54}'..='\u{FE61}' | '\u{FE63}' | '\u{FE68}'
            | '\u{FE6A}' | '\u{FE6B}' | '\u{FF01}'..='\u{FF03}' | '\u{FF05}'..='\u{FF0A}'
            | '\u{FF0C}'..='\u{FF0F}' | '\u{FF1A}' | '\u{FF1B}' | '\u{FF1F}' | '\u{FF20}'
            | '\u{FF3B}'..='\u{FF3D}' | '\u{FF3F}' | '\u{FF5B}' | '\u{FF5D}' | '\u{FF5F}'
            | '\u{FF60}' | '\u{FF61}'..='\u{FF65}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, path: &str, is_dir: bool) -> Hit {
        Hit {
            name: name.into(),
            path: path.into(),
            is_dir,
            run_count: 0,
        }
    }

    #[test]
    fn exact_beats_prefix_beats_substr() {
        let mut hits = vec![
            hit("xconfig.json", r"C:\x", false),
            hit("config.json", r"C:\x", false),
            hit("config-archive.zip", r"C:\x", false),
        ];
        rank(&mut hits, "config");
        assert_eq!(hits[0].name, "config.json", "prefix 且短名排第一");
        assert_eq!(hits[1].name, "config-archive.zip", "prefix 长名次之");
        assert_eq!(hits[2].name, "xconfig.json", "substr 应垫后");
        let mut hits = vec![
            hit("cfg.toml", r"C:\x", false),
            hit("cfg.json", r"C:\x", false),
        ];
        // 两条等长 prefix：平手保持原序。
        rank(&mut hits, "cfg");
        assert_eq!(hits[0].name, "cfg.toml");
    }

    #[test]
    fn depth_and_length_break_ties() {
        // 同 prefix、同长度 5：平手保持原顺序。
        let mut hits = vec![hit("cfg12", r"C:\x", false), hit("cfg34", r"C:\x", false)];
        rank(&mut hits, "cfg");
        assert_eq!(hits[0].name, "cfg12");
        // 更深路径扣分：同等条件下浅的在前。
        let mut hits = vec![
            hit("cfg12", r"C:\deep\a\b", false),
            hit("cfg34", r"C:\x", false),
        ];
        rank(&mut hits, "cfg");
        assert_eq!(hits[0].name, "cfg34");
    }

    #[test]
    fn noise_is_sunk_and_does_not_stack_prefix() {
        let mut hits = vec![
            hit("config-loader.js", r"D:\proj\node_modules\x", false),
            hit("my-config.json", r"D:\proj\src", false),
        ];
        hits[0].run_count = 100;
        rank(&mut hits, "config");
        assert_eq!(hits[0].name, "my-config.json");
    }

    #[test]
    fn exact_match_in_noise_still_can_win() {
        // exact 命中 + 噪声罚分（3000-2500）+ 深路径 = 远低于干净 prefix。
        let mut hits = vec![
            hit("myconfig", r"D:\proj\target\debug", false),
            hit("myconfig2", r"D:\proj\src", false),
        ];
        rank(&mut hits, "myconfig");
        assert_eq!(hits[0].name, "myconfig2");
        // 无更优干净条目时，噪声里的 exact 仍可排上。
        let mut hits = vec![
            hit("myconfig", r"D:\proj\target\debug", false),
            hit("other.txt", r"D:\proj\src", false),
        ];
        rank(&mut hits, "myconfig");
        assert_eq!(hits[0].name, "myconfig");
    }

    #[test]
    fn stable_for_equal_scores() {
        let mut hits = vec![
            hit("aab.txt", r"C:\x", false),
            hit("aac.txt", r"C:\x", false),
        ];
        rank(&mut hits, "aaa");
        assert_eq!(hits[0].name, "aab.txt");
        assert_eq!(hits[1].name, "aac.txt");
    }

    #[test]
    fn whitespace_and_punctuation_are_ignored() {
        let mut hits = vec![hit("my-file.txt", r"C:\x", false)];
        rank(&mut hits, "myfile");
        assert_eq!(hits.len(), 1);
        assert_eq!(fold("my-file.txt"), "myfiletxt");
        assert!(fold("myfile").contains("myfile"));
    }
}
