//! 窗口状态注册表（替代 `GWLP_USERDATA` 里的裸指针）。
//!
//! 窗口过程与创建发生在同一线程，所以按线程保存 `HashMap<HWND, Rc<RefCell<Box<dyn Any>>>>`。
//! 生命周期随窗口状态显式 `remove`，也可随线程结束自动释放；全程安全 Rust，无裸指针。

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows::Win32::Foundation::HWND;

type Slot = Rc<RefCell<Box<dyn Any>>>;

thread_local! {
    static STATES: RefCell<HashMap<isize, Slot>> = RefCell::new(HashMap::new());
}

fn key(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

/// 绑定窗口状态；若同一 HWND 已有状态则替换。
pub fn set<T: 'static>(hwnd: HWND, state: T) {
    STATES.with(|m| {
        m.borrow_mut()
            .insert(key(hwnd), Rc::new(RefCell::new(Box::new(state))));
    });
}

/// 借用窗口状态执行闭包；窗口不存在/类型不匹配/重入借用冲突时返回 `None`。
pub fn with<T: 'static, R>(hwnd: HWND, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let slot = STATES.with(|m| m.borrow().get(&key(hwnd)).cloned())?;
    let mut borrow = slot.try_borrow_mut().ok()?;
    let any: &mut dyn Any = &mut **borrow;
    let typed = any.downcast_mut::<T>()?;
    Some(f(typed))
}

/// 移除并取出窗口状态（`WM_NCDESTROY` 等收尾点）。
pub fn remove<T: 'static>(hwnd: HWND) -> Option<T> {
    let slot = STATES.with(|m| m.borrow_mut().remove(&key(hwnd)))?;
    let cell = Rc::try_unwrap(slot).ok()?;
    let boxed = cell.into_inner();
    boxed.downcast::<T>().ok().map(|b| *b)
}
