--[[
quick_switch/lua/rank.lua —— 候选排序

# 职责
把历史记录排成「用户最可能想去」的顺序。纯函数，无 I/O。

# 🔴 为什么不用最近使用排序
只用「最近」会让「刚打开过的目录」永远排第一 —— 用户想去的是**下一个**。
所以用 `最近性 × 使用频率` 的加权分：

    score = recency_weight / (hours_since + 1) + count * freq_weight

这个形状来自 AHK 的 `FolderRanker.ahk`，不是新设计。

# 中文路径
AHK 版有中文排序特殊处理。Lua 的 `string.lower` 对 UTF-8 中文无意义
（字节级），所以中文目录之间**按原字节序** —— 与 AHK 的 zh 排序不完全一致。
这是已知差异，见模块末尾说明。
]]

local M = {}

-- 权重：与 AHK FolderRanker.ahk 的量级一致。
-- recency 主导（用户更可能回到刚用的目录），freq 只做微调。
M.RECENCY_WEIGHT = 100.0
M.FREQ_WEIGHT = 1.0

--- 计算单条记录的分。
--- @param entry table { ts, count, path }
--- @param now number 当前 unix 秒
--- @return number
function M.score(entry, now)
  local age = now - (entry.ts or 0)
  if age < 0 then
    -- 时钟回拨（用户改系统时间）：当作刚用过，不要给出负数分母。
    age = 0
  end
  local hours = age / 3600.0
  local recency = M.RECENCY_WEIGHT / (hours + 1.0)
  local freq = (entry.count or 0) * M.FREQ_WEIGHT
  return recency + freq
end

--- 把秒数格式化成「多久以前」。
--- 对应 AHK 的 relative_time。
--- @param ts number
--- @param now number
--- @return string
function M.relative_time(ts, now)
  local d = now - (ts or 0)
  if d < 0 then d = 0 end
  if d < 60 then
    return "刚刚"
  elseif d < 3600 then
    return string.format("%d 分钟前", math.floor(d / 60))
  elseif d < 86400 then
    return string.format("%d 小时前", math.floor(d / 3600))
  elseif d < 86400 * 30 then
    return string.format("%d 天前", math.floor(d / 86400))
  else
    return string.format("%d 个月前", math.floor(d / (86400 * 30)))
  end
end

--- 取路径的最后一段（显示用）。
--- 对应 AHK 的 folder_name。
--- @param path string
--- @return string
function M.folder_name(path)
  if path == nil or path == "" then
    return ""
  end
  -- 去掉末尾分隔符再取最后一段
  local trimmed = path:gsub("[\\/]+$", "")
  local name = trimmed:match("[^\\/]+$")
  return name or trimmed
end

--- 排序候选。
--- @param entries table[] { ts, count, path }
--- @param now number
--- @param limit number|nil 最多返回多少条
--- @return table[] 每项 { path, score, relative_time, count, name }
function M.rank(entries, now, limit)
  local scored = {}
  for _, e in ipairs(entries) do
    scored[#scored + 1] = {
      path = e.path,
      count = e.count or 0,
      score = M.score(e, now),
      relative_time = M.relative_time(e.ts, now),
      name = M.folder_name(e.path),
    }
  end
  table.sort(scored, function(a, b)
    if a.score == b.score then
      -- 同分按路径字典序，保证结果稳定（否则每轮顺序随机，浮层会跳）。
      return a.path < b.path
    end
    return a.score > b.score
  end)
  if limit ~= nil and #scored > limit then
    local out = {}
    for i = 1, limit do
      out[i] = scored[i]
    end
    return out
  end
  return scored
end

--- 路径是否命中排除前缀。
--- @param path string
--- @param prefixes string[]
--- @return boolean
function M.is_excluded(path, prefixes)
  if prefixes == nil or #prefixes == 0 then
    return false
  end
  -- 🔴 不区分大小写：Windows 路径大小写不敏感，
  --    "C:\Temp" 与 "c:\temp" 必须都被排除。
  local lower = path:lower()
  for _, p in ipairs(prefixes) do
    if lower:sub(1, #p) == p:lower() then
      return true
    end
  end
  return false
end

return M
