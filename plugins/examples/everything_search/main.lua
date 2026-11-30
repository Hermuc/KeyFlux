--[[
everything_search/main.lua —— 插件入口（Lua 版）

# 模块划分
    channel.lua  通道探测（es.exe / 主程序回落）
    results.lua  输出解析与显示整形（纯函数，可单测）
    actions.lua  查询编排

# 🔴 主路径是「实时刷新」
kf.suggest.on_query 在命令框检索词变化时回调（引擎每 40ms 轮询一次文本），
插件据此重查并刷新候选。这是「输入任意字符就实时刷新」的实现方式。

# 🔴 候选词是通用能力
kf.suggest 不绑 Everything —— 任何插件都能往命令框投递候选。
]]

local actions = require("actions")
local channel = require("channel")

-- 实时刷新：命令框检索词一变就重查
kf.suggest.on_query(function(text)
  actions.refresh(text)
end)

kf.action("search", actions.search)
kf.action("open_path", function()
  return actions.open_path(kf.selection.get_text())
end)
kf.action("clear", actions.clear)

local probes = actions.probe()
kf.log(channel.summary(channel.resolve({}, probes)))
kf.log("everything_search (Lua) 已加载：实时刷新 + search / open_path / clear")
