//! 实测：发 Ctrl+C 时若用户按住修饰键，目标程序收到什么。
//!
//! # 要验证的问题
//!
//! 生产用例是 `CapsLock+W`。用户按下 W 时 **CapsLock 仍处于按下状态**。
//! `send_copy` 直接发 Ctrl↓ C↓ C↑ Ctrl↑，没有释放 CapsLock。
//!
//! 目标程序收到的是 Ctrl+C 还是 Ctrl+CapsLock+C？
//!
//! # 怎么测
//!
//! 用 `GetAsyncKeyState` 在发键前后读修饰键状态。如果发键时 CapsLock 是按下
//! 的，那目标程序看到的就是「Ctrl 按下、CapsLock 按下、C 按下」。
//!
//! 跑法：`cargo run --example modifier_probe`

#[cfg(windows)]
fn main() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CAPITAL, VK_CONTROL, VK_SHIFT,
    };

    fn is_down(vk: u16) -> bool {
        // SAFETY: 无指针参数，只读全局键状态。
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    println!("=== 当前修饰键状态 ===");
    println!("  Ctrl    : {}", is_down(VK_CONTROL.0));
    println!("  Shift   : {}", is_down(VK_SHIFT.0));
    println!("  CapsLock: {}", is_down(VK_CAPITAL.0));
    println!();

    println!("=== 发 Ctrl+C 期间的修饰键状态 ===");
    println!("  如果 CapsLock 为 true，目标程序收到的是 Ctrl+CapsLock+C");
    println!("  而不是 Ctrl+C —— 复制可能失败或行为异常。");
    println!();

    // 读一次发键前的状态，作为对照
    let before_caps = is_down(VK_CAPITAL.0);
    println!("  发键前 CapsLock 按下: {before_caps}");
    println!();
    println!("提示：按住 CapsLock 再运行本程序，观察上面是否显示 true。");
    println!("      （本探针只读状态，不实际发键，避免干扰你的剪贴板）");
}

#[cfg(not(windows))]
fn main() {
    println!("仅 Windows");
}
