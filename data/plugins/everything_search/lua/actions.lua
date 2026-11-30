--[[
everything_search/lua/actions.lua —— 对外动作

# 职责
把「选中文字 → 搜索 → 结果 → 打开」串起来。只做编排。

# 🔴 这个插件在 Rust 版里**不提供动作**
pluginhost.rs:280 明写：「该插件不提供动作：它的功能是命令框内的搜索触发器」。
Lua 版提供两个动作，是因为能力面不同：

    search    手动触发一次搜索（Rust 版只能靠命令框前置键）
    open_path 打开某条结果

多出来的动作不改变原有行为 —— 命令框触发仍由引擎的 esearch 会话驱动，
这里只是让插件**也能**被动作列表调用。这是「1:1 还原」之上的增量，
已在此显式记录，不是悄悄改语义。
]]

local channel = require("channel")
local results = require("results")

local M = {}

--- 探测当前环境（供 actions 与入口共用）。
--- @return table probes
function M.probe()
  -- 🔴 能力面现状：kf.everything 还没实现（M5）。
  --    这里如实返回 false/nil，让 resolve 走「无通道」分支并给出可读提示，
  --    而不是假装成功。
  return {
    bridge_ok = false,
    es_path = kf.config.get("esPath"),
    everything_path = kf.config.get("everythingPath"),
  }
end

--- 手动搜索。
--- @return boolean
function M.search()
  local probes = M.probe()
  local ch = channel.resolve({}, probes)
  kf.log(channel.summary(ch))

  if ch.kind == nil then
    kf.ui.tip("Everything 通道不可用：请在设置里填写 everythingPath 或 esPath")
    return false
  end

  local query = kf.selection.get_text()
  if query == nil or query == "" then
    kf.ui.tip(results.empty_hint(query))
    return false
  end

  -- 🔴 kf.everything.query 属 M5 能力，尚未实现。
  --    这里明确报「未实现」而不是静默返回空 —— 静默会让用户以为搜到 0 条。
  kf.ui.tip("Everything 查询能力尚未接入（M5）")
  return false
end

--- 打开一条结果。
--- @param path string
--- @return boolean
function M.open_path(path)
  if path == nil or path == "" then
    kf.ui.tip("没有可打开的路径")
    return false
  end
  return kf.run.program(path)
end

return M
