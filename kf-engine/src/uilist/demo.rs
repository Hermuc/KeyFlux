//! 自检入口：用样例数据渲染一次列表，供截图对拍。
//!
//! # 为什么需要它
//!
//! 参考图的 1:1 对拍不能靠「跑起来看一眼」—— 那需要先有真实剪贴板历史、
//! 先绑热键、先切到某个窗口。自检入口把「渲染」与「数据来源」解耦：
//! 固定样例数据 → 固定截图 → 与参考图逐项比对。
//!
//! 用法（`--uilist-demo`）：
//! ```text
//! kf-engine.exe --uilist-demo          显示 3 秒后自动退出
//! kf-engine.exe --uilist-demo --hold   一直显示，等用户 Esc
//! ```
//!
//! # 样例数据为什么是这些
//!
//! 照参考图逐行复刻：音频 / 图片 / 视频 / 文件，覆盖四种图标与
//! 「已删除」标记、来源徽章、`[文件]` 前缀。内容不是随机的 ——
//! 随机数据每次截图都不同，无法做像素级对比。

use super::model::{ListModel, Row, Tab};
use super::window::{Action, ListWindow};

/// 构造与参考图同构的样例。
pub fn sample_model() -> ListModel {
    let tabs = vec![
        Tab {
            id: "all".into(),
            label: "全部".into(),
            icon: "text".into(),
        },
        Tab {
            id: "text".into(),
            label: "文本".into(),
            icon: "text".into(),
        },
        Tab {
            id: "image".into(),
            label: "图像".into(),
            icon: "image".into(),
        },
        Tab {
            id: "file".into(),
            label: "文件".into(),
            icon: "file".into(),
        },
        Tab {
            id: "star".into(),
            label: "收藏".into(),
            icon: "star".into(),
        },
    ];

    let rows = vec![
        Row {
            title: "tts_100337_30c974d2.mp3".into(),
            time: "2 分钟前".into(),
            badge: "已删除".into(),
            source: "dopus.exe".into(),
            sub: "[文件] tts_100337_30c974d2.mp3".into(),
            icon: "audio".into(),
            pinned: false,
            payload: 1,
            tabs: vec!["file".into()],
        },
        Row {
            title: "tts_100337_30c974d2.mp3".into(),
            time: "2 分钟前".into(),
            badge: "已删除".into(),
            source: "dopus.exe".into(),
            sub: "[文件] tts_100337_30c974d2.mp3".into(),
            icon: "audio".into(),
            pinned: false,
            payload: 2,
            tabs: vec!["file".into()],
        },
        Row {
            title: "tts_100337_30c974d2.mp3".into(),
            time: "2 分钟前".into(),
            badge: "已删除".into(),
            source: "dopus.exe".into(),
            sub: "[文件] tts_100337_30c974d2.mp3".into(),
            icon: "audio".into(),
            pinned: false,
            payload: 9,
            tabs: vec!["file".into()],
        },
        Row {
            title: "bandicam 2026-04-24 09-30-39-713.mp4".into(),
            time: "35 分钟前".into(),
            badge: "已删除".into(),
            source: "dopus.exe".into(),
            sub: "[文件] bandicam 2026-04-24 09-30-39-713.mp4".into(),
            icon: "video".into(),
            pinned: false,
            payload: 3,
            tabs: vec!["file".into()],
        },
        Row {
            title: "PixPin_2026-04-24_09-25-05.png".into(),
            time: "41 分钟前".into(),
            badge: String::new(),
            source: "scrpy.exe".into(),
            sub: "[文件] PixPin_2026-04-24_09-25-05.png".into(),
            icon: "image".into(),
            pinned: false,
            payload: 4,
            tabs: vec!["image".into(), "file".into()],
        },
        Row {
            title: "PixPin_2026-04-24_09-24-52.png".into(),
            time: "41 分钟前".into(),
            badge: String::new(),
            source: "scrpy.exe".into(),
            sub: "[文件] PixPin_2026-04-24_09-24-52.png".into(),
            icon: "image".into(),
            pinned: false,
            payload: 7,
            tabs: vec!["image".into(), "file".into()],
        },
        Row {
            title: "Luke-Bergs-Tropical-Soul.mp3".into(),
            time: "42 分钟前".into(),
            badge: String::new(),
            source: "dopus.exe".into(),
            sub: "[文件] Luke-Bergs-Tropical-Soul.mp3".into(),
            icon: "audio".into(),
            pinned: false,
            payload: 5,
            tabs: vec!["file".into()],
        },
        Row {
            title: "Luke-Bergs-Tropical-Soul.mp3".into(),
            time: "42 分钟前".into(),
            badge: String::new(),
            source: "dopus.exe".into(),
            sub: "[文件] Luke-Bergs-Tropical-Soul.mp3".into(),
            icon: "audio".into(),
            pinned: false,
            payload: 8,
            tabs: vec!["file".into()],
        },
    ];

    // 自检入口支持生成 N 行（环境变量 KF_DEMO_ROWS），用于验证滚动与性能。
    // 默认 8 行 —— 与参考图逐行对应，不能改默认值。
    let rows = match std::env::var("KF_DEMO_ROWS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(n) if n > rows.len() => {
            let mut out = rows;
            let base = out.clone();
            while out.len() < n {
                let mut r = base[out.len() % base.len()].clone();
                r.title = format!("{} #{}", r.title, out.len());
                r.payload = out.len() as i64 + 1;
                r.pinned = false;
                out.push(r);
            }
            out
        }
        _ => rows,
    };

    // KF_DEMO_LONG=1：把首行换成超长标题 / 时间 / 来源 / 路径，
    // 用于验证「超长文本是否截断而不溢出」。
    let mut rows = rows;

    // KF_DEMO_PINNED=1：把第 5 行设为置顶，用于验证 pinned 标记的视觉。
    if std::env::var("KF_DEMO_PINNED").is_ok() {
        if let Some(r) = rows.get_mut(4) {
            r.pinned = true;
        }
    }

    if std::env::var("KF_DEMO_LONG").is_ok() {
        if let Some(r) = rows.first_mut() {
            r.title = "这是一个非常非常长的文件名_".repeat(6) + ".mp4";
            r.time = "2026-04-24 09:25:05.123456789 +08:00".into();
            r.source = "a-very-long-source-process-name.exe".into();
            r.sub = "[文件] ".to_string() + &"deep/nested/path/".repeat(20) + "file.mp4";
        }
    }

    ListModel {
        caption: "剪贴板".into(),
        caption_alt: "剪贴板".into(),
        tabs,
        active_tab: 3, // 「文件」，与参考图一致
        placeholder: "搜索剪贴板内容...".into(),
        // 自检入口支持用环境变量预置搜索词，供自动化验证「搜索 → 过滤」整条链路。
        // 键盘注入在无前台焦点的会话里不产生事件，只能这样验证。
        query: std::env::var("KF_DEMO_QUERY").unwrap_or_default(),
        // 参考图**没有**「今天」这类分组标题 —— 分类页签下直接就是第一行。
        // 早先传 "今天" 导致多出 20px 空档，并排对比时第一行位置明显偏低。
        group: String::new(),
        rows,
    }
}

/// 跑一次自检。返回进程退出码。
pub fn run(hold: bool) -> i32 {
    let mut win = ListWindow::new();
    let model = sample_model();
    if win.show(model.clone()).is_none() {
        eprintln!("uilist demo: 窗口创建失败");
        return 1;
    }

    // 诊断：把可点区域的真实坐标打出来，方便自动化脚本点击。
    // 必须在 show() 之后 —— STATE 是在 show 里初始化的，
    // 早一步调用只会拿到 None（自己踩过一次）。
    if let Some((x0, x1)) = super::window::close_bounds_of() {
        println!("demo: close bounds = {x0}..{x1}");
    } else {
        println!("demo: close bounds = (none)");
    }
    // 页签真实边界（供自动化点击验证命中）
    {
        let b = super::window::tab_bounds_for_debug();
        println!("demo: tab bounds = {b:?}");
    }

    let deadline = if hold {
        None
    } else {
        Some(std::time::Instant::now() + std::time::Duration::from_secs(3))
    };

    loop {
        match win.poll_action() {
            Some(Action::Confirm(i)) => {
                // 🔴 打印命中的行 —— 「点第 2 行是否真选中第 2 行」只能这样验证。
                //    早先 hit_test 的起点少算 22px，点第 2 行会返回 index=0（第 1 行），
                //    但因为没有输出，自检时完全看不出来。
                match model.rows.get(i) {
                    Some(row) => println!("demo: confirmed index={i} title={}", row.title),
                    None => println!("demo: confirmed index={i} (越界)"),
                }
                break;
            }
            Some(Action::Cancel) => {
                println!("demo: cancelled");
                break;
            }
            Some(Action::TabChanged(i)) => {
                // 自检里切页签只更新高亮，不换数据（样例只有一份）
                // 打印出来：页签命中区间是否正确只能靠这个验证
                println!("demo: tab changed -> {i}");
                let mut m = sample_model();
                m.active_tab = i;
                win.set_model(m);
            }
            Some(Action::QueryChanged(_)) => {}
            None => {}
        }
        if let Some(d) = deadline {
            if std::time::Instant::now() >= d {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }

    win.hide();
    win.destroy();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 2026-12-05 功能自查：样例数据必须让每个页签都有可验证的差异。
    #[test]
    fn sample_rows_declare_tab_membership() {
        let m = sample_model();
        for (i, r) in m.rows.iter().enumerate() {
            assert!(!r.tabs.is_empty(), "第 {i} 行没有声明页签归属");
        }
    }

    /// 各页签的可见行数必须可区分，否则无法验证过滤真的生效。
    #[test]
    fn sample_tab_counts_are_distinguishable() {
        let mut m = sample_model();
        let mut counts = Vec::new();
        for i in 0..m.tabs.len() {
            m.active_tab = i;
            counts.push((m.tabs[i].id.clone(), m.visible_indices().len()));
        }
        let get = |id: &str| {
            counts
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| *v)
                .unwrap()
        };
        assert_eq!(get("all"), 8, "全部应 8 行");
        assert_eq!(get("image"), 2, "图像应 2 行 png");
        assert_eq!(get("file"), 8, "文件应 8 行（含 png）");
        assert_eq!(get("text"), 0, "文本应为空");
    }
}
