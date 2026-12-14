--[[
quick_switch/main.lua —— 插件入口（Lua 版）

# 这个文件只做三件事
1. require 各模块
2. 用 kf.action 注册两个动作
3. 打印一行启动摘要

# 🔴 为什么入口要这么薄
入口越薄，改业务逻辑时越不容易碰到「注册顺序」「权限」这些与功能无关的东西。
所有实际逻辑都在 lua/ 下的模块里，各自单一职责：

    config.lua   配置读取与默认值
    history.lua  历史记录的格式、读写、裁剪
    rank.lua     候选排序与排除规则
    actions.lua  两个对外动作的编排

# 🔴 require 的路径
沙箱注入了受限 require，只允许加载**本插件目录**下的 lua/ 模块
（设计文档 §5.6）。所以 require("config") 解析到 lua/config.lua。

# 与 Rust 版的关系
本文件是**双轨**中的 Lua 轨：plugin.json 的 entry.kind 决定走哪条。
Rust 版（kf-engine/src/pluginhost.rs 的 quick_switch_main）保持可用，出问题能切回。
]]

local actions = require("actions")

-- 🔴 对外动作 id 是 "goto"（清单声明的），但 Lua 函数名必须是 jump ——
--    goto 在 5.2+ 是保留字，不能作为字段名。

kf.action("goto", actions.jump)
kf.action("clear_history", actions.clear_history)

kf.log("quick_switch (Lua) 已加载：goto / clear_history")
