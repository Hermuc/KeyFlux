--[[
quick_switch/lua/actions.lua —— 两个对外动作

# 职责
实现 plugin.json 声明的 `goto` 与 `clear_history`。
只做「编排」：读配置 → 调 rank/history → 调 kf.window。

# 🔴 为什么「先读历史，再找对话框」
Rust 版 `quick_switch_goto`（pluginhost.rs:457）刻意是这个顺序：

  两个条件都缺时，报哪个错更有用？「还没有切换历史」——
  那是用户能自己解决的状态（先去用一次），而「不在文件对话框」
  只是时机不对，重按即可。

这里保持一致，否则错误提示的优先级会与 Rust 版不同。
]]

local config = require("config")
local history = require("history")
local rank = require("rank")

local M = {}

--- 取当前 unix 秒。
--- 🔴 沙箱没有 os.time，用宿主注入的 kf.now()。
--- 若能力缺失（M4 未提供），回落到 0 —— 排序会退化成「全按频率」，
--- 功能不崩但排序不准。这是**已知降级**，不是静默失败：
--- kf.log 会打一行警告。
local function now_sec()
  if kf.now then
    return kf.now()
  end
  kf.log("警告：kf.now 不可用，排序退化为纯频率")
  return 0
end

--- 「快速切换」动作：跳到最该去的那个目录。
---
--- 🔴 函数名用 jump 而不是 goto：**goto 是 Lua 5.2+ 的保留字**，
---    写 `function M.goto()` 会在 5.4 下报 "syntax error: <name> expected near 'goto'"。
---    这个错误 LuaJIT(5.1) 检查不出来 —— 它那时还不是保留字。
---    对外动作 id 仍是 "goto"（清单里声明的），这里只是内部函数名。
--- @return boolean 成功与否
function M.jump()
  local cfg = config.load()
  local entries = history.load()
  if #entries == 0 then
    kf.ui.tip("还没有切换历史：先用过一次才会有记录")
    return false
  end

  local now = now_sec()
  local prefixes = config.split_prefixes(cfg.excludedPrefixes)

  -- 过滤排除前缀后再排序：被排除的目录不该占候选位。
  local usable = {}
  for _, e in ipairs(entries) do
    if not rank.is_excluded(e.path, prefixes) then
      usable[#usable + 1] = e
    end
  end

  local ranked = rank.rank(usable, now, 1)
  local top = ranked[1]
  if top == nil then
    kf.ui.tip("没有可用候选（全部被排除前缀过滤）")
    return false
  end

  kf.log(string.format("目标 [%s]（%s，访问 %d 次）", top.path, top.relative_time, top.count))

  local ok = kf.window.jump_to(top.path)
  if ok then
    -- 🔴 只在成功后才记 —— 失败还记会让「打不开」的目录越排越前。
    --    与 Rust 版 pluginhost.rs:501 的 opened.is_ok() 一致。
    history.record(top.path, now)
  else
    kf.ui.tip("跳转失败：当前不是文件对话框，或地址栏没抢到焦点")
  end
  return ok
end

--- 「清空切换历史」动作。
--- @return boolean
function M.clear_history()
  history.clear()
  kf.ui.tip("切换历史已清空")
  return true
end

return M
