use kf_core::hotkey::{KeyEvent, KeyOutcome, LeaderMachine};

#[test]
fn second_press_after_full_cycle_enters_again_not_accumulate() {
    let mut m = LeaderMachine::new();
    m.bind_leader(0x14, 1);

    // 第一次完整按下+抬起
    let a = m.on_event(KeyEvent::Down { vk: 0x14, at_ms: 0 });
    assert!(
        matches!(a, KeyOutcome::EnterMode { .. }),
        "第一次按下应进模式，实际 {a:?}"
    );
    let b = m.on_event(KeyEvent::Up {
        vk: 0x14,
        at_ms: 50,
    });
    assert!(
        matches!(b, KeyOutcome::ExitMode { .. }),
        "第一次抬起应退模式，实际 {b:?}"
    );

    // 第二次完整按下+抬起 —— 这是用户按第二下的场景
    let c = m.on_event(KeyEvent::Down {
        vk: 0x14,
        at_ms: 1000,
    });
    assert!(
        matches!(c, KeyOutcome::EnterMode { .. }),
        "第二次按下应再次进模式，实际 {c:?}"
    );
    let d = m.on_event(KeyEvent::Up {
        vk: 0x14,
        at_ms: 1050,
    });
    assert!(
        matches!(d, KeyOutcome::ExitMode { .. }),
        "第二次抬起应退模式，实际 {d:?}"
    );
}
