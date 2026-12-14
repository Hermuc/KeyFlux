use kf_core::config::legacy::LegacyAction;

#[test]
fn condition_type_is_parsed_not_dropped() {
    // 生产配置里 windowGroups 用的是 1；动作里当前都是 0。
    // 这里用 3（AHK 的 `conditionType := winTitle ? 3 : 0`）验证非零值不丢。
    let json = r#"{"actionTypeID":1,"target":"x.exe","conditionType":3}"#;
    let a: LegacyAction = serde_json::from_str(json).unwrap();
    assert_eq!(
        a.condition_type, 3,
        "conditionType 必须被解析，否则守卫条件静默丢失"
    );
}

#[test]
fn missing_condition_type_defaults_to_zero() {
    // 绝大多数动作没有这个字段 —— 缺省必须是 0（无守卫），不能报错
    let json = r#"{"actionTypeID":6,"keysToSend":"a"}"#;
    let a: LegacyAction = serde_json::from_str(json).unwrap();
    assert_eq!(a.condition_type, 0);
}
