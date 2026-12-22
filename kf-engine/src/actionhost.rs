//! 选中动作的 Win32 宿主：实现 `kf_core::selectedaction::ActionHost`。
//!
//! # 为什么放在 kf-engine 而不是 kf-core
//!
//! `kf-core` 的红线是「纯逻辑模块可在任何平台单测」。本模块全是 Win32 调用：
//! `ShellExecute`、注册表读写、`OpenProcess`。放在 core 会让非 Windows 构建失败。
//!
//! `kf-core` 侧定义 trait（[`kf_core::selectedaction::ActionHost`]），
//! 本模块给实现。这样**分派逻辑**能用假宿主测，**真实副作用**隔离在这里。

use kf_core::sahandlers::HandlerHost;
use kf_core::samenu::MenuSurface;
use kf_core::selectedaction::ActionHost;
use kf_core::translate::TranslateConfig;

/// 真实的 Win32 宿主。
///
/// 除 ShellExecute/注册表/进程这些「一次调用就完」的能力外，还持有划词翻译
/// 的配置；翻译实际走后台线程，见 [`ActionHost::translate_selection`] 的实现。
#[derive(Debug, Default)]
pub struct WinActionHost {
    /// 翻译配置。None = 未配置（translate 动作会明确报错，而不是静默）。
    translate_cfg: Option<TranslateConfig>,
    /// `selectedAction.openBilibili` 策略（缺省为 preferApp=piliplus、appliesTo=bv）。
    bilibili_policy: kf_core::selectedaction::OpenBilibiliPolicy,
}

impl WinActionHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// 带翻译配置的宿主（生产路径由 main.rs 用 selectedAction.translate 构造）。
    pub fn with_translate(translate_cfg: Option<TranslateConfig>) -> Self {
        Self {
            translate_cfg,
            ..Self::default()
        }
    }

    /// 注入选中动作 `open_bilibili` 策略。
    pub fn with_bilibili_policy(
        mut self,
        policy: kf_core::selectedaction::OpenBilibiliPolicy,
    ) -> Self {
        self.bilibili_policy = policy;
        self
    }
}

impl HandlerHost for WinActionHost {
    /// 读注册表字符串值（REG_SZ）。
    ///
    /// # 🔴 键不存在、值不存在、权限不足一律 `None`
    ///
    /// `sahandlers.rs:122-123` 明确要求不区分「不存在」与「读不到」：
    /// 未注册 `magnet:` 是**正常状态**，不是故障。
    fn read_registry_string(&mut self, key_path: &str, value_name: Option<&str>) -> Option<String> {
        kf_win::regkey::read_string(key_path, value_name)
            .ok()
            .flatten()
    }

    /// 写注册表字符串值（REG_SZ）。
    ///
    /// # 🔴 必须自动创建缺失的键
    ///
    /// AHK 的 `RegWrite` 就是这么做的（`Handlers.ahk:55`），而
    /// `Applets\Regedit` 这个键在从未打开过注册表编辑器的机器上**不存在**。
    /// 少了这一步，首次使用必定失败。
    fn write_registry_string(
        &mut self,
        key_path: &str,
        value_name: &str,
        value: &str,
    ) -> Result<(), String> {
        kf_win::regkey::write_string(key_path, value_name, value)
    }

    fn process_exists(&mut self, name: &str) -> bool {
        crate::winexec::process_exists_by_name(name)
    }

    /// 结束进程并最多等待 `timeout_ms`。
    ///
    /// 返回值刻意保留「是否在超时前退出」，但**调用方可以忽略** ——
    /// AHK 也不看 `ProcessWaitClose` 的结果（`sahandlers.rs:413-414`）。
    fn close_process_and_wait(&mut self, name: &str, timeout_ms: u64) -> bool {
        crate::winexec::close_process_and_wait(name, timeout_ms)
    }

    /// 运行程序 / URL / 完整命令行（AHK 的 `Run(target, working_dir)`）。
    ///
    /// # 工作目录
    ///
    /// `ShellExecuteW` 的工作目录参数是 `lpDirectory`。传 `None` 表示继承。
    /// 注意：`shell_execute` 当前签名只接 `(target, args)`，工作目录走**参数形式**
    /// 无法直接表达 —— 这里在 `working_dir` 非空时改用 `cmd /c start` 不好，
    /// 会多一层 shell。**实际做法：用 `SetCurrentDirectory` 临时切换再还原**，
    /// 见 [`run_with_dir`]。
    fn run(&mut self, target: &str, working_dir: Option<&str>) -> Result<(), String> {
        match working_dir {
            None => crate::winexec::shell_execute(target, None),
            Some(dir) => run_with_dir(target, dir),
        }
    }
}

impl ActionHost for WinActionHost {
    /// 用系统默认程序打开 URL。
    ///
    /// 与 [`HandlerHost::run`] 是同一个 `ShellExecuteW` 调用 —— 语义差别只在
    /// 「有没有工作目录」。分开命名是为了让调用点意图可读。
    fn open_url(&mut self, url: &str) -> Result<(), String> {
        crate::winexec::shell_execute(url, None)
    }

    /// 读取由配置注入的 `selectedAction.openBilibili` 策略。
    fn open_bilibili_policy(&self) -> kf_core::selectedaction::OpenBilibiliPolicy {
        self.bilibili_policy
    }

    /// 用本机 PiliPlus 打开 `kf-core` 展开好的 URL：优先走系统 `bilibili://`
    /// 协议关联（仅当关联指向 PiliPlus 且 BV 号合法），否则直接启动本机
    /// PiliPlus；均不可用返回 `Ok(false)`，由 `kf-core` 用同一个 URL 回退默认浏览器。
    fn open_preferred_app(&mut self, id: &str, url: &str) -> Result<bool, String> {
        match kf_win::piliplus::open_video(id, url) {
            Ok(Some(route)) => {
                kf_log::try_log_lazy!(
                    kf_log::Level::Info,
                    module_path!(),
                    "PiliPlus 打开：{url}（路由 {:?}）",
                    route
                );
                Ok(true)
            }
            Ok(None) => {
                kf_log::try_log_lazy!(
                    kf_log::Level::Info,
                    module_path!(),
                    "未找到 PiliPlus，回退默认浏览器：{url}"
                );
                Ok(false)
            }
            Err(e) => {
                kf_log::try_log_lazy!(
                    kf_log::Level::Warn,
                    module_path!(),
                    "PiliPlus 启动失败，回退默认浏览器：{e}"
                );
                Ok(false)
            }
        }
    }

    /// 转发插件动作到主循环的插件执行器。
    ///
    /// # 为什么走通道而不是直接调用
    ///
    /// `plugin_mgr` 活在主循环作用域里，这里拿不到（与 `run_action_by_id`
    /// 的 `PLUGIN_CALL` 同一个理由）。所以只发请求，由主循环下一轮执行。
    ///
    /// 🔴 这是**异步**的：返回 Ok 只代表请求已排队，不代表动作执行成功。
    ///    真正的失败会走 `plugin_error` 事件 + 日志。
    fn run_plugin_action(&mut self, plugin_id: &str, action_id: &str) -> Result<(), String> {
        crate::pluginchan::send(plugin_id, action_id)
    }

    /// 划词翻译：后台线程执行，译文投递到提示队列。
    ///
    /// # 为什么这里不返回译文
    ///
    /// 调用方 `run_selected_action_with` 跑在主循环里（main.rs:2475），
    /// 同步等一次 HTTP 会卡住键盘。tiptqueue 是 Mutex 队列
    /// （tiptqueue.rs:33），后台线程可以安全 push；主循环下一轮用
    /// TipState 贴鼠标显示。
    fn translate_selection(&mut self, text: &str) -> Result<(), String> {
        let Some(cfg) = self.translate_cfg.clone() else {
            // 屏幕提示 + 日志双写：只有日志的话，用户在桌面看不到任何反馈。
            crate::tiptqueue::push(
                "翻译未配置：请在 设置 → 划词翻译 里填写翻译服务密钥".to_string(),
            );
            return Err(
                "翻译未配置（config.json 的 selectedAction.translate 缺少密钥）".to_string(),
            );
        };
        let text = text.to_string();
        std::thread::spawn(move || {
            match crate::translatehost::translate_blocking(&cfg, &text) {
                // 成功：开一个真正的翻译结果窗口（原文/译文/复制/重译）。
                Ok(zh) => {
                    let retranslate_cfg = cfg.clone();
                    let retranslate: Option<crate::translatewin::Retranslate> =
                        Some(std::sync::Arc::new(move |source: &str| {
                            crate::translatehost::translate_blocking(&retranslate_cfg, source)
                                .map_err(|e| e.to_string())
                        }));
                    crate::translatewin::show_result(
                        text,
                        zh,
                        crate::translatewin::provider_label(cfg.provider.as_str()),
                        retranslate,
                    );
                }
                // 失败：短提示条（错误信息不适合占一个大窗口）。
                Err(e) => crate::tiptqueue::push(format!("翻译失败：{e}")),
            }
        });
        Ok(())
    }
}

/// 在指定工作目录下启动程序。
///
/// # 为什么用 `SetCurrentDirectory` 而不是给 `ShellExecuteW` 传 `lpDirectory`
///
/// `shell_execute` 的签名是 `(target, args)`，没有工作目录参数。
/// 改它的签名会影响已有调用方；而 `lpDirectory` 对**非 exe 目标**（URL、文件夹）
/// 也无意义。
///
/// 这里用「临时切目录 → 启动 → 还原」，与 AHK 的 `Run(target, working_dir)`
/// 行为一致（AHK 内部也是 `SetCurrentDirectory` + `CreateProcess`）。
///
/// # 🔴 进程级全局状态
///
/// `SetCurrentDirectory` 改的是**整个进程**的 cwd，不是线程的。
/// 本引擎是单线程主循环 + 钩子回调不碰文件系统，所以可接受。
/// 但如果将来有多线程读写相对路径，这里会冲突 —— 那时应改为直接调
/// `CreateProcessW` 并传 `lpCurrentDirectory`。
fn run_with_dir(target: &str, dir: &str) -> Result<(), String> {
    // 空串等同「不指定工作目录」—— 配置里 workingDir 缺省会解析成空串。
    // 不特判会让 `set_current_dir("")` 失败，整个动作报错。
    if dir.is_empty() {
        return crate::winexec::shell_execute(target, None);
    }
    let old = std::env::current_dir().ok();
    if let Err(e) = std::env::set_current_dir(dir) {
        return Err(format!("切换工作目录到 {dir} 失败: {e}"));
    }
    let result = crate::winexec::shell_execute(target, None);
    // 无论启动成败都要还原 —— 失败时留在错误的 cwd 会让后续所有相对路径出错。
    if let Some(old) = old {
        let _ = std::env::set_current_dir(old);
    }
    result
}

/// 弹菜单让用户按序号选一条规则，返回选中的下标。
///
/// 对应 AHK `SelectedAction._RunMenu`（`Menu.ahk:10-120`）。
///
/// # 与 AHK 的差异：等待方式
///
/// AHK 用 `InputHook("T5", "{Esc}123456789")` + `ih.Wait()` —— **阻塞**，
/// 期间 `Suspend(true)` 并停用主热键，所以用户按 `1` 不会被当成热键。
///
/// Rust 版这里是**动作线程**，不能阻塞钩子；但也不能让按键漏进主循环 ——
/// 主循环会把 `1` 当热键处理。所以接管键盘的方式不同：
///
///   1. 置 `MENU_ACTIVE`，钩子回调看到就吞键并投进菜单通道
///   2. 本线程跑自己的消息泵，让菜单窗能重绘
///   3. 从通道取按键，按 1-9 / Esc / 超时判定
///
/// # 返回
///
/// `Some(idx)` = 用户选了第 idx 项；`None` = 取消（Esc / 超时 / 窗口没了）。
/// 取消不是错误 —— 调用方不该把它当失败上报。
pub fn run_menu(layout: &kf_core::samenu::MenuLayout) -> Option<usize> {
    use kf_core::samenu::{close_menu, is_timed_out, open_menu, FadeStep, Generation};
    use std::time::{Duration, Instant};

    let mut surface = super::menusurface::WinMenuSurface::new();
    let mut gen = Generation::new();
    let (win, mut fade) = open_menu(&mut surface, layout, &mut gen)?;

    // 淡入。
    loop {
        let seq = fade.spec().seq;
        match fade.next(gen.is_current(seq)) {
            FadeStep::Continue(a) => {
                surface.set_alpha(win, a);
                std::thread::sleep(Duration::from_millis(16));
            }
            FadeStep::Finish(a) => {
                surface.set_alpha(win, a);
                break;
            }
            FadeStep::Abandon { .. } => break,
        }
    }

    // 接管键盘，等用户选择。
    super::MENU_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    let start = Instant::now();
    let mut chosen: Option<usize> = None;

    while !is_timed_out(start.elapsed().as_millis() as u64) {
        // 消息泵：分层窗口需要处理 WM_PAINT 才会画出来。
        super::menusurface::pump_once();

        let Some(ev) = super::take_menu_key() else {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        };
        if !ev.down {
            continue;
        }
        if ev.vk == 0x1B {
            break;
        }
        if (0x31..=0x39).contains(&ev.vk) {
            let digit = ((ev.vk - 0x30) as i32).to_string();
            chosen = layout.lookup(&digit);
            break;
        }
        // 其它键：AHK 的 InputHook 白名单外不结束，继续等。
    }

    super::MENU_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);

    // 关闭：淡出 + 销毁。
    let mut out_fade = close_menu(&mut gen);
    loop {
        let seq = out_fade.spec().seq;
        match out_fade.next(gen.is_current(seq)) {
            FadeStep::Continue(a) => {
                surface.set_alpha(win, a);
                std::thread::sleep(Duration::from_millis(16));
            }
            FadeStep::Finish(a) => {
                surface.set_alpha(win, a);
                break;
            }
            FadeStep::Abandon { .. } => break,
        }
    }
    surface.hide_window(win);

    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 端到端：注册表路径真的会启动 regedit，并写入 LastKey。
    ///
    /// # 这条测试补的是什么
    ///
    /// Round 76 实测：引擎打印「执行完成」，但 regedit 没启动。
    /// 当时以为是 `execute` 坏了 —— 实际是 `get_selection` 拿不到内容，
    /// 根本没走到 `execute`。
    ///
    /// 这条测试**绕开 get_selection**，直接验 `execute` 的行为，
    /// 把「动作执行」与「取选中内容」两个环节分开证明。
    ///
    /// # 🔴 为什么必须 `#[ignore]`
    ///
    /// 它会**真的**启动 `regedit.exe`、**真的**写 `HKCU\...\Applets\Regedit` 的
    /// `LastKey`、再强杀 regedit。以前它是默认跑的 —— 于是每次 `cargo test`
    /// 都在用户屏幕上弹一个注册表窗口（用户实测「每次编辑或测试总是弹出一个
    /// 注册表窗口」）。
    ///
    /// 单元测试不该产生系统副作用：改用户的注册表值、抢用户的焦点。
    /// 需要这条端到端验证时手动跑：
    ///
    /// ```text
    /// cargo test -p kf-engine -- --ignored registry_path_actually_launches_regedit
    /// ```
    #[test]
    #[ignore = "会真的启动 regedit 并写 HKCU 注册表；只在手动端到端验证时跑"]
    fn registry_path_actually_launches_regedit() {
        use kf_core::selectedaction::{execute, Executed, Rule};

        const LASTKEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Applets\Regedit";

        // 记下原值，测完恢复
        let before = kf_win::regkey::read_string(LASTKEY, Some("LastKey"))
            .ok()
            .flatten();

        let mut host = WinActionHost::new();
        let rule = Rule {
            entry: kf_core::selectedaction::Entry {
                match_type: kf_core::selectedaction::MatchType::TextType,
                match_value: "path".to_string(),
                key: 1,
            },
            action: "open_path".to_string(),
            action_value: String::new(),
            working_dir: String::new(),
            name: "open_path".to_string(),
        };

        let content = r"HKCU\Control Panel\Desktop";
        let result = execute(&rule, content, &mut host);

        // 恢复 LastKey
        if let Some(v) = before {
            let _ = kf_win::regkey::write_string(LASTKEY, "LastKey", &v);
        }

        assert_eq!(result, Executed::Done, "注册表路径应执行成功");

        // regedit 是异步启动的，给它一点时间
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let running = crate::winexec::process_exists_by_name("regedit.exe");
        if running {
            let _ = crate::winexec::close_process_and_wait("regedit.exe", 2000);
        }
        assert!(running, "execute 返回 Done，就必须真的启动了 regedit");
    }

    #[test]
    fn new_constructs_without_side_effects() {
        // 构造不该碰任何系统资源
        let _h = WinActionHost::new();
    }

    /// 🔴 不存在的键必须返回 `None`，不能 panic。
    ///
    /// `sahandlers.rs:122-123` 要求不区分「不存在」与「读不到」。
    #[test]
    fn reading_a_missing_key_returns_none() {
        let mut h = WinActionHost::new();
        let got = h.read_registry_string(
            r"HKCU\Software\KeyFlux-NoSuchKey-😀-test",
            Some("NoSuchValue"),
        );
        assert_eq!(got, None);
    }

    #[test]
    fn process_exists_finds_a_running_process() {
        // 用**当前测试进程自己**的映像名 —— 它一定在运行。
        //
        // 🔴 第一版写死 `kf-engine.exe` 并断言「自己应当在运行」，但测试跑在
        //    `kf-engine-<hash>.exe` 这样的临时映像里，名字不匹配 ⇒ 断言失败。
        //    这是测试假设错了，不是代码错。
        let me = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .expect("能取到自己的映像名");
        let mut h = WinActionHost::new();
        assert!(h.process_exists(&me), "{me} 应当在运行");
    }

    #[test]
    fn process_exists_is_false_for_nonsense_name() {
        let mut h = WinActionHost::new();
        assert!(!h.process_exists("no-such-process-😀.exe"));
    }
}
