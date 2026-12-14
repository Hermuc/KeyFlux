//! 从配置构建热键绑定计划。
//!
//! # 为什么要单独一层
//!
//! kf-engine 之前直接在 main 里遍历 `cfg.keymaps` 插表，有两个缺陷：
//!
//! 1. **没检查 `enable`** —— 生产配置里 16 个模式只有 5 个是启用的，
//!    把禁用的也注册进去会让判定与 AHK 实际行为不一致。
//! 2. **没注册子热键** —— 只插了模式引导键（`*CapsLock`），进入模式后
//!    按下的 `*c` / `*z` / `*i` 全部查不到，等于模式内功能全废。
//!
//! 这一层把「配置 → 应注册哪些绑定」变成纯数据，可单测、可审计
//! （跳过了什么、为什么跳过都记录下来）。
//!
//! # 三类需要区别对待的「子项」
//!
//! | 类别 | 判据 | 处理 |
//! |---|---|---|
//! | 缩写命令 | 所属模式的 `hotkey` 是伪热键（`capslockAbbr` 等） | 不注册为按键 |
//! | 鼠标键 | `*LButton` / `*WheelUp` 等 | 本阶段不处理（需鼠标钩子） |
//! | `singlePress` | 字面量 | 不是按键，是「单击动作」语义 |

use crate::chord::{is_pseudo_hotkey, parse_ahk_hotkey, Device, ParsedHotkey, GLOBAL_HOTKEY_MODE};
use crate::config::legacy::{LegacyAction, LegacyConfig, LegacyKeymap};
use crate::hotkey::ModeRegistry;

/// 构造热键动作标识：`<模式名>:<键名>`。
///
/// # 为什么要单独一个函数
///
/// 这个格式原先在仓库里出现 **7 次**（本文件 2 处构造、`kf-engine/src/main.rs`
/// 5 处构造或反查）。散着写的问题是格式一旦要变（分隔符、转义规则），得同时
/// 改 7 个地方，漏一个就变成「某些热键查不到自己的动作」—— 只在运行时暴露。
///
/// # 这是用户可见的契约
///
/// `--exec-test` 的参数就是它（例：`Abbreviation:dq`）。所以格式**不能随意改**；
/// 加这个函数是为了把「将来要改」的成本降到一处，不是为了现在改。
pub fn make_action_id(mode_name: &str, key: &str) -> String {
    format!("{mode_name}:{key}")
}

/// 一条可注册的绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedBinding {
    /// 配置里的原始键名（如 `*c`），用于日志与对账
    pub key: String,
    /// 解析后的按键
    pub parsed: ParsedHotkey,
    /// 动作标识（`<模式名>:<键名>`），便于在日志里定位
    pub action_id: String,
    /// 窗口守卫（HK-07）。来自该键**第一个**动作的 `conditionType`+`winTitle`。
    ///
    /// # 为什么取第一个动作
    ///
    /// AHK 的 `ActionList` 允许同一键挂多个动作、各带自己的条件，
    /// 运行时取「第一个条件命中的」。Rust 侧 `ModeTable` 也支持同 vk 多绑定
    /// （`insert` 追加到列表），但一个 `LegacyAction` 对应一条 `LoadedBinding` ——
    /// 所以这里只取第一个动作的条件，与「按注册顺序取第一个命中」语义一致。
    pub guard: crate::hotkeyguard::HotkeyGuard,
}

/// 一个要创建的模式。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadedMode {
    /// 模式名
    pub name: String,
    /// 引导键。`None` 表示该模式没有真实引导键（如 `settings`）。
    pub leader: Option<ParsedHotkey>,
    /// 模式下层的按键绑定
    pub bindings: Vec<LoadedBinding>,
    /// 🔴 进入模式的延迟（毫秒，配置字段 `delay`）。
    ///
    /// 对应 AHK `KeymapManager.ahk:46-67` 的 `_handleDelay`。
    /// 生产配置里 `F 模式`（引导键 = 裸 `f`）配的是 100ms。
    pub delay_ms: u64,
    /// 🔴 引导键是否通配修饰符：`hotkey` 带 `*` 前缀 = true，否则 = false。
    ///
    /// F 模式 `hotkey='f'` → false → Shift+F 不触发（AHK 行为）。
    /// CapsLock `hotkey='*CapsLock'` → true → 任意修饰符都命中。
    pub leader_wildcard: bool,
    /// 单击引导键时要补发的虚拟键码（singlePress 的目标键）。
    ///
    /// 原本 singlePress 只拼一个动作 id，交给动作系统执行 keysToSend。
    /// 那条链路要过 ACTIONS 队列 -> 主循环轮询（每轮 sleep 5ms）-> SendInput，
    /// 实测入队到执行间隔 16ms，主循环忙时能到 437ms。
    /// 用户感知就是「单独点 f 卡一下」。
    ///
    /// 而打字时走 SwallowAndReplay -> tap_vk（keybd_event），几乎无延迟。
    /// 同一个「按 f」两种手感，差别全在这条绕路。
    ///
    /// 把目标键提前解析出来，gate 就能直接返回补发请求，跳过动作系统。
    ///
    /// None = 该模式的 singlePress 不是「单个按键」（比如发组合键或文本），
    /// 这种情况仍走原来的动作系统 —— 那里能处理任意 keysToSend。
    pub single_press_key: Option<u16>,
}

/// 跳过一项的原因（可审计）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// 模式 `enable=false`
    ModeDisabled,
    /// 模式的 `hotkey` 是伪热键（缩写命令模式）
    PseudoMode,
    /// 键名无法解析
    UnparsableKey(String),
    /// 鼠标键（能解析出 vk，但键盘钩子收不到，需 WH_MOUSE_LL）
    MouseKey,
    /// `singlePress` 特殊项
    SinglePress,
}

/// 跳过记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// 模式名
    pub mode: String,
    /// 键名
    pub key: String,
    /// 原因
    pub reason: SkipReason,
}

/// 完整的绑定计划。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingPlan {
    /// 全局热键表（来自 `customHotkeys` 模式）。绑定进 index 0。
    pub global: LoadedMode,
    /// 要创建的模式（只含 `enable=true` 的按键模式）
    pub modes: Vec<LoadedMode>,
    /// 被跳过的项
    pub skipped: Vec<Skipped>,
}

/// 取某个键的窗口守卫（HK-07）。
///
/// 从该键**第一个**动作的 `conditionType` + `winTitle` 构造。
/// 键没有动作（理论上不该发生）时返回无守卫。
///
/// # 为什么不是「合并所有动作的条件」
///
/// AHK 的 `ActionList.Run()` 是「按顺序找第一个条件命中的」，
/// 不是「所有条件都满足」。Rust 侧一条 `LoadedBinding` 对应一个动作，
/// 多动作由 `ModeTable` 的同 vk 多绑定承载 —— 所以这里只取第一个，
/// 与 AHK 的遍历顺序一致。
/// 从 `singlePress` 的动作里取出「要发的单个按键」。
///
/// # 只处理最简单的形态
///
/// 生产配置里 `F 模式:singlePress` 是 `{blind}{f}` —— 意图就是「把 f 还回去」。
/// 这种能直接映射成一个 vk，交给 `gate` 用快速补发路径（`tap_vk`），
/// 省掉「ACTIONS 队列 → 主循环轮询 → SendInput」那条 16ms 起步的绕路。
///
/// 其它形态一律返回 `None`，仍走原来的动作系统：
///
/// - 组合键（`^c`、`{LAlt}{Tab}`）
/// - 文本（`hello`）
/// - AHK 表达式（`ahk-expression: ...`）
/// - 一次发多个键（`{blind}{f}{g}`）
///
/// 宁可慢一点也不要猜错：猜错会发出用户没要的键。
fn single_key_of_action(a: &LegacyAction) -> Option<u16> {
    let keys = a.keys_to_send.as_deref()?;
    let inner = keys.trim();
    // 去掉 `{blind}` / `{Blind}` 前缀（不区分大小写）
    let inner = inner
        .strip_prefix("{blind}")
        .or_else(|| inner.strip_prefix("{Blind}"))
        .unwrap_or(inner)
        .trim();
    // 必须是单个 `{X}` 或单个裸字符
    let name = if let Some(rest) = inner.strip_prefix('{') {
        rest.strip_suffix('}')?
    } else {
        // 裸字符：只接受单个 ASCII 可见字符（避免把 `^c`、`hello` 当按键）
        if inner.chars().count() != 1 {
            return None;
        }
        inner
    };
    vk_of_key_name(name)
}

/// 把 AHK 的键名映射成虚拟键码。只覆盖 `singlePress` 会用的单键形态。
fn vk_of_key_name(name: &str) -> Option<u16> {
    let n = name.trim();
    if n.chars().count() == 1 {
        let c = n.chars().next()?;
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_uppercase() as u16);
        }
        if c.is_ascii_digit() {
            return Some(c as u16);
        }
    }
    let lower = n.to_ascii_lowercase();
    Some(match lower.as_str() {
        "space" => 0x20,
        "tab" => 0x09,
        "enter" => 0x0D,
        "esc" | "escape" => 0x1B,
        "backspace" => 0x08,
        ";" => 0xBA,
        "," => 0xBC,
        "." => 0xBE,
        "/" => 0xBF,
        "`" => 0xC0,
        "[" => 0xDB,
        "]" => 0xDD,
        "\\" => 0xDC,
        "'" => 0xDE,
        "-" => 0xBD,
        "=" => 0xBB,
        _ => return None,
    })
}

fn guard_of(km: &LegacyKeymap, key: &str) -> crate::hotkeyguard::HotkeyGuard {
    km.hotkeys
        .get(key)
        .and_then(|acts| acts.first())
        .map(|a| {
            crate::hotkeyguard::HotkeyGuard::from_config(a.condition_type, a.win_title.as_deref())
        })
        .unwrap_or_default()
}

impl BindingPlan {
    /// 从配置构建计划。
    pub fn from_config(cfg: &LegacyConfig) -> Self {
        let mut plan = BindingPlan::default();

        for km in &cfg.keymaps {
            if !km.enable {
                plan.skipped.push(Skipped {
                    mode: km.name.clone(),
                    key: km.hotkey.clone(),
                    reason: SkipReason::ModeDisabled,
                });
                continue;
            }

            // `customHotkeys` = 全局热键表：绑定要进 index 0，不建新模式
            if km.hotkey == GLOBAL_HOTKEY_MODE {
                let mut bindings = Vec::new();
                for key in km.hotkeys.keys() {
                    if key == "singlePress" {
                        plan.skipped.push(Skipped {
                            mode: km.name.clone(),
                            key: key.clone(),
                            reason: SkipReason::SinglePress,
                        });
                        continue;
                    }
                    match parse_ahk_hotkey(key) {
                        Ok(p) if p.device == Device::Mouse => plan.skipped.push(Skipped {
                            mode: km.name.clone(),
                            key: key.clone(),
                            reason: SkipReason::MouseKey,
                        }),
                        Ok(p) => bindings.push(LoadedBinding {
                            key: key.clone(),
                            parsed: p,
                            guard: guard_of(km, key),
                            action_id: make_action_id(&km.name, key),
                        }),
                        Err(e) => plan.skipped.push(Skipped {
                            mode: km.name.clone(),
                            key: key.clone(),
                            reason: SkipReason::UnparsableKey(e),
                        }),
                    }
                }
                plan.global.bindings = bindings;
                continue;
            }

            // 伪热键 = 缩写命令模式：它的 hotkeys 是缩写串，不是按键
            if km.hotkey.is_empty() || is_pseudo_hotkey(&km.hotkey) {
                plan.skipped.push(Skipped {
                    mode: km.name.clone(),
                    key: km.hotkey.clone(),
                    reason: SkipReason::PseudoMode,
                });
                continue;
            }

            let leader = match parse_ahk_hotkey(&km.hotkey) {
                Ok(p) => p,
                Err(e) => {
                    plan.skipped.push(Skipped {
                        mode: km.name.clone(),
                        key: km.hotkey.clone(),
                        reason: SkipReason::UnparsableKey(e),
                    });
                    continue;
                }
            };

            let mut bindings = Vec::new();
            for key in km.hotkeys.keys() {
                if key == "singlePress" {
                    plan.skipped.push(Skipped {
                        mode: km.name.clone(),
                        key: key.clone(),
                        reason: SkipReason::SinglePress,
                    });
                    continue;
                }
                match parse_ahk_hotkey(key) {
                    Ok(p) if p.device == Device::Mouse => {
                        plan.skipped.push(Skipped {
                            mode: km.name.clone(),
                            key: key.clone(),
                            reason: SkipReason::MouseKey,
                        });
                    }
                    Ok(p) => bindings.push(LoadedBinding {
                        key: key.clone(),
                        parsed: p,
                        guard: guard_of(km, key),
                        action_id: make_action_id(&km.name, key),
                    }),
                    Err(e) => plan.skipped.push(Skipped {
                        mode: km.name.clone(),
                        key: key.clone(),
                        reason: SkipReason::UnparsableKey(e),
                    }),
                }
            }

            plan.modes.push(LoadedMode {
                name: km.name.clone(),
                leader: Some(leader),
                bindings,
                // 配置 `delay` 是 Option<i64>；缺失/负数按 0。
                delay_ms: km.delay.unwrap_or(0).max(0) as u64,
                leader_wildcard: km.hotkey.starts_with('*'),
                single_press_key: km
                    .hotkeys
                    .get("singlePress")
                    .and_then(|acts| acts.first())
                    .and_then(single_key_of_action),
            });
        }

        plan
    }

    /// 可注册的绑定总数（含引导键）。
    pub fn total_bindings(&self) -> usize {
        self.global.bindings.len()
            + self
                .modes
                .iter()
                .map(|m| m.bindings.len() + usize::from(m.leader.is_some()))
                .sum::<usize>()
    }

    /// 装入一个 `ModeRegistry`。返回 (模式名 -> 表下标) 的映射。
    pub fn load_into(&self, registry: &mut ModeRegistry) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        // 全局热键进 index 0（`ModeRegistry::new()` 已建好那张表）
        for b in &self.global.bindings {
            registry
                .table_mut(0)
                .insert(b.parsed.vk, b.parsed.to_binding(b.action_id.clone()));
        }
        for m in &self.modes {
            let idx = registry.add_mode();
            if let Some(leader) = m.leader {
                registry
                    .table_mut(idx)
                    .insert(leader.vk, leader.to_binding(format!("leader:{}", m.name)));
            }
            for b in &m.bindings {
                registry
                    .table_mut(idx)
                    .insert(b.parsed.vk, b.parsed.to_binding(b.action_id.clone()));
            }
            // 登记单击目标键：`gate` 用它走快速补发，跳过动作队列。
            if let Some(vk) = m.single_press_key {
                registry.set_single_press(idx, vk);
            }
            out.push((m.name.clone(), idx));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::legacy::{LegacyAction, LegacyKeymap};

    fn km(name: &str, hotkey: &str, enable: bool, subs: &[&str]) -> LegacyKeymap {
        let mut k = LegacyKeymap {
            name: name.into(),
            hotkey: hotkey.into(),
            enable,
            ..Default::default()
        };
        for s in subs {
            k.hotkeys
                .insert(s.to_string(), vec![LegacyAction::default()]);
        }
        k
    }

    #[test]
    fn pseudo_modes_do_not_register_keys() {
        // Command / Abbreviation 的 hotkey 是 capslockAbbr / semicolonAbbr，
        // 它们的 hotkeys 是缩写串（cw / dl / edge），绝不能当按键注册
        let cfg = LegacyConfig {
            keymaps: vec![km("Command", "capslockAbbr", true, &["cw", "dl", "edge"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        assert!(plan.modes.is_empty(), "伪热键模式不应产生按键绑定");
        assert!(plan
            .skipped
            .iter()
            .any(|s| s.reason == SkipReason::PseudoMode));
    }

    #[test]
    fn sub_hotkeys_are_registered() {
        let cfg = LegacyConfig {
            keymaps: vec![km("CapsLock", "*CapsLock", true, &["*a", "*b", "*c"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        assert_eq!(plan.modes.len(), 1);
        assert_eq!(plan.modes[0].bindings.len(), 3, "三个子热键都要注册");
        // 引导键也算一个
        assert_eq!(plan.total_bindings(), 4);
    }

    #[test]
    fn single_press_is_skipped_not_registered_as_key() {
        let cfg = LegacyConfig {
            keymaps: vec![km("CapsLock", "*CapsLock", true, &["*a", "singlePress"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        assert_eq!(plan.modes[0].bindings.len(), 1);
        assert!(plan
            .skipped
            .iter()
            .any(|s| s.reason == SkipReason::SinglePress));
    }

    #[test]
    fn mouse_keys_are_skipped_as_mouse_device() {
        let cfg = LegacyConfig {
            keymaps: vec![km("CapsLock", "*CapsLock", true, &["*LButton", "*a"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        assert_eq!(plan.modes[0].bindings.len(), 1, "只保留 *a，鼠标键跳过");
        assert!(
            plan.skipped
                .iter()
                .any(|s| s.reason == SkipReason::MouseKey),
            "鼠标键必须以 MouseKey 原因跳过"
        );
    }

    #[test]
    fn custom_hotkeys_go_into_the_global_table() {
        // `customHotkeys` 在 AHK 里特判映射到 GlobalKeymap（不建新模式）。
        // 若当成伪热键跳过，`!'`(重载) / `!+'`(暂停) / `!f17` 会全部失效。
        let cfg = LegacyConfig {
            keymaps: vec![
                km("CapsLock", "*CapsLock", true, &[]),
                km("Custom Hotkeys", GLOBAL_HOTKEY_MODE, true, &["!'", "!+'"]),
            ],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        assert_eq!(plan.global.bindings.len(), 2, "全局热键应有 2 条");
        assert_eq!(plan.modes.len(), 1, "只建 CapsLock 一个模式表");
        assert!(!plan
            .skipped
            .iter()
            .any(|s| s.mode == "Custom Hotkeys" && s.reason == SkipReason::PseudoMode));
    }

    #[test]
    fn global_bindings_land_in_table_zero() {
        let cfg = LegacyConfig {
            keymaps: vec![km("Custom Hotkeys", GLOBAL_HOTKEY_MODE, true, &["!f17"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        let mut reg = ModeRegistry::new();
        plan.load_into(&mut reg);
        // !f17 = Alt+F17。F17 = 0x6F + 17 = 0x80
        let hit = reg.lookup(
            0x80,
            crate::hotkey::Mods {
                alt: true,
                ..Default::default()
            },
        );
        assert!(hit.is_some(), "全局表应能查到 !f17");
    }

    #[test]
    fn load_into_creates_one_table_per_mode() {
        let cfg = LegacyConfig {
            keymaps: vec![
                km("A", "*CapsLock", true, &["*a"]),
                km("B", "f", true, &["*b"]),
            ],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        let mut reg = ModeRegistry::new();
        let map = plan.load_into(&mut reg);
        assert_eq!(map.len(), 2);
        // 1 个初始全局表 + 2 个模式表
        assert_eq!(reg.table_count(), 3);
    }

    #[test]
    fn lookup_finds_sub_hotkey_after_entering_mode() {
        // 这是对「只注册引导键」缺陷的回归测试
        let cfg = LegacyConfig {
            keymaps: vec![km("CapsLock", "*CapsLock", true, &["*a"])],
            ..Default::default()
        };
        let plan = BindingPlan::from_config(&cfg);
        let mut reg = ModeRegistry::new();
        let map = plan.load_into(&mut reg);
        let idx = map[0].1;

        // 进入 CapsLock 模式
        reg.enter(idx);

        // `*a` = VK_A = 0x41，通配
        let hit = reg.lookup(0x41, crate::hotkey::Mods::default());
        assert!(hit.is_some(), "进入模式后应能查到 *a");
        assert_eq!(hit.unwrap().action_id, "CapsLock:*a");
    }

    // ---- make_action_id：跨 crate 的 id 格式唯一实现 ----

    /// 基本格式：模式名 + 冒号 + 键名。
    #[test]
    fn action_id_joins_mode_and_key_with_a_colon() {
        assert_eq!(make_action_id("Abbreviation", "dq"), "Abbreviation:dq");
    }

    /// 与既有断言一致：`CapsLock:*a` 这类 id 必须由本函数产出。
    ///
    /// 锁住的是「格式没漂」—— `--exec-test` 的参数就是这个字符串，
    /// 改了会让用户手上的验证命令全部失效。
    #[test]
    fn action_id_matches_the_shape_used_by_existing_tests() {
        assert_eq!(make_action_id("CapsLock", "*a"), "CapsLock:*a");
    }

    /// 🔴 边界：键名自身含冒号时，结果会有多个冒号。
    ///
    /// 例：`make_action_id("M", "a:b")` → `"M:a:b"`。反解时无法区分
    /// 是「模式 M + 键 a:b」还是「模式 M:a + 键 b」。
    ///
    /// 当前没有这种键名（AHK 键名不含冒号），所以**不引入转义**；
    /// 本测试的作用是记录这个假设 —— 哪天真的出现带冒号的键名，
    /// 这条会提醒需要转义方案。
    #[test]
    fn action_id_does_not_escape_colons_in_the_key() {
        assert_eq!(make_action_id("M", "a:b"), "M:a:b");
    }
}
