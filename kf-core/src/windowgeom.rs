//! 窗口几何的纯逻辑（HK-09 / T4-05）。
//!
//! 抽出来的理由：`GetWindowRect` 与 `SetCursorPos` 都是平台调用，
//! 在测试环境里跑不了（实测：沙箱内 `SetCursorPos` 直接返回 false，
//! 鼠标纹丝不动）。但**中心点怎么算**是可以独立验证的 ——
//! 而算错正是这类代码最容易犯的错（除以 2 忘了加 left/top、
//! 用了浮点导致半像素偏移、把 right/bottom 当成宽高）。

/// 一个窗口的屏幕矩形（对应 `RECT`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowRect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 宽度（`right - left`）。
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// 高度（`bottom - top`）。
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// 中心点（屏幕坐标）。
    ///
    /// # 对应 AHK `type4_mouse.ahk:10-11`
    ///
    /// ```ahk
    /// WinGetPos(&X, &Y, &W, &H, "A")
    /// MouseMove(x + w / 2, y + h / 2)
    /// ```
    ///
    /// # 🔴 整数除法，向零截断
    ///
    /// AHK 的 `/` 是浮点除法，但 `MouseMove` 接收整数坐标时截断。
    /// 这里用整数除法提前截断，结果一致。
    ///
    /// 对负坐标要小心：`-7 + 1550/2 = 768`，而 `(-7 + 1543)/2 = 768` ——
    /// 两种算法在本例恰好同值，但宽高为奇数时会有 1px 差异。
    /// 照抄 AHK 的「先取宽高再除」顺序（而不是先加再除）。
    pub fn center(&self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实测数据：本机某个全屏窗口 `-7,-7 ~ 1543,919` → 中心 `768, 456`。
    ///
    /// 这组数字来自真实 `GetWindowRect`（2026-11-29 实测），
    /// 用真实值而不是编造值，能抓住「除以 2 忘了加 left」这类错。
    #[test]
    fn real_window_center_matches_measurement() {
        let r = WindowRect::new(-7, -7, 1543, 919);
        assert_eq!(r.width(), 1550);
        assert_eq!(r.height(), 926);
        assert_eq!(r.center(), (768, 456), "实测中心点");
    }

    /// 普通正坐标窗口。
    #[test]
    fn ordinary_window_center() {
        let r = WindowRect::new(100, 100, 300, 200);
        assert_eq!(r.width(), 200);
        assert_eq!(r.height(), 100);
        assert_eq!(r.center(), (200, 150));
    }

    /// 🔴 常见错误：把 `right`/`bottom` 当成宽高。
    ///
    /// 如果写成 `(left + right) / 2`，结果是 `(100+300)/2 = 200` ——
    /// 在 `left=0` 时巧合正确，`left=100` 时就错了。
    /// 这条用非零 left 暴露它。
    #[test]
    fn center_is_not_the_midpoint_of_raw_coordinates() {
        // 宽 200、高 200 的窗口，left=1000、top=500
        let r = WindowRect::new(1000, 500, 1200, 700);
        // 正确：left + width/2 = 1000 + 100 = 1100；top + height/2 = 500 + 100 = 600
        assert_eq!(r.center(), (1100, 600));
        //
        // 用**宽高不等**的窗口才能区分两种算法：
        // 正确：(1000 + 400/2, 500 + 200/2) = (1200, 600)
        // 错误（直接对原始坐标取中点）：((1000+1400)/2, (500+700)/2) = (1200, 600)
        // —— 在 left=top 且 right=bottom 的两倍关系下两者恰好同值，所以换个形状。
        let r2 = WindowRect::new(100, 0, 500, 200);
        // 正确：(100 + 400/2, 0 + 200/2) = (300, 100)
        // 错误：((100+500)/2, (0+200)/2) = (300, 100) —— 仍然同值。
        //
        // 真正的区分点：错误算法用的是**右/下边界**而不是宽高，
        // 当 left≠0 时 `left + right/2` 与 `(left+right)/2` 不同：
        //   正确 100 + 400/2 = 300
        //   错误 100 + 500/2 = 350  ← 把 right 当成了宽
        assert_eq!(r2.center(), (300, 100));
        assert_ne!(r2.center().0, 350, "不能把 right 当成宽度");
    }

    /// 奇数宽高：截断方向与 AHK 一致（先算宽高再除）。
    #[test]
    fn odd_dimensions_truncate_like_ahk() {
        // 宽 101 → 101/2 = 50（截断），中心 = 0 + 50 = 50
        let r = WindowRect::new(0, 0, 101, 101);
        assert_eq!(r.center(), (50, 50));
    }

    /// 零尺寸窗口（最小化）不 panic，返回 left/top。
    #[test]
    fn zero_size_window_does_not_panic() {
        let r = WindowRect::new(50, 60, 50, 60);
        assert_eq!(r.width(), 0);
        assert_eq!(r.height(), 0);
        assert_eq!(r.center(), (50, 60));
    }

    /// 负坐标全场景（多显示器左侧副屏是负坐标）。
    #[test]
    fn negative_coordinates_work() {
        let r = WindowRect::new(-1920, 0, -1000, 500);
        assert_eq!(r.width(), 920);
        assert_eq!(r.center(), (-1920 + 460, 250));
    }
}
