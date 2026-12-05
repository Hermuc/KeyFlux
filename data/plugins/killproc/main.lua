-- 结束进程插件
--
-- 触发：`kill <关键词>`（前缀 `kill` 由 Rust 侧 actionKeywords 路由剥离）。
-- 回车对匹配到的进程执行 `taskkill /IM <exe> /F`。
--
-- # 为什么只列「有可见窗口」的进程
--
-- 用 `kf.window.list` 而不是 tasklist —— 后者要读子进程输出，Lua 沙箱没有这个能力。
-- 而 EnumWindows 已覆盖用户**看得见**的应用，也正是想结束的那些。
-- 后台服务不在本插件范围（那更该去服务管理器）。
--
-- # 参数传递
--
-- 靠 `open` + `openArgs` 两个字段：
--   open     = "taskkill.exe"        → ShellExecuteW 的 lpFile
--   openArgs = "/IM chrome.exe /F"   → lpParameters
-- 2026-12-05 之前 `SuggestAction::Open` 只有单字符串形态，表达不了参数，
-- 本插件因此被删过一次（不能交付「弹窗但不杀进程」的假功能）。

kf.log("[kill] 结束进程插件已加载")

-- 系统关键进程：即使名字匹配也不提供（防手滑，不是安全边界）。
-- `kill ex` 的首条候选不该是 explorer.exe（结束它会让桌面消失）。
local PROTECTED = {
    ["explorer.exe"] = true, ["csrss.exe"] = true, ["winlogon.exe"] = true,
    ["services.exe"] = true, ["lsass.exe"] = true, ["svchost.exe"] = true,
    ["dwm.exe"] = true, ["wininit.exe"] = true, ["system"] = true,
    ["keyflux.exe"] = true,          -- 别把自己杀了
    ["keyflux-commandinput.exe"] = true,
}

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:lower():match("^%s*(.-)%s*$")

    local ok, wins = pcall(function() return kf.window.list(500) end)
    if not ok or type(wins) ~= "table" then
        kf.suggest.show({ { title = "枚举窗口失败", sub = "插件缺 window 权限？" } },
            { selected = 0, single_line = true })
        return
    end

    -- 聚合：exe → { count, sample_title }
    local map, order = {}, {}
    for _, w in ipairs(wins) do
        local exe = (w.exe or ""):lower()
        local title = w.title or ""
        if exe ~= "" and title ~= "" then
            if not map[exe] then
                map[exe] = { count = 0, sample = title }
                order[#order + 1] = exe
            end
            map[exe].count = map[exe].count + 1
        end
    end

    if q == "" then
        kf.suggest.show({ {
            title = "结束进程：输入进程名",
            sub = "如 kill chrome、kill code。只列出有窗口的进程。",
        } }, { selected = 0, single_line = true })
        return
    end

    local items = {}
    local protected_hits = {}
    for _, exe in ipairs(order) do
        local e = map[exe]
        local hit = exe:find(q, 1, true) ~= nil
        if not hit then
            for _, w in ipairs(wins) do
                if (w.exe or ""):lower() == exe and (w.title or ""):lower():find(q, 1, true) then
                    hit = true
                    break
                end
            end
        end
        if hit then
            if PROTECTED[exe] == true then
                -- 🔴 受保护进程**不进候选列表**。
                --
                -- 2026-12-05 自查发现：原来把它们放进候选但不给 open，
                -- 注释却写「回车会因路径不存在被拒」—— **这是错的**。
                -- 实际链路（esearchcmd.rs:774 → :826）：take_suggest_action 返回 None
                -- 后落到「打开文件」分支，而插件候选不在 ESEARCH_HITS 里 ⇒
                -- picked 为 None ⇒ 直接 return，**静默无响应**。
                -- 候选列表的契约是「每一项都能回车执行」，放一个按了没反应的项
                -- 只会让用户以为插件卡了。所以改为：只记下来，最后单独提示。
                protected_hits[#protected_hits + 1] = exe
            elseif #items < 10 then
                items[#items + 1] = {
                    title = exe .. "   （回车结束）",
                    sub = string.format("%d 个窗口 · %s", e.count, e.sample),
                    open = "taskkill.exe",
                    openArgs = "/IM " .. exe .. " /F",
                }
            end
        end
    end

    if #items == 0 then
        -- 命中的全是受保护进程：明确告诉用户为什么不能结束，
        -- 而不是丢一句「没有匹配的进程」（那会让人以为名字打错了）。
        if #protected_hits > 0 then
            kf.suggest.show({ {
                title = "受保护的系统进程：" .. table.concat(protected_hits, ", "),
                sub = "结束它会破坏系统或 KeyFlux 自身，本插件不提供",
            } }, { selected = 0, single_line = true })
            return
        end
        kf.suggest.show({ {
            title = "没有匹配的进程：" .. q,
            sub = "只列出有可见窗口的进程；后台进程不在范围内",
        } }, { selected = 0, single_line = true })
        return
    end

    kf.suggest.show(items, { selected = 0, single_line = true })
end)

kf.log("[kill] on_query 已注册")