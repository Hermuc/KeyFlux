//! 插件级配置的读写与**作用域隔离**（`CONTRACTS.md §3.8`）。
//!
//! # 这个模块做什么
//!
//! 一个扁平的字符串键值文件，键形如 `<pluginId>:<key>`：
//!
//! ```text
//! data/plugin-settings.json
//! {
//!   "file_search:triggerKey": " ",
//!   "quick_switch:collect_enabled": "1"
//! }
//! ```
//!
//! 键值管理本身是平凡的。**这个模块唯一真正难的事情是隔离** —— 每个插件只能
//! 读写自己那一半键空间。隔离做错不会报错、不会崩溃，只会让 A 插件读到 B 插件
//! 的数据，或者更糟：让 A 插件**写坏** B 插件的键。
//!
//! # 为什么隔离要靠「键单射」而不是「查找时过滤」
//!
//! AHK 的做法（`ConfigProvider.ahk:16-24`）是把 `(pluginId, key)` 拼成
//! `pluginId ":" key` 再拿去**正则匹配**文件全文。这条路有两个洞：
//!
//! | 洞 | 触发方式 | 后果 |
//! |---|---|---|
//! | 拼接不单射 | `Get("a", "b:c")` 与 `Get("a:b", "c")` 得到同一个 `a:b:c` | 跨插件越界读写 |
//! | 正则未转义双引号 | `_RegexEscape`（`ConfigProvider.ahk:112-116`）转义了 14 个元字符，**唯独漏了双引号** | 键里带双引号时正则会串到相邻键 |
//!
//! 本模块的修法是**从根上消除**，而不是在查找时打补丁：
//!
//! 1. [`PluginScope`] 在**构造时**就拒绝空 ID、拒绝含分隔符的 ID，
//!    并要求 `^[a-z][a-z0-9_]{0,31}$`（与后端 `ValidateManifest` 同一口径）。
//!    于是「非法作用域」**在类型层面无法表达** —— 拿到 `&PluginScope` 就已经是合法的。
//! 2. key 在每次调用时校验非空、不含分隔符。
//! 3. 拼接 `format!("{id}:{key}")` 因此是**单射**：不同的 `(id, key)` 必得不同的
//!    存储键，不存在两个合法输入撞到同一个键的可能。
//!
//! 🔴 **不要把 `PluginScope` 的构造校验去掉「为了兼容」**。那是本模块唯一的安全边界；
//!    去掉它，后面所有 `get`/`set` 都退化成「字符串拼接 + 全表查找」，
//!    正是 AHK 那两个洞的形态。
//!
//! # 与 AHK 的对应
//!
//! | AHK（`bin/lib/plugins/ConfigProvider.ahk`） | 本模块 |
//! |---|---|
//! | `StorePath()` (12-14) | [`FsStore::from_script_dir`] |
//! | `Get(pluginId, key)` (16-24) | [`PluginConfig::get`] |
//! | `Set(pluginId, key, value)` (26-46) | [`PluginConfig::set`] |
//! | `_Key()` (50-52) | [`PluginScope`] + 内部 `full_key` |
//! | `_ReadAll()` (54-64) | [`ConfigStore::read`] |
//! | `_WriteAll()` (66-85) | [`ConfigStore::write`] |
//! | `_RegexReplaceLit()` (87-91) | **无对应** —— 结构化改写取代正则替换 |
//! | `_JsonEscape()` (93-100) | `encode_string` |
//! | `_Unescape()` (102-110) | `serde_json` 解析 |
//! | `_RegexEscape()` (112-116) | **无对应** —— 不再用正则 |
//!
//! # 文件格式：与后端写入端必须互相读得懂
//!
//! 契约 §3.8 规定**写入者是后端**（`config-ui-reactor/src/server/settings_store.rs`，
//! 移植自 Go `internal/plugins/store.go`），引擎侧只读。本模块保留 `set` 是为了
//! 完整移植 `config.SetSetting` 这条遗留 API 路径，**不是**推荐的生产写入路径。
//!
//! 两个必须守住的口径（否则两边会互相读坏）：
//!
//! 1. 🔴 **关闭 HTML 转义**。AHK 的 `_Unescape` 只认反斜杠、引号、n、r、t 五种序列；
//!    若写出 `\u003c`，AHK 会把它当六个普通字符留在值里。
//! 2. 🔴 **原子落盘**（临时文件 + rename）。AHK 每次触发都全量读该文件，非原子写
//!    会让它读到半截 JSON。
//!
//! 输出布局（2 空格缩进 / 键按字典序 / 空表 `{}\n` / 尾换行）与后端**逐字节一致**，
//! 因此两个写入者交替写同一文件不会产生格式抖动。`indent_json` 为此独立实现了一份
//! （见该函数注释：不能跨 crate 复用，且 kf-core 不依赖 config-ui-reactor）。
//!
//! # 与 AHK 的行为差异（逐条列出，见交付报告）
//!
//! 1. **空插件 ID 被拒绝**。AHK 会拼出 `":key"`；而 `split_key` 语义下这类键属主为空，
//!    后端 `load_for("")` 会把**所有无主键**读进来。fail-closed 更安全。
//! 2. **含分隔符的 ID/key 被拒绝**（见上「键单射」）。
//! 3. **`get` 区分「未设置」与「设成空串」**（`Option` vs `Some("")`）。AHK 两者都返回空串。
//! 4. **JSON 坏时拒绝写入**，而不是像 AHK 那样用正则从半截内容里捞键再整体覆盖。
//! 5. **`\uXXXX` 能正确解码**。AHK `_Unescape` 会把它原样留在值里。
//! 6. **不引入 `\x01` 占位符**。AHK 用 `\x01` 暂存已还原的反斜杠
//!    （`ConfigProvider.ahk:103,108`），值里本来就含 `\x01` 时会被错误还原成反斜杠。
//! 7. **写入是原子的**（见上）。
//!
//! # 一个必须说清的边界
//!
//! 本模块保证的是「**通过本模块**的读写不会越界」。它**不**校验文件里已有的键属主
//! 是否与插件声明的 `settings[]` 一致 —— 那是后端 `ValidateSettingValue` 的职责。
//! 文件是用户可手改的普通 JSON，任何模块都不该假设它可信。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 存储文件名（契约 §3.8；与后端 `SETTINGS_FILE_NAME` 同名）。
pub const FILE_NAME: &str = "plugin-settings.json";

/// 键空间分隔符。`<pluginId>:<key>` 里的那个冒号。
///
/// 🔴 这个字符**不能**出现在 ID 或 key 里 —— 一旦出现，拼接就不再是单射，
/// 隔离立刻失效（详见模块文档的表格）。
pub const SEPARATOR: char = ':';

/// 插件 ID 的最大字节数（与后端 `idPattern` 的 `{0,31}` 对应，1 + 31 = 32）。
pub const PLUGIN_ID_MAX_LEN: usize = 32;

/// 作用域构造 / 键校验 / 存储访问可能失败的原因。
///
/// 每个变体都对应一条**能说清楚**的失败，而不是笼统的字符串 —— 调用方
/// （尤其是日志）需要能区分「参数写错」和「磁盘坏了」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// 插件 ID 为空串。
    EmptyPluginId,
    /// 插件 ID 含分隔符，会破坏键单射。
    PluginIdHasSeparator { id: String },
    /// 插件 ID 不符合 `^[a-z][a-z0-9_]{0,31}$`。
    InvalidPluginId { id: String },
    /// 键为空串。
    EmptyKey,
    /// 键含分隔符，会破坏键单射。
    KeyHasSeparator { key: String },
    /// 底层存储读写失败（磁盘、权限、编码）。内容是给人看的原因。
    Store(String),
    /// 文件内容不是「顶层为对象的合法 JSON」。
    ///
    /// 🔴 这个错误**必须**让写操作中止。若像后端 `load_for` 那样退化成空表，
    /// 随后的写回会用「空表 + 本次改动」覆盖整个文件 —— 别的插件的键全丢。
    Malformed(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyPluginId => write!(f, "插件 ID 不能为空"),
            Self::PluginIdHasSeparator { id } => {
                write!(f, "插件 ID {id:?} 含分隔符，会破坏键空间隔离")
            }
            Self::InvalidPluginId { id } => {
                write!(f, "插件 ID {id:?} 不合法（要求 ^[a-z][a-z0-9_]{{0,31}}$）")
            }
            Self::EmptyKey => write!(f, "设置键不能为空"),
            Self::KeyHasSeparator { key } => {
                write!(f, "设置键 {key:?} 含分隔符，会破坏键空间隔离")
            }
            Self::Store(reason) => write!(f, "插件设置存储访问失败: {reason}"),
            Self::Malformed(reason) => write!(f, "插件设置文件内容不可用: {reason}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// 一个**已校验**的插件作用域。
///
/// 拿到这个值就意味着 ID 合法且不含分隔符，因此由它产生的存储键不会与任何
/// 其它作用域的键相撞。这是把安全边界做成类型约束的地方。
///
/// # 为什么不在 `get`/`set` 里传裸 `&str` 再校验
///
/// 因为那样每个调用点都要重复一次校验，且总有一个调用点会忘记 —— 遗漏是静默的，
/// 只在越界真正发生时才知道。类型约束让「忘记校验」无法通过编译。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PluginScope {
    id: String,
}

impl PluginScope {
    /// 校验并构造作用域。
    ///
    /// # 校验规则
    ///
    /// | 规则 | 理由 |
    /// |---|---|
    /// | 非空 | 空 ID 拼出的 `":key"` 在后端 `split_key` 语义下属主为空，会与所有无主键混淆 |
    /// | 不含分隔符 | 键单射的必要条件 |
    /// | `^[a-z][a-z0-9_]{0,31}$` | 与后端 `ValidateManifest` 同一口径；插件 ID 是清单级标识，非法 ID 本就不该存在于存储里 |
    ///
    /// # Errors
    ///
    /// - [`ConfigError::EmptyPluginId`] —— 空 ID
    /// - [`ConfigError::PluginIdHasSeparator`] —— 含分隔符，会破坏键单射
    /// - [`ConfigError::InvalidPluginId`] —— 不符合 `^[a-z][a-z0-9_]{0,31}$`
    pub fn new(id: impl Into<String>) -> Result<Self, ConfigError> {
        let id = id.into();
        if id.is_empty() {
            return Err(ConfigError::EmptyPluginId);
        }
        if id.contains(SEPARATOR) {
            return Err(ConfigError::PluginIdHasSeparator { id });
        }
        if !is_lower_ident(&id) {
            return Err(ConfigError::InvalidPluginId { id });
        }
        Ok(Self { id })
    }

    /// 插件 ID（不含分隔符，已校验）。
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// `^[a-z][a-z0-9_]{0,31}$` —— 与后端 `plugins.idPattern` 逐字对齐。
fn is_lower_ident(id: &str) -> bool {
    if id.len() > PLUGIN_ID_MAX_LEN {
        return false;
    }
    let mut chars = id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

/// 校验单个设置键。
///
/// 只拒绝两种形态：空串，以及含分隔符。**不**强制后端的
/// `^[A-Za-z][A-Za-z0-9_]{0,31}$` —— 那是「声明式设置」的约束，针对
/// `plugin.json` 里声明的键；插件仍可能用内部键（不声明、不上面板），
/// 引擎侧不该因为后端没声明它就拒绝读写。
fn validate_key(key: &str) -> Result<(), ConfigError> {
    if key.is_empty() {
        return Err(ConfigError::EmptyKey);
    }
    if key.contains(SEPARATOR) {
        return Err(ConfigError::KeyHasSeparator {
            key: key.to_string(),
        });
    }
    Ok(())
}

/// 存储访问抽象。
///
/// # 为什么是 trait
///
/// 键值管理逻辑（隔离、合并、保留未知键、格式）是本模块真正的价值，它必须能在
/// 不碰磁盘的情况下被穷举测试 —— 尤其是「别的插件的键被保留了吗」这类问题，
/// 用真文件测会慢且难断言。真文件实现见 [`FsStore`]。
///
/// # 契约
///
/// - `read` 对「文件不存在」返回**空串**（不是错误）。空串与空文件同形，
///   与 AHK `_ReadAll` 一致（`ConfigProvider.ahk:54-64`）。
/// - `write` 收到的是**完整文件内容**，实现方负责原子替换。
pub trait ConfigStore: Send + Sync {
    /// 读出文件全文；不存在视为空串。
    ///
    /// # Errors
    ///
    /// 实现方在文件存在但读不出来时返回 [`ConfigError::Store`]。
    /// 「文件不存在」**不是**错误。
    fn read(&self) -> Result<String, ConfigError>;

    /// 用给定内容**整体替换**文件。
    ///
    /// # Errors
    ///
    /// 实现方在创建目录、写临时文件或替换目标失败时返回 [`ConfigError::Store`]。
    fn write(&self, content: &str) -> Result<(), ConfigError>;
}

/// 内存实现 —— 测试与「无盘场景」用。
///
/// 内容放在 `Mutex` 里而不是 `RefCell`，是为了满足 [`ConfigStore`] 的
/// `Send + Sync`（引擎侧可能跨线程共享同一个 store）。
#[derive(Default)]
pub struct MemoryStore {
    content: std::sync::Mutex<String>,
}

impl MemoryStore {
    /// 空存储（等价于「文件不存在」）。
    pub fn new() -> Self {
        Self {
            content: std::sync::Mutex::new(String::new()),
        }
    }

    /// 用既有内容构造 —— 模拟「文件里已经有别的插件写的键」。
    pub fn with_content(content: impl Into<String>) -> Self {
        Self {
            content: std::sync::Mutex::new(content.into()),
        }
    }

    /// 当前内容快照（测试断言用）。
    #[must_use]
    pub fn content(&self) -> String {
        self.content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl ConfigStore for MemoryStore {
    fn read(&self) -> Result<String, ConfigError> {
        Ok(self.content())
    }

    fn write(&self, content: &str) -> Result<(), ConfigError> {
        let mut slot = self
            .content
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.clear();
        slot.push_str(content);
        Ok(())
    }
}

/// 真文件实现。
///
/// 路径推导与 AHK `StorePath()`（`ConfigProvider.ahk:12-14`）一致：
/// `<生成脚本目录>\..\data\plugin-settings.json`。
pub struct FsStore {
    path: PathBuf,
}

impl FsStore {
    /// 显式路径（测试注入临时目录、或后端把路径算好了直接给）。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 按引擎脚本目录推导 —— 等价 AHK 的 `A_ScriptDir "\..\data\plugin-settings.json"`。
    ///
    /// 🔴 这里**刻意不做路径归一化**（不 `canonicalize`）。AHK 侧也没有归一化，
    /// 而 `..` 在文件尚不存在时无法 `canonicalize`。Windows 文件 API 自己能解析 `..`。
    pub fn from_script_dir(script_dir: impl AsRef<Path>) -> Self {
        Self::new(script_dir.as_ref().join("..").join("data").join(FILE_NAME))
    }

    /// 实际使用的路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ConfigStore for FsStore {
    fn read(&self) -> Result<String, ConfigError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            // 不存在 = 空串（与 AHK _ReadAll 一致），不是错误
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(error) => {
                return Err(ConfigError::Store(format!(
                    "读取 {} 失败: {error}",
                    self.path.display()
                )))
            }
        };
        // 手写文件可能带 BOM（Windows 记事本默认行为）。
        // 注意 unwrap_or 的实参必须是 &[u8]（as_slice），写成 &raw 会因为
        // 泛型位置不做自动解引用而编译失败。
        let raw = bytes.as_slice();
        let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(raw);
        let text = std::str::from_utf8(body).map_err(|error| {
            ConfigError::Store(format!(
                "{} 不是合法 UTF-8（拒绝猜测编码，以免写回时损坏原文件）: {error}",
                self.path.display()
            ))
        })?;
        Ok(text.to_string())
    }

    fn write(&self, content: &str) -> Result<(), ConfigError> {
        use std::io::Write;

        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|error| {
                ConfigError::Store(format!("创建目录 {} 失败: {error}", dir.display()))
            })?;
        }

        // 临时文件 + rename：AHK 每次触发都全量读该文件，非原子写会读到半截 JSON
        // 而丢掉全部设置（契约 §3.8 硬约束 2）。
        let tmp = dir.join(format!(".plugin-settings-{}.tmp", std::process::id()));
        let written = std::fs::File::create(&tmp).and_then(|mut file| {
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
            // 🔴 必须先关闭句柄再 rename：Windows 上打开的文件句柄会锁住文件，
            //    rename 会失败（POSIX 上不锁，所以这个 bug 只在 Windows 现形）。
            drop(file);
            Ok(())
        });
        if let Err(error) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(ConfigError::Store(format!(
                "写临时文件 {} 失败: {error}",
                tmp.display()
            )));
        }

        match std::fs::rename(&tmp, &self.path) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp); // 失败时不留垃圾
                Err(ConfigError::Store(format!(
                    "替换 {} 失败: {error}",
                    self.path.display()
                )))
            }
        }
    }
}

/// 插件配置的门面：把「作用域 + 键」映射到扁平文件里的一个键。
///
/// 不持有缓存 —— 每次调用都重新读文件。这是**有意的**：契约 §3.8 要求插件在每次
/// 会话开始时重读（设置面板保存后免重启生效），缓存会破坏这个语义。
pub struct PluginConfig<S: ConfigStore> {
    store: S,
}

impl<S: ConfigStore> PluginConfig<S> {
    /// 用给定存储构造。
    pub fn new(store: S) -> Self {
        Self { store }
    }

    /// 底层存储（测试断言写入内容用）。
    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// 读一个键。
    ///
    /// # 返回
    ///
    /// - `Ok(Some(value))` —— 存在且是字符串
    /// - `Ok(None)` —— 不存在，**或者**存在但不是字符串（外部手写的 `42`/`null`）
    /// - `Err(..)` —— 作用域/键非法、存储不可读、文件内容坏
    ///
    /// 🔴 用 `Option` 而不是空串，是因为「没设置过」和「设成空串」在语义上不同：
    /// 前者该回落默认值，后者是用户显式清空。AHK 把两者都返回空串，
    /// 于是调用方只能永远回落默认值 —— 空串设置项在 AHK 侧根本无法表达。
    ///
    /// # Errors
    ///
    /// 键非法（[`ConfigError::EmptyKey`] / [`ConfigError::KeyHasSeparator`]）、
    /// 存储不可读（[`ConfigError::Store`]）、文件内容坏（[`ConfigError::Malformed`]）。
    pub fn get(&self, scope: &PluginScope, key: &str) -> Result<Option<String>, ConfigError> {
        validate_key(key)?;
        let map = self.read_map()?;
        Ok(match map.get(&full_key(scope, key)) {
            Some(serde_json::Value::String(value)) => Some(value.clone()),
            _ => None,
        })
    }

    /// 写一个键。
    ///
    /// 值一律按字符串存（契约 §3.8：结构化值由插件自行编码）。其它插件的键、
    /// 以及外部写入的非字符串值**原样保留**。
    ///
    /// # 🔴 与后端 `PUT /settings` 的语义差异
    ///
    /// 后端把「空串」解释为**删除该键**（回落默认值）。本函数按 AHK `Set` 的语义
    /// 存下一个真的空串。要删除请用 [`PluginConfig::remove`]。
    /// 两套语义并存是历史原因：本模块移植的是 AHK 遗留 API，不是后端 PUT。
    ///
    /// # Errors
    ///
    /// 键非法、存储不可读或不可写（[`ConfigError::Store`]）、
    /// 文件内容坏（[`ConfigError::Malformed`]，此时**拒绝写入**以免清空他人设置）。
    pub fn set(&mut self, scope: &PluginScope, key: &str, value: &str) -> Result<(), ConfigError> {
        validate_key(key)?;
        let mut map = self.read_map()?;
        map.insert(
            full_key(scope, key),
            serde_json::Value::String(value.to_string()),
        );
        self.write_map(&map)
    }

    /// 删除一个键（= 后端 `PUT` 传空串的效果）。
    ///
    /// 返回是否真的删掉了一个已存在的键。不存在时不写盘（避免无意义的重写与
    /// 文件 mtime 抖动）。
    ///
    /// # Errors
    ///
    /// 键非法、存储不可读或不可写、文件内容坏。键不存在时返回 `Ok(false)`，不是错误。
    pub fn remove(&mut self, scope: &PluginScope, key: &str) -> Result<bool, ConfigError> {
        validate_key(key)?;
        let mut map = self.read_map()?;
        if map.remove(&full_key(scope, key)).is_none() {
            return Ok(false);
        }
        self.write_map(&map)?;
        Ok(true)
    }

    /// 列出该作用域下**全部**字符串键值（键不带前缀）。
    ///
    /// 后端 `load_for` 的对应物，供插件「读一遍自己的设置」使用。
    ///
    /// 只收**单段**键：外部手写的 `a:b:c` 按 `split_key` 语义属主是 `a`，
    /// 但它无法被 `(a, key)` 这种形式安全表达（`key` 会含分隔符），
    /// 所以既不列出也不改写，只是原样保留在文件里。
    ///
    /// # Errors
    ///
    /// 存储不可读（[`ConfigError::Store`]）或文件内容坏（[`ConfigError::Malformed`]）。
    pub fn load_all(&self, scope: &PluginScope) -> Result<BTreeMap<String, String>, ConfigError> {
        let map = self.read_map()?;
        let id = scope.id();
        let prefix = format!("{id}:");
        let mut out = BTreeMap::new();
        for (full, value) in &map {
            let Some(rest) = full.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() || rest.contains(SEPARATOR) {
                continue;
            }
            if let serde_json::Value::String(text) = value {
                out.insert(rest.to_string(), text.clone());
            }
        }
        Ok(out)
    }

    /// 读并解析整个文件。
    fn read_map(&self) -> Result<BTreeMap<String, serde_json::Value>, ConfigError> {
        parse_flat_object(&self.store.read()?)
    }

    /// 序列化并整体写回。
    fn write_map(&self, map: &BTreeMap<String, serde_json::Value>) -> Result<(), ConfigError> {
        self.store.write(&render_flat_object(map))
    }
}

/// `<pluginId>:<key>` —— 单射由 [`PluginScope`] 与 `validate_key` 共同保证。
fn full_key(scope: &PluginScope, key: &str) -> String {
    let id = scope.id();
    format!("{id}:{key}")
}

/// 解析扁平对象。
///
/// # 🔴 为什么坏 JSON 要报错而不是退化成空表
///
/// 后端 `load_for` 对坏 JSON 返回空表（「设置损坏不让插件页打不开」）。那个选择
/// 对**只读**场景是对的。但本模块的 `set` 走的是「读-改-写」：读成空表再写回，
/// 等于**用只含本次改动的空表覆盖整个文件** —— 别的插件、以及用户手改的键全部消失。
///
/// 所以这里 fail-closed：读不出来就不许写。宁可这次 `set` 失败（插件看到明确错误），
/// 也不要静默清空所有人的设置。
fn parse_flat_object(raw: &str) -> Result<BTreeMap<String, serde_json::Value>, ConfigError> {
    // BOM 已在 FsStore 剥过；这里再兜一次，MemoryStore 注入的内容可能带
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| ConfigError::Malformed(format!("不是合法 JSON: {error}")))?;
    match value {
        serde_json::Value::Object(map) => Ok(map.into_iter().collect()),
        other => Err(ConfigError::Malformed(format!(
            "顶层应为对象，实际是 {}",
            json_kind(&other)
        ))),
    }
}

/// 供错误信息用的 JSON 类型名。
fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "布尔值",
        serde_json::Value::Number(_) => "数字",
        serde_json::Value::String(_) => "字符串",
        serde_json::Value::Array(_) => "数组",
        serde_json::Value::Object(_) => "对象",
    }
}

/// 序列化为与后端逐字节一致的布局。
///
/// 空表特判为 `{}` 加尾换行（而不是展开成两行）—— 后端 `Encoder` 对 nil map
/// 输出 `null`，源码刻意绕开，本模块对齐的是「绕开之后」的形态。
fn render_flat_object(map: &BTreeMap<String, serde_json::Value>) -> String {
    if map.is_empty() {
        return "{}\n".to_string();
    }
    let mut compact = String::from("{");
    for (index, (key, value)) in map.iter().enumerate() {
        if index > 0 {
            compact.push(',');
        }
        compact.push_str(&encode_string(key));
        compact.push(':');
        compact.push_str(&encode_value(value));
    }
    compact.push('}');

    let mut out = indent_json(&compact, "  ");
    out.push('\n');
    out
}

/// 值编码：字符串走本模块的 Go 口径编码，其余交给 `serde_json` 紧凑输出。
fn encode_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => encode_string(text),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

/// 字符串 JSON 编码，**不转义尖括号与和号**。
///
/// 与 Go `Encoder.SetEscapeHTML(false)` 逐字对齐：引号、反斜杠、n、r、t
/// 用具名转义，其余 `< 0x20` 走 `\u00xx`（**小写**十六进制）。
///
/// 🔴 `\b` / `\f` 不用具名形式（Go 没有这两个 case），与 `serde_json` 默认行为
/// **不同** —— 这就是本函数存在的原因：必须与后端字节一致，否则两个写入者交替写
/// 同一文件会互相产生 diff。
fn encode_string(text: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                // 写 String 不会失败，忽略返回的 fmt::Result
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// 紧凑 JSON 转 2 空格缩进（Go `Encoder.SetIndent("", "  ")` 的形态）。
///
/// # 为什么这里重写一份
///
/// `config-ui-reactor` 有一份逐字相同的实现，但它在另一个 crate，且方向相反：
/// 那个 crate 依赖业务层，`kf-core` 是纯逻辑底座，不能反向依赖它。
/// 两份必须保持同步 —— 判据是两边单测断言的字节形态一致。
///
/// 仅处理本模块自己产出的紧凑 JSON：字符串内的结构字符已转义，可安全逐字节扫描。
fn indent_json(compact: &str, pad: &str) -> String {
    let mut out = String::with_capacity(compact.len() * 2);
    let mut depth = 0usize;
    let mut in_string = false;
    let mut chars = compact.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            match ch {
                '\\' => {
                    // 转义序列整体跳过，避免把 \" 当成字符串结束
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '{' | '[' => {
                depth += 1;
                out.push(ch);
                // 空对象/空数组不折行
                if matches!(chars.peek().copied(), Some('}' | ']')) {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                    depth -= 1;
                } else {
                    out.push('\n');
                    out.push_str(&pad.repeat(depth));
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                out.push('\n');
                out.push_str(&pad.repeat(depth));
                out.push(ch);
            }
            ',' => {
                out.push(',');
                out.push('\n');
                out.push_str(&pad.repeat(depth));
            }
            ':' => out.push_str(": "),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(id: &str) -> PluginScope {
        PluginScope::new(id).expect("测试用插件 ID 应合法")
    }

    fn empty_config() -> PluginConfig<MemoryStore> {
        PluginConfig::new(MemoryStore::new())
    }

    // ---- 作用域校验：安全边界 ----

    #[test]
    fn scope_rejects_empty_plugin_id() {
        // AHK 会拼出 ":key"，后端 split_key 语义下属主为空 ⇒ 与所有无主键混淆
        assert_eq!(PluginScope::new(""), Err(ConfigError::EmptyPluginId));
    }

    #[test]
    fn scope_rejects_separator_so_scopes_stay_injective() {
        // 这两个 (id, key) 在 AHK 里会撞到同一个 "a:b:c" —— 跨插件越界的根因
        assert_eq!(
            PluginScope::new("a:b"),
            Err(ConfigError::PluginIdHasSeparator { id: "a:b".into() })
        );
        let mut config = empty_config();
        assert_eq!(
            config.set(&scope("a"), "b:c", "x"),
            Err(ConfigError::KeyHasSeparator { key: "b:c".into() })
        );
    }

    #[test]
    fn scope_rejects_ids_outside_lower_ident_namespace() {
        for bad in ["Demo", "1demo", "demo-2", "demo 2", "demoX"] {
            assert!(
                PluginScope::new(bad).is_err(),
                "{bad:?} 不该被接受为插件 ID"
            );
        }
        // 33 字符超出 ^[a-z][a-z0-9_]{0,31}$ 的上限
        let too_long = "a".repeat(PLUGIN_ID_MAX_LEN + 1);
        assert!(PluginScope::new(too_long).is_err());
        // 32 字符是上限，必须接受
        assert!(PluginScope::new("a".repeat(PLUGIN_ID_MAX_LEN)).is_ok());
        // 下划线与数字合法
        assert!(PluginScope::new("quick_switch2").is_ok());
    }

    #[test]
    fn key_rejects_empty_and_separator() {
        let config = empty_config();
        assert_eq!(config.get(&scope("demo"), ""), Err(ConfigError::EmptyKey));
        assert_eq!(
            config.get(&scope("demo"), "a:b"),
            Err(ConfigError::KeyHasSeparator { key: "a:b".into() })
        );
    }

    // ---- 基本读写 ----

    #[test]
    fn missing_key_reads_as_none() {
        let config = empty_config();
        assert_eq!(config.get(&scope("demo"), "nope"), Ok(None));
    }

    #[test]
    fn set_then_get_roundtrip() {
        let mut config = empty_config();
        let demo = scope("demo");
        config.set(&demo, "path", "D:/tools/tool.exe").unwrap();
        assert_eq!(
            config.get(&demo, "path"),
            Ok(Some("D:/tools/tool.exe".into()))
        );
        // 覆盖写：后写的胜出，不产生重复键
        config.set(&demo, "path", "D:/tools/tool2.exe").unwrap();
        assert_eq!(
            config.get(&demo, "path"),
            Ok(Some("D:/tools/tool2.exe".into()))
        );
        assert_eq!(config.load_all(&demo).unwrap().len(), 1);
    }

    #[test]
    fn absent_store_reads_as_empty() {
        // 文件不存在 = 空串 = 空表，不是错误（对齐 AHK _ReadAll）
        let config = empty_config();
        assert_eq!(config.load_all(&scope("demo")), Ok(BTreeMap::new()));
        assert_eq!(config.get(&scope("demo"), "any"), Ok(None));
    }

    // ---- 跨插件隔离：本模块的核心 ----

    #[test]
    fn one_plugin_cannot_read_another_plugins_key() {
        let mut config = empty_config();
        let alpha = scope("alpha");
        let beta = scope("beta");
        config.set(&alpha, "secret", "alpha-value").unwrap();

        assert_eq!(config.get(&alpha, "secret"), Ok(Some("alpha-value".into())));
        // B 用同名 key 读不到 A 的值
        assert_eq!(config.get(&beta, "secret"), Ok(None));
        // B 用同名 key 写入也不覆盖 A
        config.set(&beta, "secret", "beta-value").unwrap();
        assert_eq!(config.get(&alpha, "secret"), Ok(Some("alpha-value".into())));
        assert_eq!(config.get(&beta, "secret"), Ok(Some("beta-value".into())));
        // load_all 也各看各的
        assert_eq!(config.load_all(&alpha).unwrap().len(), 1);
        assert_eq!(config.load_all(&beta).unwrap().len(), 1);
    }

    #[test]
    fn prefix_lookalike_plugin_ids_stay_isolated() {
        // AHK 用正则匹配全键，demo / demo2 这种前缀相同的 ID 是它的高危区；
        // 本模块按整键相等查找，前缀不构成任何影响 —— 这条测试钉住这个性质。
        let mut config = empty_config();
        let short = scope("demo");
        let long = scope("demo2");
        config.set(&short, "k", "short").unwrap();
        config.set(&long, "k", "long").unwrap();

        assert_eq!(config.get(&short, "k"), Ok(Some("short".into())));
        assert_eq!(config.get(&long, "k"), Ok(Some("long".into())));
        let mut expected = BTreeMap::new();
        expected.insert("k".to_string(), "short".to_string());
        assert_eq!(config.load_all(&short).unwrap(), expected);
    }

    #[test]
    fn keys_that_look_like_other_plugins_stay_under_their_own_owner() {
        // 插件把 "beta:secret" 当 key 写 —— 会被分隔符规则挡掉，不能借此越界。
        let mut config = empty_config();
        let alpha = scope("alpha");
        assert!(config.set(&alpha, "beta:secret", "hijack").is_err());
        // 文件里没有留下任何键（被挡在写入之前）
        let raw = config.store().content();
        assert!(raw.is_empty() || raw == "{}\n", "{raw:?}");
    }

    // ---- 删除与保留 ----

    #[test]
    fn remove_deletes_only_the_target_key() {
        let mut config = empty_config();
        let demo = scope("demo");
        let other = scope("other");
        config.set(&demo, "a", "1").unwrap();
        config.set(&demo, "b", "2").unwrap();
        config.set(&other, "a", "keep-me").unwrap();

        assert_eq!(config.remove(&demo, "a"), Ok(true));
        assert_eq!(config.get(&demo, "a"), Ok(None));
        assert_eq!(config.get(&demo, "b"), Ok(Some("2".into())));
        // 别的插件同名键不受影响
        assert_eq!(config.get(&other, "a"), Ok(Some("keep-me".into())));
        // 删不存在的键：返回 false 且不写盘
        let before = config.store().content();
        assert_eq!(config.remove(&demo, "a"), Ok(false));
        assert_eq!(config.store().content(), before);
    }

    #[test]
    fn set_preserves_foreign_plugin_keys_and_non_string_values() {
        // 外部（另一个写入者 / 用户手改）留下的内容必须原样保留
        let mut config = PluginConfig::new(MemoryStore::with_content(
            r#"{"other:keep":"yes","orphan":"no-owner","other:num":42,"other:obj":{"a":1}}"#,
        ));
        config.set(&scope("demo"), "mine", "x").unwrap();

        let raw = config.store().content();
        assert!(raw.contains(r#""other:keep": "yes""#), "{raw}");
        assert!(raw.contains(r#""orphan": "no-owner""#), "{raw}");
        assert!(raw.contains(r#""other:num": 42"#), "{raw}");
        assert!(raw.contains(r#""other:obj": {"#), "{raw}");
        assert!(raw.contains(r#""demo:mine": "x""#), "{raw}");
    }

    #[test]
    fn non_string_value_is_invisible_to_get_but_survives_rewrite() {
        // "demo:num" 存在但是数字：get 看不到它（不是字符串），但重写后仍在
        let mut config = PluginConfig::new(MemoryStore::with_content(r#"{"demo:num":42}"#));
        let demo = scope("demo");
        assert_eq!(config.get(&demo, "num"), Ok(None));
        assert_eq!(config.load_all(&demo), Ok(BTreeMap::new()));

        config.set(&demo, "text", "v").unwrap();
        let raw = config.store().content();
        assert!(raw.contains(r#""demo:num": 42"#), "{raw}");
    }

    #[test]
    fn load_all_skips_multi_segment_foreign_keys() {
        // 外部手写的 "demo:a:b" 属主按 split_key 是 demo，但它不能被 (demo, key) 表达
        let config = PluginConfig::new(MemoryStore::with_content(
            r#"{"demo:a:b":"multi","demo:ok":"single","demo:":"empty"}"#,
        ));
        let loaded = config.load_all(&scope("demo")).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("ok").map(String::as_str), Some("single"));
    }

    // ---- 空串 vs 未设置 ----

    #[test]
    fn empty_string_value_is_distinct_from_missing_key() {
        let mut config = empty_config();
        let demo = scope("demo");
        config.set(&demo, "blank", "").unwrap();

        // AHK 两者都返回空串，本模块能区分
        assert_eq!(config.get(&demo, "blank"), Ok(Some(String::new())));
        assert_eq!(config.get(&demo, "absent"), Ok(None));
        // load_all 里空串键也在
        assert_eq!(
            config.load_all(&demo).unwrap().get("blank"),
            Some(&String::new())
        );
    }

    // ---- 值转义 ----

    #[test]
    fn values_roundtrip_quotes_backslash_newline_tab() {
        let mut config = empty_config();
        let demo = scope("demo");
        let nasty = "quote\" backslash\\ newline\n tab\t carriage\r end";
        config.set(&demo, "nasty", nasty).unwrap();
        assert_eq!(config.get(&demo, "nasty"), Ok(Some(nasty.to_string())));

        // 写出的形态是合法 JSON 且不含裸换行（缩进产生的换行除外）
        let raw = config.store().content();
        assert!(raw.contains(r#"\""#), "{raw}");
        assert!(raw.contains(r"\\"), "{raw}");
        assert!(raw.contains(r"\n"), "{raw}");
        // 再解析一遍必须成功 —— 证明转义自洽
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(parsed.is_object());
    }

    #[test]
    fn unicode_and_control_characters_roundtrip() {
        let mut config = empty_config();
        let demo = scope("demo");
        // 中文、BOM 字符、以及 AHK _Unescape 处理不了的控制字符
        let value = "中文值 \u{feff} \u{8}\u{c} \u{2028}";
        config.set(&demo, "u", value).unwrap();
        assert_eq!(config.get(&demo, "u"), Ok(Some(value.to_string())));
        // 控制字符走 \u00xx（小写十六进制），与 Go 口径一致
        let raw = config.store().content();
        assert!(raw.contains(r"\u0008"), "{raw}");
        assert!(raw.contains(r"\u000c"), "{raw}");
        // 尖括号与和号不转义（SetEscapeHTML(false)）
        config.set(&demo, "html", "<a>&b").unwrap();
        assert!(config.store().content().contains("<a>&b"));
    }

    // ---- 坏文件处理 ----

    #[test]
    fn malformed_json_refuses_to_overwrite() {
        // 🔴 若这里退化成空表，随后的写回会清掉所有人的设置
        let mut config = PluginConfig::new(MemoryStore::with_content("{oops"));
        let demo = scope("demo");
        assert!(matches!(
            config.set(&demo, "k", "v"),
            Err(ConfigError::Malformed(_))
        ));
        assert!(matches!(
            config.get(&demo, "k"),
            Err(ConfigError::Malformed(_))
        ));
        // 原内容一个字都没被改
        assert_eq!(config.store().content(), "{oops");
    }

    #[test]
    fn non_object_top_level_is_rejected() {
        for raw in ["[]", "42", "\"text\"", "null"] {
            let config = PluginConfig::new(MemoryStore::with_content(raw));
            assert!(
                matches!(
                    config.load_all(&scope("demo")),
                    Err(ConfigError::Malformed(_))
                ),
                "{raw} 应被判为不可用"
            );
        }
    }

    #[test]
    fn bom_and_whitespace_only_file_read_as_empty() {
        for raw in ["", "   \n\t ", "\u{feff}"] {
            let config = PluginConfig::new(MemoryStore::with_content(raw));
            assert_eq!(
                config.load_all(&scope("demo")),
                Ok(BTreeMap::new()),
                "{raw:?}"
            );
        }
    }

    // ---- 输出布局：与后端逐字节一致 ----

    #[test]
    fn written_layout_matches_backend_conventions() {
        let mut config = empty_config();
        let demo = scope("demo");
        // 乱序插入，输出必须按字典序
        config.set(&demo, "zeta", "值<1>&").unwrap();
        config.set(&demo, "alpha", "x\"y\n").unwrap();

        let raw = config.store().content();
        assert_eq!(
            raw,
            "{\n  \"demo:alpha\": \"x\\\"y\\n\",\n  \"demo:zeta\": \"值<1>&\"\n}\n"
        );
        // HTML 不转义（AHK _Unescape 只认五种序列，\u003c 会留在值里）
        assert!(!raw.contains("\\u003c"), "{raw}");
        // 2 空格缩进 + 尾换行
        assert!(raw.ends_with("}\n"), "{raw}");
    }

    #[test]
    fn empty_map_writes_braces_on_one_line() {
        let mut config = empty_config();
        let demo = scope("demo");
        config.set(&demo, "a", "1").unwrap();
        config.remove(&demo, "a").unwrap();
        assert_eq!(config.store().content(), "{}\n");
    }

    #[test]
    fn nested_foreign_value_is_rendered_with_indent() {
        // 外部写入的嵌套对象在重写后仍保持 2 空格缩进形态
        let mut config = PluginConfig::new(MemoryStore::with_content(
            r#"{"foreign:nest":{"a":1,"b":[2,3]}}"#,
        ));
        config.set(&scope("demo"), "k", "v").unwrap();

        let raw = config.store().content();
        assert!(raw.contains("\"foreign:nest\": {"), "{raw}");
        assert!(raw.contains("\n    \"a\": 1,"), "{raw}");
        assert!(
            raw.contains("\n    \"b\": [\n      2,\n      3\n    ]"),
            "{raw}"
        );
    }

    // ---- 真文件实现 ----

    #[test]
    fn fs_store_roundtrip_and_absent_file() {
        let dir = std::env::temp_dir().join(format!("kf-pluginconfig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("plugin-settings.json");
        let store = FsStore::new(path.clone());

        // 文件不存在 ⇒ 空串，不是错误
        assert_eq!(store.read().unwrap(), "");
        assert_eq!(config_get_via(&path, "demo", "k"), None);

        // 写入后读回，且目录被自动创建
        let mut config = PluginConfig::new(FsStore::new(path.clone()));
        config.set(&scope("demo"), "k", "v").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"demo:k\": \"v\"\n}\n"
        );
        assert_eq!(config.get(&scope("demo"), "k"), Ok(Some("v".into())));

        // 写入是原子的：目录里不残留临时文件
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_store_derives_path_from_script_dir() {
        // 等价 AHK 的 A_ScriptDir "\..\data\plugin-settings.json"
        let store = FsStore::from_script_dir("D:/KeyFlux/bin");
        let shown = store.path().to_string_lossy().replace('\\', "/");
        assert!(
            shown.ends_with("bin/../data/plugin-settings.json"),
            "{shown}"
        );
    }

    #[test]
    fn fs_store_tolerates_bom_and_rejects_invalid_utf8() {
        let dir = std::env::temp_dir().join(format!("kf-pluginconfig-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plugin-settings.json");

        // 记事本写的 BOM 要能容忍
        std::fs::write(&path, b"\xEF\xBB\xBF{\"demo:k\":\"v\"}").unwrap();
        let store = FsStore::new(path.clone());
        assert!(store.read().unwrap().starts_with('{'));

        // 非 UTF-8：拒绝读取而不是猜编码（猜错会写回时损坏原文件）
        std::fs::write(&path, b"{\"demo:k\":\"\xFF\xFE\"}").unwrap();
        assert!(matches!(store.read(), Err(ConfigError::Store(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 辅助：用真文件读一次键（验证跨实例可见性）。
    fn config_get_via(path: &Path, plugin_id: &str, key: &str) -> Option<String> {
        let config = PluginConfig::new(FsStore::new(path.to_path_buf()));
        config.get(&scope(plugin_id), key).unwrap()
    }
}
