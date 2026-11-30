--[[
quick_switch/lua/history.lua —— 历史记录的读写与裁剪

# 职责
只管 `history.tsv` 的**格式**：解析、序列化、裁剪。不含排序策略（见 rank.lua）。

# 文件读写走 `kf.fs`（M5 已落地）
沙箱移除了 `io` / `os`（luahost.rs 的 sandbox_removes_os_io_package），
所以不能用标准库读写文件。宿主提供了受限的 `kf.fs`：

    kf.fs.read_text(name)   -> string|nil   读插件数据目录下的文件
    kf.fs.write_text(name, s) -> boolean    写（目录不存在会自动建）
    kf.fs.exists(name)      -> boolean

`name` 只能是**单个相对文件名**（如 `"history.tsv"`），
不能含 `..`、`/`、`\`、`:` —— 这是宿主的隔离边界，
插件之间互相读不到数据。

# 格式（与 Rust history.rs 一致）
每行：`<unix秒>\t<访问次数>\t<路径>`
路径里的制表符与换行会被替换成空格（否则一行变两行）。
]]

local M = {}

--- 解析单行。坏行返回 nil（由调用方统计跳过数）。
--- @param line string
--- @return table|nil { ts = number, count = number, path = string }
function M.parse_line(line)
  if line == nil or line == "" then
    return nil
  end
  -- 用 "^(%d+)\t(%d+)\t(.*)$" 而不是 split：
  -- 路径里可能有制表符残留，贪婪匹配到行尾更稳。
  local ts, count, path = line:match("^(%d+)\t(%d+)\t(.*)$")
  if ts == nil then
    return nil
  end
  return {
    ts = tonumber(ts),
    count = tonumber(count),
    path = path,
  }
end

--- 解析整个文件内容。
--- @param text string
--- @return table entries, number bad_lines
function M.parse(text)
  local entries = {}
  local bad = 0
  for line in (text or ""):gmatch("[^\r\n]+") do
    local e = M.parse_line(line)
    if e == nil then
      bad = bad + 1
    else
      entries[#entries + 1] = e
    end
  end
  return entries, bad
end

--- 把一条记录序列化成一行。
--- 🔴 路径里的制表符/换行必须替换 —— 否则写出去的行无法再解析回来。
--- @param entry table
--- @return string
function M.format_line(entry)
  local path = tostring(entry.path or "")
  path = path:gsub("[\t\r\n]", " ")
  return string.format("%d\t%d\t%s", entry.ts or 0, entry.count or 1, path)
end

--- 序列化整个列表。
--- @param entries table[]
--- @return string
function M.serialize(entries)
  local lines = {}
  for _, e in ipairs(entries) do
    lines[#lines + 1] = M.format_line(e)
  end
  return table.concat(lines, "\n")
end

--- 记录一次访问：已有则 ts 更新、count+1；没有则新增。
--- @param entries table[] 原地修改
--- @param path string
--- @param now number unix 秒
--- @return table[] 同一个数组
function M.record(entries, path, now)
  for _, e in ipairs(entries) do
    if e.path == path then
      e.ts = now
      e.count = (e.count or 0) + 1
      return entries
    end
  end
  entries[#entries + 1] = { ts = now, count = 1, path = path }
  return entries
end

--- 按条数上限裁剪：保留 ts 最新的 limit 条。
--- 🔴 按时间而不是按次数裁 —— 用户最近用的目录比很久以前用了一百次的更该留下。
--- @param entries table[]
--- @param limit number
--- @return table[]
function M.trim(entries, limit)
  if limit <= 0 or #entries <= limit then
    return entries
  end
  -- 复制后按 ts 降序排，取前 limit 个（不改原数组顺序）。
  local sorted = {}
  for i, e in ipairs(entries) do
    sorted[i] = e
  end
  table.sort(sorted, function(a, b)
    return (a.ts or 0) > (b.ts or 0)
  end)
  local out = {}
  for i = 1, limit do
    out[i] = sorted[i]
  end
  return out
end

-- ── 面向调用方的接口 ────────────────────────────────────────────────
--
-- 🔴 这一层与上面的纯格式函数分开：格式函数可脱离宿主测试，
--    这一层需要 kf.fs（M5 能力）。能力缺失时降级为「空历史」而不是报错 ——
--    插件加载失败比排序不准更糟。

--- 读历史文件。
--- @return table[] entries
function M.load()
  if not kf.fs or not kf.fs.read_text then
    kf.log("警告：kf.fs 不可用，历史读取降级为空")
    return {}
  end
  local text = kf.fs.read_text("history.tsv")
  if text == nil then
    return {} -- 文件不存在是正常情况（还没用过）
  end
  local entries, bad = M.parse(text)
  if bad > 0 then
    kf.log(string.format("历史文件有 %d 行损坏，已跳过", bad))
  end
  return entries
end

--- 记录一次访问并落盘。
--- @param path string
--- @param now number
function M.record(path, now)
  local entries = M.load()
  M.record_in_memory(entries, path, now)
  M.save(entries)
end

--- 内存内记录（不落盘）。供测试与批量场景用。
--- @param entries table[]
--- @param path string
--- @param now number
--- @return table[]
function M.record_in_memory(entries, path, now)
  for _, e in ipairs(entries) do
    if e.path == path then
      e.ts = now
      e.count = (e.count or 0) + 1
      return entries
    end
  end
  entries[#entries + 1] = { ts = now, count = 1, path = path }
  return entries
end

--- 落盘。
--- @param entries table[]
function M.save(entries)
  if not kf.fs or not kf.fs.write_text then
    kf.log("警告：kf.fs 不可用，历史未落盘")
    return
  end
  kf.fs.write_text("history.tsv", M.serialize(entries))
end

--- 清空历史。
function M.clear()
  if kf.fs and kf.fs.write_text then
    kf.fs.write_text("history.tsv", "")
  else
    kf.log("警告：kf.fs 不可用，无法清空历史文件")
  end
end

return M
