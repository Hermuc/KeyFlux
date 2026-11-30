--[[
everything_search/main.lua —— 插件入口（Lua 版）

# 模块划分
    channel.lua  通道探测（桥 / es.exe / 主程序三级回落）
    results.lua  es.exe 输出解析与显示整形
    actions.lua  动作编排

# 🔴 与原版的差异（显式记录，不是悄悄改）
Rust 版这个插件**不提供动作**（pluginhost.rs:280），它只是命令框里的搜索触发器。
Lua 版提供 search / open_path 两个动作，因为能力面不同。

命令框触发这条主路径仍由引擎的 esearch 会话驱动 —— Lua 版不接管它。
等 M5 补上 kf.everything 后，Lua 版才能真正接管查询。
]]

local actions = require("actions")
local channel = require("channel")

kf.action("search", actions.search)
kf.action("open_path", function() return actions.open_path(kf.selection.get_text()) end)

local probes = actions.probe()
kf.log(channel.summary(channel.resolve({}, probes)))
kf.log("everything_search (Lua) 已加载：search / open_path")
