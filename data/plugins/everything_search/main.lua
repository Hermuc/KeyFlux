--[[
everything_search/main.lua —— 插件入口（Lua 版）

# 模块划分
    channel.lua  通道探测（桥 / es.exe / 主程序三级回落）
    results.lua  es.exe 输出解析与显示整形（纯函数，可单测）
    actions.lua  查询编排：kf.everything.query → kf.suggest.show

# 🔴 候选词是通用能力
kf.suggest 不绑 Everything —— 任何插件都能往命令框投递候选。
Everything 只是它的第一个消费者。

# 🔴 与原版的差异（显式记录）
Rust 版这个插件**不提供动作**（pluginhost.rs:285），它只是命令框里的搜索触发器。
Lua 版提供三个动作，因为能力面不同：search / open_path / clear。
命令框前置键触发那条主路径仍由引擎的 esearch 会话驱动。
]]

local actions = require("actions")
local channel = require("channel")

kf.action("search", actions.search)
kf.action("open_path", function()
  return actions.open_path(kf.selection.get_text())
end)
kf.action("clear", actions.clear)

local probes = actions.probe()
kf.log(channel.summary(channel.resolve({}, probes)))
kf.log("everything_search (Lua) 已加载：search / open_path / clear")
