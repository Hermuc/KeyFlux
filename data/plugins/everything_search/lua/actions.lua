--[[
everything_search/lua/actions.lua —— 查询编排

# 职责
把「检索词 → 查询 → 候选词」串起来。只做编排。

# 🔴 两种触发方式
1. **实时**：kf.suggest.on_query 回调，命令框文本一变就刷新（主路径）
2. **手动**：search 动作，从动作列表调一次

# 🔴 查询与显示分离
kf.everything.query 只返回数据，kf.suggest.show 负责画。
这让「候选词」成为通用能力，别的插件能只用一个。
]]

local channel = require("channel")
local results = require("results")

local M = {}

-- 查询条数上限。
-- 🔴 不是随手定的：es.exe 不带 -n 时英文短词会导出数万条
-- （实测 "ge" = 72,870 条 / 9.4 MB），拖死引擎线程。
-- 见 kf-core/src/esession.rs:50 的 MAX_RESULTS 注释。
M.MAX_RESULTS = 200

-- 上一次查询的检索词，用于去重（on_query 每次文本变化都会调）。
local last_query = nil

--- 探测当前环境。
--- @return table probes
function M.probe()
  return {
    bridge_ok = false,
    es_path = kf.config.get("esPath") or "",
    everything_path = kf.config.get("everythingPath") or "",
  }
end

--- 把查询结果转成候选词行。
--- @param rows table[]
--- @return table[]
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

--- 用检索词刷新候选。
--- @param query string
--- @return number 结果条数
function M.refresh(query)
  if query == nil or query == "" then
    kf.suggest.clear()
    last_query = nil
    return 0
  end

  -- 🔴 去重：on_query 每 40ms 轮询一次，文本没变就不该重复查。
  --    不判重的话每次轮询都启一个 es.exe 子进程（约 130ms）。
  if query == last_query then
    return 0
  end
  last_query = query

  local probes = M.probe()
  local ch = channel.resolve({}, probes)
  if ch.kind == nil then
    kf.log("查询跳过：" .. channel.summary(ch))
    return 0
  end

  local rows = kf.everything.query(query, M.MAX_RESULTS)
  if rows == nil then
    kf.log("查询失败: " .. query)
    return 0
  end

  local n = #rows
  if n == 0 then
    kf.suggest.clear()
    return 0
  end

  kf.suggest.show(M.to_suggest_items(rows), { selected = 0, single_line = false })
  return n
end

--- 「search」动作：用选中文字查一次。
--- @return number
function M.search()
  local q = kf.selection.get_text()
  if q == nil or q == "" then
    kf.ui.tip(results.empty_hint(q))
    return 0
  end
  last_query = nil -- 强制重查
  local n = M.refresh(q)
  if n == 0 then
    kf.ui.tip(results.empty_hint(q))
  end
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

--- 清空候选。
function M.clear()
  last_query = nil
  kf.suggest.clear()
end

return M
