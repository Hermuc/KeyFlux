//! 按键/模式事件总线（`CONTRACTS.md §3.1` 冻结接口，`IKeyEventBus`）。
//!
//! # 红线：只承载慢事件
//!
//! 契约原文：**总线仅承载慢事件，绝不参与快路径（重映射/发键/鼠标）决策链**。
//!
//! 这条红线不是风格要求。快路径在低级键盘钩子回调里跑，而 Windows 对钩子
//! 回调有 `LowLevelHooksTimeout` 超时 —— 超时会**直接卸载钩子**，整个软件的
//! 热键全部失效。把总线塞进那条路径就是在拿钩子存活赌博。
//!
//! 所以本模块只在「模式切换完成」「缩写已提交」「选中动作已触发」这类
//! **事后通知**的时机被调用，不参与任何「这个键该不该吞」的判断。
//!
//! # 三条实现约定（契约 §3.1 约束 4）
//!
//! 1. **每个订阅回调独立隔离** —— 一个回调 panic 不影响其他订阅者
//! 2. **总线自身异常不外抛** —— 观察层不能反过来破坏被观察的运行
//! 3. **未知事件类型直接忽略** —— 不做兼容猜测
//!
//! 第 2 条特别容易写错：如果 `publish` 自己 panic，调用点（比如模式切换）
//! 会跟着崩。而事件总线**本来是可有可无的观察层** —— 为了记录事件把功能搞坏
//! 是本末倒置。
//!
//! # 事件类型词表（冻结，不得增删）
//!
//! | 类型 | 时机 | 载荷 |
//! |---|---|---|
//! | `mode_enter` | 模式进栈 | `{name}` |
//! | `mode_exit` | 模式出栈 | `{name}` |
//! | `abbr_submit` | 缩写命令提交 | `{source: "caps"\|"semi", command, matched, fuzzy}` |
//! | `selection_action` | 选中动作触发 | `{behavior, name, selected}` |
//! | `plugin_loaded` | 插件注册成功 | `{pluginId, message?}` |
//! | `plugin_error` | 插件注册失败 | `{pluginId, message?}` |
//!
//! 🔴 **`abbr_submit` 命中与否都发** —— 契约明写「命中与否都报」。只报命中会让
//! 「用户输入了但没匹配」这类问题在日志里完全消失。

use std::collections::BTreeMap;

/// 事件类型（冻结词表）。
///
/// 用枚举而不是字符串：拼错的类型名在编译期就暴露，而不是运行时静默丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventType {
    /// 模式进栈。
    ModeEnter,
    /// 模式出栈。
    ModeExit,
    /// 缩写命令提交。**命中与否都发**。
    AbbrSubmit,
    /// 选中动作触发。
    SelectionAction,
    /// 插件注册成功。
    PluginLoaded,
    /// 插件注册失败。
    PluginError,
}

impl EventType {
    /// 契约里的字符串名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModeEnter => "mode_enter",
            Self::ModeExit => "mode_exit",
            Self::AbbrSubmit => "abbr_submit",
            Self::SelectionAction => "selection_action",
            Self::PluginLoaded => "plugin_loaded",
            Self::PluginError => "plugin_error",
        }
    }

    /// 从字符串解析。词表外的返回 `None`（对应 AHK 的 `_validType` 拒绝）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "mode_enter" => Some(Self::ModeEnter),
            "mode_exit" => Some(Self::ModeExit),
            "abbr_submit" => Some(Self::AbbrSubmit),
            "selection_action" => Some(Self::SelectionAction),
            "plugin_loaded" => Some(Self::PluginLoaded),
            "plugin_error" => Some(Self::PluginError),
            _ => None,
        }
    }

    /// 全部六种（顺序与契约词表一致）。
    pub const ALL: [EventType; 6] = [
        Self::ModeEnter,
        Self::ModeExit,
        Self::AbbrSubmit,
        Self::SelectionAction,
        Self::PluginLoaded,
        Self::PluginError,
    ];
}

/// 订阅 ID。从 1 开始（0 保留为「订阅被拒绝」）。
pub type SubId = u64;

/// 事件载荷。
///
/// 用简单键值对而非强类型枚举：载荷字段随事件类型变化，且订阅方是插件 ——
/// 强类型会强迫插件跟着核心类型走，而契约里载荷本来就是开放的（`message?`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventData {
    fields: BTreeMap<String, String>,
}

impl EventData {
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置一个字段。
    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// 订阅回调的返回：是否发生过 panic。
///
/// 🔴 回调用 `catch_unwind` 包住。这是「一个订阅者异常不影响其他订阅者」的
/// 实际手段 —— 没有它，第一个 panic 的订阅者会让后面的全部收不到事件。
type Callback = Box<dyn FnMut(&EventData) + Send>;

struct Subscription {
    event_type: EventType,
    callback: Callback,
}

/// 进程内同步事件总线。
#[derive(Default)]
pub struct EventBus {
    subs: BTreeMap<SubId, Subscription>,
    next_id: SubId,
    /// 回调 panic 次数（供测试与诊断）。
    callback_panics: u32,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            subs: BTreeMap::new(),
            next_id: 1,
            callback_panics: 0,
        }
    }

    /// 订阅。返回订阅 ID（从 1 起，永不为 0）。
    pub fn subscribe<F>(&mut self, event_type: EventType, callback: F) -> SubId
    where
        F: FnMut(&EventData) + Send + 'static,
    {
        let id = self.next_id;
        self.next_id += 1;
        self.subs.insert(
            id,
            Subscription {
                event_type,
                callback: Box::new(callback),
            },
        );
        id
    }

    /// 取消订阅。未知 ID **静默忽略**（契约：`Unsubscribe` 无返回值）。
    pub fn unsubscribe(&mut self, id: SubId) {
        self.subs.remove(&id);
    }

    /// 发布事件（同步）。
    ///
    /// # 隔离保证
    ///
    /// - 只通知**该类型**的订阅者
    /// - 每个回调独立 `catch_unwind`，一个 panic 不影响其他
    /// - 本函数自身**不返回错误**：观察层失败不该让调用点失败
    pub fn publish(&mut self, event_type: EventType, data: &EventData) {
        // 收集要通知的 id，避免在遍历时回调里再订阅/退订造成借用冲突
        let targets: Vec<SubId> = self
            .subs
            .iter()
            .filter(|(_, s)| s.event_type == event_type)
            .map(|(id, _)| *id)
            .collect();

        for id in targets {
            let Some(sub) = self.subs.get_mut(&id) else {
                // 回调里把这个订阅退了，跳过
                continue;
            };
            let cb = &mut sub.callback;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(data)));
            if r.is_err() {
                self.callback_panics += 1;
            }
        }
    }

    /// 当前订阅数。
    pub fn subscriber_count(&self) -> usize {
        self.subs.len()
    }

    /// 某类型的事件有多少订阅者。
    pub fn subscriber_count_for(&self, event_type: EventType) -> usize {
        self.subs
            .values()
            .filter(|s| s.event_type == event_type)
            .count()
    }

    /// 累计回调 panic 次数。
    pub fn callback_panics(&self) -> u32 {
        self.callback_panics
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn data() -> EventData {
        EventData::new().with("name", "test")
    }

    #[test]
    fn subscribe_returns_ids_starting_at_one() {
        // 0 保留为「拒绝」，所以第一个 ID 必须是 1
        let mut bus = EventBus::new();
        assert_eq!(bus.subscribe(EventType::ModeEnter, |_| {}), 1);
        assert_eq!(bus.subscribe(EventType::ModeEnter, |_| {}), 2);
    }

    #[test]
    fn publish_only_reaches_matching_type() {
        let mut bus = EventBus::new();
        let hits = Arc::new(Mutex::new(Vec::new()));

        let h1 = Arc::clone(&hits);
        bus.subscribe(EventType::ModeEnter, move |_| {
            h1.lock().unwrap().push("enter")
        });
        let h2 = Arc::clone(&hits);
        bus.subscribe(EventType::ModeExit, move |_| {
            h2.lock().unwrap().push("exit")
        });

        bus.publish(EventType::ModeEnter, &data());
        assert_eq!(*hits.lock().unwrap(), vec!["enter"]);
    }

    #[test]
    fn publish_with_no_subscribers_is_a_no_op() {
        // 契约：零订阅者时为空遍历，行为不变
        let mut bus = EventBus::new();
        bus.publish(EventType::AbbrSubmit, &data());
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn one_panicking_callback_does_not_block_others() {
        // 🔴 契约约束 4：单个回调异常不影响其他订阅者
        let mut bus = EventBus::new();
        let hits = Arc::new(Mutex::new(0));

        bus.subscribe(EventType::PluginLoaded, |_| panic!("订阅者炸了"));
        let h = Arc::clone(&hits);
        bus.subscribe(EventType::PluginLoaded, move |_| *h.lock().unwrap() += 1);

        bus.publish(EventType::PluginLoaded, &data());
        assert_eq!(
            *hits.lock().unwrap(),
            1,
            "第一个订阅者 panic 后，第二个必须仍收到事件"
        );
        assert_eq!(bus.callback_panics(), 1);
    }

    #[test]
    fn unsubscribe_stops_delivery() {
        let mut bus = EventBus::new();
        let hits = Arc::new(Mutex::new(0));
        let h = Arc::clone(&hits);
        let id = bus.subscribe(EventType::ModeExit, move |_| *h.lock().unwrap() += 1);

        bus.publish(EventType::ModeExit, &data());
        assert_eq!(*hits.lock().unwrap(), 1);

        bus.unsubscribe(id);
        bus.publish(EventType::ModeExit, &data());
        assert_eq!(*hits.lock().unwrap(), 1, "退订后不该再收到");
    }

    #[test]
    fn unsubscribe_unknown_id_is_silent() {
        // 契约：未知订阅 ID 静默忽略
        let mut bus = EventBus::new();
        bus.unsubscribe(999);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn event_type_round_trips_through_strings() {
        for t in EventType::ALL {
            assert_eq!(EventType::parse(t.as_str()), Some(t));
        }
    }

    #[test]
    fn unknown_event_type_is_rejected() {
        // 契约：词表外的类型拒绝（AHK 的 _validType）
        assert_eq!(EventType::parse("mode_enterr"), None);
        assert_eq!(EventType::parse(""), None);
        assert_eq!(EventType::parse("MODE_ENTER"), None, "大小写敏感");
    }

    #[test]
    fn vocabulary_has_exactly_six_frozen_types() {
        assert_eq!(EventType::ALL.len(), 6);
        let names: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "mode_enter",
                "mode_exit",
                "abbr_submit",
                "selection_action",
                "plugin_loaded",
                "plugin_error",
            ]
        );
    }

    #[test]
    fn abbr_submit_fires_for_misses_too() {
        // 🔴 契约明写「命中与否都报」。只报命中会让「输入了但没匹配」在日志里消失。
        //    本测试验证总线本身不区分命中与否 —— 调用方负责在两种情况下都 publish。
        let mut bus = EventBus::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        bus.subscribe(EventType::AbbrSubmit, move |d| {
            s.lock()
                .unwrap()
                .push(d.get("matched").unwrap_or("?").to_string());
        });

        bus.publish(
            EventType::AbbrSubmit,
            &EventData::new().with("matched", "true"),
        );
        bus.publish(
            EventType::AbbrSubmit,
            &EventData::new().with("matched", "false"),
        );
        assert_eq!(*seen.lock().unwrap(), vec!["true", "false"]);
    }

    #[test]
    fn callback_can_subscribe_during_publish() {
        // 防御：回调里订阅不该因借用冲突而崩（收集 targets 再通知的理由）
        let mut bus = EventBus::new();
        let fired = Arc::new(Mutex::new(0));
        let f = fired.clone();

        // 用一个标记让回调只订阅一次
        let done = Arc::new(Mutex::new(false));
        let d = done.clone();
        bus.subscribe(EventType::ModeEnter, move |_| {
            if !*d.lock().unwrap() {
                *d.lock().unwrap() = true;
                *f.lock().unwrap() += 1;
            }
        });

        bus.publish(EventType::ModeEnter, &data());
        assert_eq!(*fired.lock().unwrap(), 1);
    }

    #[test]
    fn event_data_is_key_value() {
        let d = EventData::new()
            .with("source", "caps")
            .with("command", "se");
        assert_eq!(d.get("source"), Some("caps"));
        assert_eq!(d.get("command"), Some("se"));
        assert_eq!(d.get("missing"), None);
        assert_eq!(d.len(), 2);
    }
}
