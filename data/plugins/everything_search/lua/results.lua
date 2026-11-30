--[[
everything_search/lua/results.lua —— es.exe 输出解析与结果整形

# 职责
把 `es.exe` 的 stdout 解析成结果列表；把结果格式化成命令框能吃的形状。
纯函数，无 I/O，可脱离宿主测试。

# 🔴 es.exe 的输出格式
默认每行一个完整路径（UTF-8），行尾 `\r\n`。
`-n <N>` 限制条数；`-path-columns` 之类的选项会改格式 —— 我们不用。
]]

local M = {}

--- 解析 es.exe 的 stdout。
--- @param text string
--- @param limit number|nil
--- @return table[] 每项 { path, name, dir }
function M.parse_es_output(text, limit)
  local out = {}
  if text == nil then
    return out
  end
  for line in text:gmatch("[^\r\n]+") do
    local p = line:match("^%s*(.-)%s*$")
    if p ~= "" then
      out[#out + 1] = M.make_item(p)
      if limit ~= nil and #out >= limit then
        break
      end
    end
  end
  return out
end

--- 从一个路径构造结果项。
--- @param path string
--- @return table { path, name, dir }
function M.make_item(path)
  local trimmed = path:gsub("[\\/]+$", "")
  local name = trimmed:match("[^\\/]+$") or trimmed
  local dir = trimmed:match("^(.*)[\\/][^\\/]+$") or ""
  return { path = path, name = name, dir = dir }
end

--- 格式化成命令框的双行显示。
--- 对应 KFR3 的 title / sub 两栏。
--- @param item table
--- @return string title, string sub
function M.to_display(item)
  return item.name, item.dir
end

--- 结果为空时的提示文本。
--- @param query string
--- @return string
function M.empty_hint(query)
  if query == nil or query == "" then
    return "没有选中文字可搜索"
  end
  return string.format("没有匹配「%s」的结果", query)
end

return M
