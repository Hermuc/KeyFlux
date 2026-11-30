--[[
everything_search/lua/channel.lua —— Everything 通道探测

# 职责
决定「用什么方式查 Everything」：0x40C 命令框桥、es.exe、还是拉起主程序。
纯判定逻辑，不执行查询。

# 🔴 三级回落的理由（与 Rust esearch.rs 一致）
1. **0x40C 桥** —— 最快（实测首搜 115ms → 12ms），但依赖命令框在跑
2. **es.exe** —— 官方 CLI，慢一些但稳定
3. **拉起主程序** —— 最后手段，会弹窗口，用户至少还能用

不直接跳到 3，因为弹窗打断用户；不只用 1，因为命令框可能没启动。
]]

local M = {}

--- 通道类型。
M.KIND = {
  BRIDGE = "bridge",   -- 0x40C 命令框桥
  ES = "es",           -- es.exe 命令行
  GUI = "gui",         -- 拉起 Everything 主程序
}

--- 判定当前可用通道。
--- @param cfg table 已读出的配置
--- @param probes table 探测结果 { bridge_ok, es_path, everything_path }
--- @return table { kind = string, detail = string }
function M.resolve(cfg, probes)
  if probes.bridge_ok then
    return { kind = M.KIND.BRIDGE, detail = "0x40C 命令框桥" }
  end
  if probes.es_path and probes.es_path ~= "" then
    return { kind = M.KIND.ES, detail = probes.es_path }
  end
  if probes.everything_path and probes.everything_path ~= "" then
    return { kind = M.KIND.GUI, detail = probes.everything_path }
  end
  return { kind = nil, detail = "未找到任何可用通道" }
end

--- 生成一行摘要（与 Rust ChannelInfo::summary 对齐）。
--- @param ch table
--- @return string
function M.summary(ch)
  if ch.kind == nil then
    return "Everything 通道: 无（请检查 everythingPath / esPath 设置）"
  end
  return string.format("Everything 通道: %s（%s）", ch.kind, ch.detail)
end

--- 从设置里取触发键（只取第一个字符）。
--- 对应 Rust pluginhost.rs:243-248。
--- @param raw string|nil
--- @return string
function M.trigger_from(raw)
  if raw == nil or raw == "" then
    return " " -- plugin.json 的默认值
  end
  -- 🔴 只取第一个字符：plugin.json 说这是「单个可打印字符」。
  --    UTF-8 中文占多字节，按字节切会切坏 —— 用 utf8 库。
  local first = raw:match("^[%z\1-\127]") or raw:match("^[\194-\244][\128-\191]*")
  return first or " "
end

return M
