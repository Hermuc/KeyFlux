--[[
everything_search/preview.lua —— 文件预览（跟随命令框选中项）

# 它做什么
  用户在命令框里按 ↑/↓ 或用鼠标悬浮时，引擎的**自建预览窗**显示该文件的预览。
  文本/图片/文件夹由引擎自绘，PDF 等交给系统 IPreviewHandler。

# 🔴 为什么插件不自己读文件
  插件读不了任意路径：kf.paths.read_text 只读 AppData 白名单，
  kf.fs.read_text 只读插件自己目录。所以只能由引擎拿到 path 后自己渲染。

# 插件在这里的职责
  只做一件事：把选中项的路径交给引擎（`kf.ui.preview`）。
  用什么方式渲染、防抖多久、窗口怎么摆，全部由引擎决定 ——
  插件不需要知道，也不应该知道。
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
--- 症状：高亮会动、引擎日志正常，但预览窗永不出现。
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

  -- kind 仅作兼容保留，引擎不再据此分流（按扩展名自行判定）。
  kf.ui.preview({ kind = "external", title = title or p, path = p })
end

return M
