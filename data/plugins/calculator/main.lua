-- 计算器插件
--
-- 触发：命令框输入 `=` 开头的算式（如 `=1+2*3`）。
-- 前缀由 Rust 侧 actionKeywords 路由剥离，本脚本只拿到 `1+2*3`。
--
-- 求值逻辑在 `lua/eval.lua`（纯函数、可单测）；本文件只负责 UI 投递。

local ev = require("eval")

kf.log("[calc] 计算器插件已加载")

kf.suggest.on_query(function(text)
    if text == nil then text = "" end

    -- 空内容（只打了 `=`）：给用法提示，而不是留一个空列表。
    if text:match("^%s*$") then
        kf.suggest.show({ {
            title = "计算器：输入算式",
            sub = "如 1+2*3、/(1+2)*3、2^10",
        } }, { selected = 0, single_line = true })
        return
    end

    local v, err = ev.evaluate(text)
    if not v then
        kf.suggest.show({ {
            title = "算不了：" .. tostring(err),
            sub = "原始输入：" .. text,
        } }, { selected = 0, single_line = true })
        return
    end

    local out = ev.fmt(v)
    kf.suggest.show({ {
        title = text .. " = " .. out,
        sub = "回车复制结果",
        -- 🔴 `copy` 是**不上屏**的隐藏字段（KFR3 只编码 title/sub）。
        --    引擎在 suggest.show 时记下它，回车时写进剪贴板 ——
        --    见 kf-engine/src/esearchcmd.rs 的 esearch_open_selected。
        copy = out,
    } }, { selected = 0, single_line = true })
end)

kf.log("[calc] on_query 已注册")