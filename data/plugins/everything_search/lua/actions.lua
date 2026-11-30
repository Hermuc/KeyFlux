--[[
everything_search/lua/actions.lua —— 对外动作

# 职责
把「选中文字 → 查询 → 候选词」串起来。只做编排。

# 🔴 查询与显示分离
`kf.everything.query` 只返回数据（name/path/is_folder 三元组），
`kf.suggest.show` 负责把它画进命令框。

这样分开的好处：**候选词是通用能力**，别的插件（缩写、书签、历史）
可以只调 `kf.suggest.show`，完全不需要碰 Everything。
]]

local channel = require("channel")
local results = require("results")

local M = {}

--- 探测当前环境。
--- @return table probes
function M.probe()
  return {
    -- 0x40C 桥需要命令框在跑且引擎侧会话已建立；
    -- Lua 版暂时只用 es.exe 通道（桥由引擎的 esearch 会话独占）。
    bridge_ok = false,
    es_path = kf.config.get("esPath") or "",
    everything_path = kf.config.get("everythingPath") or "",
  }
end

--- 把查询结果转成候选词行。
--- @param rows table[] kf.everything.query 的返回
--- @return table[] { title, sub }
function M.to_suggest_items(rows)
  local items = {}
  for _, r in ipairs(rows or {}) do
    items[#items + 1] = {
      title = r.name,
      sub = r.path,
    }
  end
  return items
end

--- 搜索并把结果显示成候选词。
--- @return number 结果条数（0 表示失败或无结果）
function M.search()
  local probes = M.probe()
  local ch = channel.resolve({}, probes)
  kf.log(channel.summary(ch))

  if ch.kind == nil then
    kf.ui.tip("Everything 通道不可用：请在设置里填写 everythingPath 或 esPath")
    return 0
  end

  local query = kf.selection.get_text()
  if query == nil or query == "" then
    kf.ui.tip(results.empty_hint(query))
    return 0
  end

  local rows = kf.everything.query(query, 200)
  if rows == nil then
    kf.ui.tip("查询失败：请检查 es.exe 路径")
    return 0
  end

  local n = #rows
  if n == 0 then
    kf.ui.tip(results.empty_hint(query))
    kf.suggest.clear()
    return 0
  end

  -- 双行版式：文件名 + 完整路径
  kf.suggest.show(M.to_suggest_items(rows), { selected = 0, single_line = false })
  kf.log(string.format("「%s」→ %d 条候选", query, n))
  return n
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

--- 清空候选列表。
function M.clear()
  kf.suggest.clear()
end

return M
