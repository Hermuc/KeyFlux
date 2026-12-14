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

-- 🔴 这里**不注册** kf.suggest.on_query。
--
-- 2026-12-05 自查发现：注册 on_query 是纯浪费，且会拖慢每一次按键。
--
-- 机制（kf-engine/src/luahost.rs:1896 与 esearchcmd.rs 的 esearch_poll）：
--   ① fire_query_callback 是**同步**的，插件先跑完才轮到内置查询；
--   ② suggest.show 在 :1896 直接 post_results 到命令框 —— 即使不认领也投递；
--   ③ 本插件不声明 actionKeywords ⇒ 不认领 ⇒ 内置查询随后照常执行并覆盖。
--
-- 于是每次文本变化的时间线是：
--   0ms    插件启 es.exe 查询  → 约 130ms 后投递（无排序/无噪声过滤的原始结果）
--   130ms  内置 0x40C 查询     → 约 12ms 后投递（有排序 + 噪声过滤 + 路径匹配）
--   142ms  内置结果覆盖插件结果
--
-- 用户最终看到的是内置结果（正确的），但为它多等了 130ms。
--
-- 本插件的原始设计是「选中文字 → 按键 → 搜索」（见 kf.action("search") 与
-- plugin.json 的 description），那条路径**不需要** on_query。
-- 命令框里的实时文件搜索由引擎内置查询负责，本来就有、而且快 10 倍。

kf.action("search", actions.search)
kf.action("open_path", function()
  return actions.open_path(kf.selection.get_text())
end)
kf.action("clear", actions.clear)

local probes = actions.probe()
kf.log(channel.summary(channel.resolve({}, probes)))
kf.log("everything_search (Lua) 已加载：选中动作 search / open_path / clear（命令框实时搜索由引擎内置查询负责）")
