--[[
everything_search/preview.lua —— 文件预览（跟随命令框选中项）

# 它做什么
  用户在命令框里按 ↑/↓ 或用鼠标悬浮时，QuickLook 窗口显示该文件的预览。
  文本、图片、文件夹、PDF、Office、音视频 —— 全部由 QuickLook 呈现。

# 🔴 引擎不自绘预览窗（用户明确要求）
  「通过 quicklook 的窗口来实现预览，不要自绘的」

# 🔴 为什么插件不自己读文件
  即便要自绘，插件也读不了任意路径：kf.paths.read_text 只读 AppData
  白名单，kf.fs.read_text 只读插件自己目录。所以无论如何都得由引擎
  把 path 交给外部预览器。

# 🔴 防抖在引擎侧
  Lua 没有定时器、kf.now() 只到秒，做不了 300ms 防抖。
  这里每次只是「预约」，引擎主循环等满 300ms 才真正启动 QuickLook。
]]

local M = {}

--- 选中项变化回调（由引擎调用）。
---
--- 🔴 签名必须是 `(index, opts)` —— 两个参数，第二个是表。
---
--- # 曾经的 bug（2026-12-07 定位）
---
--- 第一版写成 `(index, title, subtitle, path, is_folder)` 五个位置参数，
--- 而引擎 `fire_select_callback` 传的是 `(index, opts 表)`。于是：
---
---     title    = opts 表（不是字符串）
---     subtitle = nil
---     path     = nil
---
--- `path` 为 nil → 回落到 `subtitle`（也是 nil）→ 函数直接 return，
--- **`kf.ui.preview` 从未被调用**。
---
--- 症状：高亮会动、引擎日志 `[preview] 悬浮回推到达 has_cb=true` 正常，
--- 但 `预约预览: 0`，QuickLook 永不出现。
---
--- 这个 bug 单元测试抓不到：引擎侧单测直接调 `fire_select_callback`，
--- 不经过插件；插件侧没有单测（Lua 文件）。
---
--- @param index number 0-based；-1 表示无选中
--- @param opts table { title, subtitle, path, isFolder, plugin }
function M.on_select(index, opts)
  -- 无选中 → 关窗
  if index == nil or index < 0 then
    kf.ui.preview_close()
    return
  end

  -- 引擎理论上总会传表，但防御一下（Lua 侧 nil 索引会报错）
  opts = opts or {}
  local title = opts.title

  -- 路径优先用引擎给的；回落 subtitle（内置查询把路径放在那里）
  local p = opts.path
  if p == nil or p == "" then p = opts.subtitle end
  if p == nil or p == "" then
    return
  end

  -- 所有类型一律交给 QuickLook。kind="external" 的语义是
  -- 「预约一次外部预览」，防抖与启动都在引擎侧完成。
  kf.ui.preview({ kind = "external", title = title or p, path = p })
end

return M
