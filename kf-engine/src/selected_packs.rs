//! 选中动作的行为包默认表：目录装载与进程内缓存。
//!
//! 边界划分：
//! - `kf-core::selectedaction` 负责纯展开规则（不碰文件系统）；
//! - 本模块负责从三个来源目录读取 `behavior.json`（只收 `kind == "builtin"` 的包），
//!   组装成 `BTreeMap<id, RulePackDefaults>` 并在启动时缓存一次；
//! - 展开优先级（内置 > 用户 > 插件，同 ID 先到者胜）与
//!   `config-ui-reactor/src/generator/behaviors.rs` 的 `load_catalog` 保持一致。

use kf_core::selectedaction::{parse_mappings, Rule, RulePackDefaults};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static PACK_DEFAULTS: OnceLock<BTreeMap<String, RulePackDefaults>> = OnceLock::new();

/// 在 `load_config_or_exit` 之后调用一次；重复调用幂等（保留首次装载结果）。
pub fn init(config_path: &Path) {
    PACK_DEFAULTS.get_or_init(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        build_table(config_path, &exe_dir)
    });
}

/// 从 `selectedAction` 配置值构造规则表（示例播放与实际触发共用同一入口）。
pub fn rules_from_config(selected_action: &serde_json::Value) -> Vec<Rule> {
    let empty = BTreeMap::new();
    let packs = PACK_DEFAULTS.get().unwrap_or(&empty);
    kf_core::selectedaction::expand_rules_with_packs(&parse_mappings(selected_action), packs)
}

fn sorted_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_type().ok().filter(|t| t.is_dir()).map(|_| e.path()))
        .collect();
    dirs.sort();
    dirs
}

fn load_dir_into(dir: &Path, table: &mut BTreeMap<String, RulePackDefaults>) {
    for subdir in sorted_subdirs(dir) {
        let Ok(raw) = std::fs::read(subdir.join("behavior.json")) else {
            continue;
        };
        // 剥 UTF-8 BOM 后解析（serde_json 本身不容忍 BOM）。
        let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) else {
            continue;
        };
        let str_field = |obj: &serde_json::Value, key: &str| {
            obj.get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let id = str_field(&value, "id");
        if value
            .get("entry")
            .and_then(|e| e.get("kind"))
            .and_then(|v| v.as_str())
            != Some("builtin")
        {
            continue;
        }
        if subdir.file_name().and_then(|n| n.to_str()) != Some(id.as_str()) {
            continue;
        }
        let null = serde_json::Value::Null;
        let entry = value.get("entry").unwrap_or(&null);
        let params = entry.get("params").unwrap_or(&null);
        table.entry(id).or_insert(RulePackDefaults {
            action: str_field(entry, "action"),
            action_value: str_field(params, "actionValue"),
            working_dir: str_field(params, "workingDir"),
            name: str_field(&value, "name"),
        });
    }
}

fn build_table(config_path: &Path, exe_dir: &Path) -> BTreeMap<String, RulePackDefaults> {
    let config_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let mut table = BTreeMap::new();
    load_dir_into(&exe_dir.join("behaviors"), &mut table);
    load_dir_into(&config_dir.join("behaviors"), &mut table);

    let mut plugin_dirs: Vec<PathBuf> = sorted_subdirs(&config_dir.join("plugins"))
        .into_iter()
        .map(|dir| dir.join("behaviors"))
        .filter(|dir| dir.is_dir())
        .collect();
    plugin_dirs.sort();
    for dir in plugin_dirs {
        load_dir_into(&dir, &mut table);
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_pack(root: &Path, dir_name: &str, json: &str) {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).expect("mkdir pack");
        std::fs::write(dir.join("behavior.json"), json).expect("write behavior.json");
    }

    #[test]
    fn build_table_prioritizes_builtin_and_skips_invalid_or_non_builtin() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("kf_sa_packs_{}_{nonce}", std::process::id()));
        let exe_dir = root.join("bin");
        let cfg_dir = root.join("data");
        let builtin_beh = exe_dir.join("behaviors");
        let user_beh = cfg_dir.join("behaviors");
        std::fs::create_dir_all(&builtin_beh).unwrap();
        std::fs::create_dir_all(&user_beh).unwrap();

        write_pack(
            &builtin_beh,
            "same",
            r#"{"id":"same","name":"内置名","entry":{"kind":"builtin","action":"run","params":{"workingDir":"D:\\bin_wd"}}}"#,
        );
        // 同名用户包不应覆盖内置
        write_pack(
            &user_beh,
            "same",
            r#"{"id":"same","name":"用户名","entry":{"kind":"builtin","action":"open_url"}}"#,
        );
        // 用户包带 BOM 正常解析
        let bom_dir = user_beh.join("user_bom");
        std::fs::create_dir_all(&bom_dir).unwrap();
        std::fs::write(
            bom_dir.join("behavior.json"),
            "\u{feff}{\"id\":\"user_bom\",\"name\":\"用户包\",\"entry\":{\"kind\":\"builtin\",\"action\":\"run\",\"params\":{\"actionValue\":\"%selected%\",\"workingDir\":\"D:\\\\user_wd\"}}}",
        )
        .unwrap();
        // 非 builtin / 目录名不符 / 坏 JSON 全部跳过
        write_pack(
            &user_beh,
            "script_pack",
            r#"{"id":"script_pack","entry":{"kind":"script","file":"a.py","func":"run"}}"#,
        );
        write_pack(
            &user_beh,
            "mismatch",
            r#"{"id":"other_id","entry":{"kind":"builtin","action":"run"}}"#,
        );
        write_pack(&user_beh, "broken", "{not json");

        let cfg_file = cfg_dir.join("config.json");
        let table = build_table(&cfg_file, &exe_dir);
        assert_eq!(table.len(), 2);
        assert_eq!(table["same"].name, "内置名");
        assert_eq!(table["same"].working_dir, "D:\\bin_wd");
        assert_eq!(table["user_bom"].working_dir, "D:\\user_wd");

        std::fs::remove_dir_all(&root).ok();
    }
}
