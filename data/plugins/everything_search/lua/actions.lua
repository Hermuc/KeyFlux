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

-- Everything 是否已经试过拉起（避免每次按键都试）。
local ev_launched = false

--- 探测当前环境。
--- @return table probes
function M.probe()
  return {
    -- ⚠️ Lua 层**无法探测**命令框是否在跑（没有对应 API）。
    -- 这个字段恒为 false，只影响 channel.summary() 的诊断文本，
    -- 不再影响实际查询路径 —— 真正的通道选择见 M.refresh 里的 query_ipc 优先。
    bridge_ok = false,
    es_path = kf.config.get("esPath") or "",
    everything_path = kf.config.get("everythingPath") or "",
  }
end

--- 确保 Everything 在跑。
---
--- # 🔴 为什么必须有这一步（2026-12-01 实测）
---
--- es.exe 在 Everything 主程序未运行时返回
--- `Error 8: Everything IPC not found`，查询直接失败 ——
--- 用户看到的是「搜索模式里什么都不显示」。
---
--- 用户不会先手动开 Everything 再搜索。原实现判定出 GUI 通道后
--- **没有任何地方真正启动它**，所以 Everything 一退出就永久空白。
---
--- @return boolean 是否可用
function M.ensure_everything()
  if ev_launched then
    return true
  end
  local ok = kf.everything.ensure_running()
  if ok then
    ev_launched = true
    -- 进程建起来要 1-2 秒（实测），给 es.exe 一点时间连上 IPC。
    -- 不等待的话第一次查询仍会 Error 8。
    kf.log("Everything 未运行，已拉起（首次查询可能需重试一次）")
  end
  return ok
end

--- 查询失败后复位「已拉起」标记，让下一次能重新尝试。
---
--- # 🔴 为什么必须有这个函数（2026-12-02 自查发现）
---
--- `ev_launched` 只会被置 true，从不复位。于是：
---   ① 首次搜索 → 拉起 Everything → ev_launched = true
---   ② 用户后来退出 Everything（或它崩溃）
---   ③ 再搜索 → ensure_everything() 看到 true 直接返回 → **不检查也不拉起**
---      → 查询失败 → 候选列表永久空白
---
--- 这正是本文件 :52 注释里写的「Everything 一退出就永久空白」——
--- 之前的修复只加了「首次拉起」，没处理「拉起后又退出」。
---
--- 只在**明确表示 Everything 不可用**的错误码上复位：
---   · everything-down  —— 进程没了
---   · es-timeout       —— 卡住，下次重试
--- 不动 no-permission / es-not-found：那不是「拉起来就能好」的问题，
--- 每次按键重试只会白白起子进程。
function M.note_failure(err)
  if err == "everything-down" or err == "es-timeout" then
    ev_launched = false
  end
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

  -- 查询前确保 Everything 活着。
  M.ensure_everything()

  -- 🔴 取两个返回值：(rows, err)。
  --
  -- 只取 rows 也能跑（Lua 丢弃多余返回值），但那样失败时只有一句
  -- 「查询失败」—— 用户不知道该等还是该去启动 Everything。
  -- err 与 AHK 的 ES_ERR_* 常量逐字相同。
  -- 🔴 优先走 0x40C 主通道（query_ipc，约 12ms），再回落 es.exe（约 130ms）。
  --
  -- 2026-12-05 自查发现：原来只用 kf.everything.query（es.exe 子进程），
  -- 而 M.probe() 里的 `bridge_ok` 是**硬编码 false**，注释说的「三级回落」
  -- 第 1 级从来没生效过 —— 通道判定永远落在 es/gui 上。
  --
  -- query_ipc 不可用时返回 (nil, "no-commandbox")，下面的重试逻辑会自然回落。
  local rows, err
  if type(kf.everything.query_ipc) == "function" then
    rows, err = kf.everything.query_ipc(query, M.MAX_RESULTS)
  end
  if rows == nil then
    -- 主通道不可用（命令框没起）或首次查询 Everything 还没连上 IPC。
    -- 重试一次，仍失败才放弃。
    rows, err = kf.everything.query(query, M.MAX_RESULTS)
    if rows == nil then
      kf.log(("查询失败(%s): %s"):format(err or "unknown", query))
      -- 复位「已拉起」标记：Everything 可能中途退出了，下次要能重试。
      M.note_failure(err)
      -- 按错误码给不同提示：用户要做的事不一样。
      if err == "everything-down" then
        kf.ui.tip("Everything 没在运行，已尝试拉起")
      elseif err == "es-timeout" then
        kf.ui.tip("Everything 正忙（多半在重建索引），稍后再试")
      elseif err == "es-not-found" then
        kf.ui.tip("找不到 es.exe，请检查 Everything 是否安装")
      elseif err == "no-permission" then
        kf.ui.tip("插件缺少 run 权限")
      end
      return 0
    end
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
