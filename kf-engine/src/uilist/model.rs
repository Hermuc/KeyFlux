//! 通用列表控件的数据模型。
//!
//! # 这个控件是什么
//!
//! 一个**与业务无关**的列表选择器：顶部页签栏 + 分类页签 + 搜索框 + 单列行。
//! 插件把数据塞进来，用户选一条，插件拿到回调。
//!
//! # 为什么不做成「剪贴板专用」
//!
//! 剪贴板只是第一个用户。窗口切换、书签、历史记录、命令面板都要同一种界面。
//! 如果按剪贴板定制，第二个用户来了就得复制 1000 行 Win32 代码 —— 那是
//! `clipwin` 已经踩过的坑（它与 `ClipItem` 硬绑定，无法复用）。
//!
//! # 与 `clipwin` 的关系
//!
//! `clipwin` 保留不动（阶段 4 之前它仍是生产路径）。本模块是**平行实现**，
//! 等插件化完成、剪贴板插件跑通后再删 `clipwin`。
//! 两者共享的只有 `crate::gdi` 的基础原语，不共享业务字段。

/// 一个行。
///
/// # 字段为什么是这些
///
/// 对照参考图逐项取：
/// - 第一行：`icon`（类型图标）+ `title`（文件名）+ `badge`（右上角「已删除」）
/// - 第二行：`time`（相对时间）+ `source`（来源应用徽章）+ `sub`（路径等补充）
///
/// 不为剪贴板加任何专用字段：需要额外信息时用 `payload` 带过去。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// 主标题（第一行左）。空串时该行只画第二行。
    pub title: String,
    /// 副标题（第二行左，通常是相对时间）。
    pub time: String,
    /// 右上角标记（如「已删除」）。空串 = 不画。
    pub badge: String,
    /// 第二行右侧的来源徽章（如 `dopus.exe`）。空串 = 不画。
    pub source: String,
    /// 第二行右侧的补充文本（如 `[文件] xxx.mp3`）。空串 = 不画。
    pub sub: String,
    /// 类型图标标识。
    ///
    /// 取值由插件决定，控件只按已知值画图标；未知值画通用方块。
    /// 已知：`text` / `image` / `video` / `audio` / `file` / `url` / `code`
    pub icon: String,
    /// 是否置顶（画一个小的置顶标记）。
    pub pinned: bool,
    /// 插件自定义数据，控件不解释，原样回传给回调。
    ///
    /// 为什么用 `i64` 而不是 `String`：回调要能区分「用户点了哪一条」，
    /// 而条目的稳定标识通常是数据库序号。需要带更多信息时插件自己维护映射表。
    pub payload: i64,
    /// 该行出现在哪些分类页签下（页签的 `id`）。
    ///
    /// # 🔴 为什么必须有这个字段
    ///
    /// 早先 `visible_indices` 只按搜索词过滤、**完全不看 active_tab** ——
    /// 切页签只是把高亮挪一下，列表内容一动不动，5 个页签里 4 个是摆设。
    /// 这是 2026-12-05 功能自查发现的第一个缺陷。
    ///
    /// # 语义
    ///
    /// - **空数组** = 所有页签都显示（不分类的通用行）
    /// - 非空 = 只在列出的页签下显示
    /// - 当前页签是 `all` 或空串时，一律显示
    ///
    /// 用「多值」而不是「单值主分类」，因为一条记录可能同时属于多个类别
    /// （比如一条置顶的文本，既在「文本」又在「收藏」）。控件不懂业务，
    /// 只做集合包含判断。
    pub tabs: Vec<String>,
}

/// 一个分类页签。
///
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// 内部标识，回传给插件；其余页签的 id 要与 `Row::tabs` 里的值对上。
    ///
    /// # 🔴 `"all"` 是保留 id
    ///
    /// 总览页签（参考图第一位的「全部」）的 id **必须**写成 `"all"`。
    /// 控件见到这个 id 时**不做任何分类过滤**，直接显示全部行。
    ///
    /// 写成别的值（比如 `"全部"`）会怎样：切到该页签时，所有
    /// `Row::tabs` 非空的行都会被过滤掉 —— **列表看起来是空的**，
    /// 而且不会有任何报错。
    ///
    /// 这条约定 2026-12-05 自查第 9 轮才补进文档：此前只存在于
    /// `visible_indices` 的实现里，插件作者无从得知。
    pub id: String,
    /// 显示文案。
    pub label: String,
    /// 图标标识（同 `Row::icon` 的取值）。
    pub icon: String,
}

/// 列表模型：控件渲染所需的全部数据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListModel {
    /// 顶部外层页签的当前项文案（参考图左侧那个实心胶囊）。
    pub caption: String,
    /// 顶部外层页签的**第二个**（浅色）项文案，空串 = 不画。
    ///
    /// 参考图里是「剪贴板 ×」：一个可关闭的非活动页签。
    /// 本控件不实现「关闭」语义（那是宿主的事），只负责画出来。
    pub caption_alt: String,
    /// 分类页签。
    pub tabs: Vec<Tab>,
    /// 当前选中的分类页签下标。
    pub active_tab: usize,
    /// 搜索框占位文案。
    pub placeholder: String,
    /// 当前搜索串。
    pub query: String,
    /// 分组标题（如「今天」）。空串 = 不画。
    pub group: String,
    /// 行。
    pub rows: Vec<Row>,
}

impl ListModel {
    /// 当前选中的分类页签 id（越界时返回空串）。
    ///
    /// 插件切页签时用它判断「现在该显示哪一类」，避免插件自己再存一份下标。
    ///
    /// 当前 `api.rs` 按下标处理，所以这个 getter 暂时没有调用方 ——
    /// 保留它是因为「页签 id 是插件的稳定契约」，删掉会让下一个人重新推导。
    ///
    /// 🔴 用 `allow` 而不是 `expect`：`expect` 在 lint **没触发**时会反过来报
    ///    "unfulfilled expectation"，而这条 lint 触不触发取决于有没有人用 ——
    ///    不该让「有人用了」变成编译错误。
    #[allow(dead_code)]
    pub fn active_tab_id(&self) -> &str {
        self.tabs
            .get(self.active_tab)
            .map(|t| t.id.as_str())
            .unwrap_or("")
    }

    /// 按当前 query 过滤后的行下标。
    ///
    /// # 为什么在这里过滤而不是让插件过滤
    ///
    /// 搜索框是控件的输入，每敲一个字都要立刻反应。让插件回一次引擎再
    /// 重新 `set_model`，会多一次跨语言调用 + 一次全量重绘，输入会顿。
    /// 控件内过滤是纯字符串比较，够快。
    ///
    /// # 匹配规则
    ///
    /// 大小写不敏感的子串匹配，覆盖 `title` / `sub` / `source`。
    /// 不做模糊匹配：参考图的搜索框语义就是「筛」，不是「猜」。
    pub fn visible_indices(&self) -> Vec<usize> {
        // 🔴 多词按 AND 拆分（2026-12-05 自查第 2 轮发现）。
        //
        // 早先是「整个 query 当一个子串」：用户打 "band mp4" 时要求
        // 文件名里出现连续的 "band mp4" 这七个字符 —— 而真实文件名是
        // "bandicam 2026-04-24 09-30-39-713.mp4"，两个词中间隔了二十多个字符，
        // 于是**一条都搜不到**。剪贴板条目以文件名为主、文件名里空格极常见，
        // 这是用户最先撞上的搜索缺陷。
        //
        // 现在按空白切词，每个词都必须出现（AND），且可以跨字段匹配
        // （一个词命中 title、另一个命中 source 也算）。
        // split_whitespace 自动吞掉连续空格，不会产生空词把过滤架空。
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(|s| s.to_lowercase())
            .collect();
        let active = self.active_tab_id();
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                // ① 页签过滤
                //
                // 空 tabs = 通用行（任何页签都显示）；
                // 当前页签是 all / 空串 = 不过滤。
                //
                // 🔴 这一步早先**完全缺失** —— 切页签只改高亮不改内容。
                // 🔴 `"all"` 是**保留 id**（2026-12-05 自查第 9 轮）。
                //
                // 这条约定早先只存在于代码里，文档没写。插件若把总览页签
                // 的 id 写成 "全部"/"general"，切到它时所有分类行都会被过滤掉
                // —— 列表直接清空，而插件作者看不出线索。
                //
                // 曾试过「按位置判定（tabs[0] 即总览）」，但那会破坏
                // `row_with_unknown_tab_is_hidden` 的语义：第一个页签未必是
                // 总览（测试里第一个就是 image）。所以**保留 id 约定**，
                // 把约定写进文档（见 `Tab::id`）——文档缺失才是真问题。
                let tab_ok = r.tabs.is_empty()
                    || active.is_empty()
                    || active == "all"
                    || r.tabs.iter().any(|t| t == active);

                if !tab_ok {
                    return false;
                }

                // ② 搜索词过滤（所有词都要命中）
                if terms.is_empty() {
                    return true;
                }
                let hay_title = r.title.to_lowercase();
                let hay_sub = r.sub.to_lowercase();
                let hay_source = r.source.to_lowercase();
                terms.iter().all(|t| {
                    hay_title.contains(t.as_str())
                        || hay_sub.contains(t.as_str())
                        || hay_source.contains(t.as_str())
                })
            })
            .map(|(i, _)| i)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 性能基线（2026-12-05 自查第 10 轮）────────────────

    /// 500 行（插件上限）× 多词搜索，单次 `visible_indices` 必须够快。
    ///
    /// `visible_indices` 每帧都被调用（绘制、命中、ensure_visible），
    /// 里面还对每行做三次 `to_lowercase()`。500 行是 `MAX_PLUGIN_ROWS`，
    /// 也就是最坏情况。目标：单次 < 1ms（60fps 一帧 16.7ms）。
    #[test]
    fn visible_indices_is_fast_at_plugin_row_limit() {
        let rows: Vec<Row> = (0..500)
            .map(|i| Row {
                title: format!("bandicam 2026-04-24 09-30-{i:02}.mp4"),
                source: "dopus.exe".into(),
                sub: format!("[文件] D:/deep/nested/path/bandicam_{i}.mp4"),
                tabs: vec!["file".into()],
                ..Default::default()
            })
            .collect();
        let m = ListModel {
            query: "band mp4".into(),
            tabs: vec![Tab {
                id: "all".into(),
                label: "全部".into(),
                icon: String::new(),
            }],
            active_tab: 0,
            rows,
            ..Default::default()
        };
        let _ = m.visible_indices();
        let t0 = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(m.visible_indices());
        }
        let per_call = t0.elapsed() / 100;
        // 🔴 预算是「防退化门槛」，不是精确基准。
        //
        // 起初写 1ms，结果并行跑测试时偶发失败（CPU 调度抖动）。
        // 一个 flaky 测试比没有测试更糟 —— 它会让人不信任整套测试。
        // 实际测量在空载下约 50–100µs；10ms 是 100 倍余量，
        // 仍能抓住 O(n²) 这类真实退化（500² 会是几百毫秒）。
        assert!(
            per_call < std::time::Duration::from_millis(10),
            "500 行多词搜索单次耗时 {per_call:?}，超过 10ms 退化门槛"
        );
    }

    /// 空查询（最常用）在 500 行下应更快。
    #[test]
    fn visible_indices_is_fast_on_empty_query() {
        let rows: Vec<Row> = (0..500)
            .map(|i| Row {
                title: format!("row{i}"),
                ..Default::default()
            })
            .collect();
        let m = ListModel {
            rows,
            ..Default::default()
        };
        let _ = m.visible_indices();
        let t0 = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(m.visible_indices());
        }
        let per_call = t0.elapsed() / 100;
        // 同上的退化门槛：空查询只是克隆 500 个下标，正常几微秒，
        // 5ms 留足并行抖动余量。
        assert!(
            per_call < std::time::Duration::from_millis(5),
            "500 行空查询单次耗时 {per_call:?}，超过 5ms 退化门槛"
        );
    }

    // ── 搜索行为（2026-12-05 自查第 2 轮）────────────────────

    /// 多词搜索：应该按「所有词都出现」匹配（AND），不是整体子串。
    ///
    /// 文件名里空格很常见（bandicam 2026-04-24 09-30-39-713.mp4），
    /// 用户自然会打 "band mp4" 这种两个词。整体 contains 匹配不到。
    #[test]
    fn multi_word_search_matches_all_terms() {
        let m = ListModel {
            query: "band mp4".into(),
            rows: vec![
                Row {
                    title: "bandicam 2026-04-24 09-30-39-713.mp4".into(),
                    ..Default::default()
                },
                Row {
                    title: "bandicam 2026-04-24 09-30-39-713.avi".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0], "band + mp4 应只匹配 mp4 那条");
    }

    /// 多词可以跨字段：一个词在 title、另一个在 source。
    #[test]
    fn multi_word_can_span_fields() {
        let m = ListModel {
            query: "pixpin scrpy".into(),
            rows: vec![Row {
                title: "PixPin_2026-04-24.png".into(),
                source: "scrpy.exe".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    /// 中文搜索：按字符子串匹配，不能被 to_lowercase 破坏。
    #[test]
    fn chinese_search_works() {
        let m = ListModel {
            query: "剪贴板".into(),
            rows: vec![
                Row {
                    title: "剪贴板历史备份.txt".into(),
                    ..Default::default()
                },
                Row {
                    title: "other.txt".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    /// 搜索词里的点号按字面匹配，不做正则解释。
    #[test]
    fn dot_is_literal_not_regex() {
        let m = ListModel {
            query: ".mp3".into(),
            rows: vec![
                Row {
                    title: "song.mp3".into(),
                    ..Default::default()
                },
                Row {
                    title: "songXmp3".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0], "点号应只匹配真正的点");
    }

    /// 只有空白的搜索词等价于空查询（显示全部）。
    #[test]
    fn whitespace_only_query_shows_all() {
        let m = ListModel {
            query: "   ".into(),
            rows: vec![Row {
                title: "a".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    /// 连续空格不能产生空词（否则空词会匹配一切，多词过滤失效）。
    #[test]
    fn consecutive_spaces_do_not_create_empty_terms() {
        let m = ListModel {
            query: "band   mp4".into(),
            rows: vec![Row {
                title: "bandicam.mp4".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    // ── 边界条件（2026-12-05 自查第 1 轮）────────────────────

    /// 空列表：不能 panic，返回空下标表。
    #[test]
    fn empty_rows_is_safe() {
        let m = ListModel::default();
        assert!(m.visible_indices().is_empty());
    }

    /// active_tab 越界：active_tab_id 返回空串 ⇒ 不做页签过滤 ⇒ 显示全部。
    #[test]
    fn out_of_range_tab_shows_all() {
        let m = ListModel {
            tabs: vec![Tab {
                id: "all".into(),
                label: String::new(),
                icon: String::new(),
            }],
            active_tab: 999,
            rows: vec![Row {
                title: "a".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.active_tab_id(), "");
        assert_eq!(m.visible_indices(), vec![0], "越界页签不应把列表清空");
    }

    /// 行字段全空：过滤与渲染都不应 panic。
    #[test]
    fn all_empty_fields_is_safe() {
        let m = ListModel {
            rows: vec![Row::default()],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
        // 空 query + 空字段不能误判成「匹配」以外的状态
        let mut m2 = m.clone();
        m2.query = "x".into();
        assert!(m2.visible_indices().is_empty(), "空字段不应匹配非空搜索词");
    }

    /// 超长标题：过滤用 contains，不应 panic 或截断异常。
    #[test]
    fn very_long_title_matches() {
        let long = "a".repeat(10_000);
        let m = ListModel {
            query: "aaa".into(),
            rows: vec![Row {
                title: long,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    /// tabs 为空但 active_tab 非 0：不能因为取不到 id 就把列表清空。
    #[test]
    fn no_tabs_declared_still_shows_rows() {
        let m = ListModel {
            tabs: vec![],
            active_tab: 3,
            rows: vec![Row {
                title: "a".into(),
                tabs: vec!["file".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0], "没有页签声明时不该过滤");
    }

    /// 行声明了 tab，但 model 没有对应页签：只要当前页签 id 与行不匹配就隐藏。
    #[test]
    fn row_with_unknown_tab_is_hidden() {
        let m = ListModel {
            tabs: vec![Tab {
                id: "image".into(),
                label: String::new(),
                icon: String::new(),
            }],
            active_tab: 0,
            rows: vec![
                Row {
                    title: "a".into(),
                    tabs: vec!["file".into()],
                    ..Default::default()
                },
                Row {
                    title: "b".into(),
                    tabs: vec!["image".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![1], "未知归属的行应被隐藏");
    }

    /// 🔴 2026-12-05 功能自查：切页签必须真的改变可见行。
    ///
    /// 早先 `visible_indices` 只按搜索词过滤、完全不看 `active_tab`，
    /// 5 个页签里 4 个是摆设 —— 点了只换高亮，列表一动不动。
    #[test]
    fn tab_switch_filters_rows() {
        let model = ListModel {
            tabs: vec![
                Tab {
                    id: "all".into(),
                    label: "全部".into(),
                    icon: String::new(),
                },
                Tab {
                    id: "image".into(),
                    label: "图像".into(),
                    icon: String::new(),
                },
                Tab {
                    id: "file".into(),
                    label: "文件".into(),
                    icon: String::new(),
                },
            ],
            active_tab: 0,
            rows: vec![
                Row {
                    title: "a.png".into(),
                    tabs: vec!["image".into(), "file".into()],
                    ..Default::default()
                },
                Row {
                    title: "b.mp3".into(),
                    tabs: vec!["file".into()],
                    ..Default::default()
                },
                Row {
                    title: "c.txt".into(),
                    tabs: vec![],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // 全部：3 行
        assert_eq!(model.visible_indices().len(), 3, "全部页签应显示所有行");

        // 图像：1 行（a.png）
        let mut m = model.clone();
        m.active_tab = 1;
        // 空 tabs 的行是「通用行」，在任何页签下都显示 —— 所以 c.txt（索引 2）也在。
        assert_eq!(
            m.visible_indices(),
            vec![0, 2],
            "图像页签 = a.png + 通用行 c.txt"
        );

        // 文件：2 行（a.png + b.mp3）
        let mut m = model.clone();
        m.active_tab = 2;
        // 同样带上通用行 c.txt（索引 2）
        assert_eq!(
            m.visible_indices(),
            vec![0, 1, 2],
            "文件页签 = png + mp3 + 通用行"
        );
    }

    /// 页签过滤要与搜索词**同时**生效（不是二选一）。
    #[test]
    fn tab_and_query_filters_compose() {
        let model = ListModel {
            tabs: vec![
                Tab {
                    id: "all".into(),
                    label: "全部".into(),
                    icon: String::new(),
                },
                Tab {
                    id: "file".into(),
                    label: "文件".into(),
                    icon: String::new(),
                },
            ],
            active_tab: 1,
            query: "b.mp3".into(),
            rows: vec![
                Row {
                    title: "a.png".into(),
                    tabs: vec!["file".into()],
                    ..Default::default()
                },
                Row {
                    title: "b.mp3".into(),
                    tabs: vec!["file".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(model.visible_indices(), vec![1], "页签 + 搜索词应同时过滤");
    }

    fn row(title: &str, sub: &str) -> Row {
        Row {
            title: title.to_string(),
            sub: sub.to_string(),
            ..Default::default()
        }
    }

    /// 守护：空 query 返回全部行（顺序不变）。
    #[test]
    fn empty_query_returns_all() {
        let m = ListModel {
            rows: vec![row("a", ""), row("b", ""), row("c", "")],
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0, 1, 2]);
    }

    /// 守护：query 大小写不敏感，且能匹配 sub。
    #[test]
    fn query_is_case_insensitive_and_matches_sub() {
        let m = ListModel {
            rows: vec![
                row("Report.PDF", ""),
                row("notes", "path/to/file"),
                row("other", ""),
            ],
            query: "pdf".into(),
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);

        let m2 = ListModel {
            rows: vec![
                row("Report.PDF", ""),
                row("notes", "path/to/file"),
                row("other", ""),
            ],
            query: "FILE".into(),
            ..Default::default()
        };
        assert_eq!(m2.visible_indices(), vec![1], "应匹配 sub 且忽略大小写");
    }

    /// 守护：query 首尾空格被忽略（用户常带空格）。
    #[test]
    fn query_is_trimmed() {
        let m = ListModel {
            rows: vec![row("abc", ""), row("xyz", "")],
            query: "  abc  ".into(),
            ..Default::default()
        };
        assert_eq!(m.visible_indices(), vec![0]);
    }

    /// 守护：没有匹配时返回空，不 panic。
    #[test]
    fn no_match_returns_empty() {
        let m = ListModel {
            rows: vec![row("abc", "")],
            query: "zzz".into(),
            ..Default::default()
        };
        assert!(m.visible_indices().is_empty());
    }

    /// 守护：active_tab_id 越界时返回空串，不 panic。
    #[test]
    fn active_tab_id_out_of_range() {
        let m = ListModel {
            tabs: vec![Tab {
                id: "all".into(),
                label: "全部".into(),
                icon: String::new(),
            }],
            active_tab: 5,
            ..Default::default()
        };
        assert_eq!(m.active_tab_id(), "");
    }

    /// 守护：active_tab_id 正常返回。
    #[test]
    fn active_tab_id_ok() {
        let m = ListModel {
            tabs: vec![
                Tab {
                    id: "all".into(),
                    label: "全部".into(),
                    icon: String::new(),
                },
                Tab {
                    id: "text".into(),
                    label: "文本".into(),
                    icon: String::new(),
                },
            ],
            active_tab: 1,
            ..Default::default()
        };
        assert_eq!(m.active_tab_id(), "text");
    }
}
