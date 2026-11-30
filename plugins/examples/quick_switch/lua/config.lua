--[[
quick_switch/lua/config.lua —— 插件配置读取

# 职责
把 `plugin-settings.json` 里的值读成带类型与默认值的配置对象。
**只做读取**，不做任何业务判断。

# 🔴 为什么默认值写在这里而不是只依赖 plugin.json
`kf.config.get` 在配置缺失时返回 nil（用户从没打开过设置面板）。
没有默认值，每个调用点都要写 `or 800` —— 散落各处的魔法数字，
改默认值要全文搜索。集中在这里，改一处即可。

# 与 Rust 版的对齐
默认值逐项对应 `plugin.json` 的 `settings[].default`
（Rust 侧 `max_history` 的 `DEFAULT_MAX_HISTORY = 200` 也一致）。
]]

local M = {}

-- 与 plugin.json 的 settings[].default 逐项一致。
M.DEFAULTS = {
  collectEnabled = true,
  autoShow = true,
  autoJumpOpen = true,
  autoJumpSave = false,
  pollIntervalMs = 800,
  maxHistory = 200,
  overlayRows = 8,
  overlayRowsCompact = 4,
  excludedPrefixes = "",
}

--- 读一个布尔配置。
--- @param key string 配置键（不含插件前缀）
--- @return boolean
local function get_bool(key)
  local raw = kf.config.get(key)
  if raw == nil then
    return M.DEFAULTS[key]
  end
  -- 🔴 只认字面 "true"：与 Rust 侧 read_bool_setting 一致
  --    （settings 存的是字符串，不是 JSON 布尔）。
  return raw == "true"
end

--- 读一个数字配置。
--- @param key string
--- @return number
local function get_number(key)
  local raw = kf.config.get(key)
  if raw == nil then
    return M.DEFAULTS[key]
  end
  local n = tonumber(raw)
  -- 解析失败回落默认：历史条数不该因为配置写错就变成 0（那会清空历史）。
  if n == nil then
    return M.DEFAULTS[key]
  end
  return n
end

--- 读一个字符串配置。
--- @param key string
--- @return string
local function get_string(key)
  local raw = kf.config.get(key)
  if raw == nil then
    return M.DEFAULTS[key]
  end
  return raw
end

--- 读全部配置。
--- @return table
function M.load()
  return {
    collectEnabled = get_bool("collectEnabled"),
    autoShow = get_bool("autoShow"),
    autoJumpOpen = get_bool("autoJumpOpen"),
    autoJumpSave = get_bool("autoJumpSave"),
    pollIntervalMs = get_number("pollIntervalMs"),
    maxHistory = get_number("maxHistory"),
    overlayRows = get_number("overlayRows"),
    overlayRowsCompact = get_number("overlayRowsCompact"),
    excludedPrefixes = get_string("excludedPrefixes"),
  }
end

--- 把 excludedPrefixes 的多行文本拆成前缀列表。
--- 空行被丢弃（用户在设置里多按回车不该产生空前缀）。
--- @param text string
--- @return string[]
function M.split_prefixes(text)
  local out = {}
  for line in (text or ""):gmatch("[^\r\n]+") do
    local t = line:match("^%s*(.-)%s*$")
    if t ~= "" then
      out[#out + 1] = t
    end
  end
  return out
end

return M
