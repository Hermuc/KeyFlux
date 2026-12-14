-- 应用搜索插件
--
-- 触发：`a 应用名`（前缀 `a` 由 Rust 侧 actionKeywords 路由剥离）。
--
-- # 两条通道，为什么需要回落
--
-- 2026-12-05 实测：es.exe（`kf.everything.query` 走的通道）把整个查询串当
-- **字面字符串**匹配、不做分词：
--
--   `ext:lnk`          → 764 条  ✅（单独用能识别为扩展名过滤器）
--   `ext:lnk chrome`   → 0 条    ❌（整串当字面串）
--   `keyflux source`   → 0 条    ❌（连普通双词都失败）
--
-- 而 0x40C 主通道（`query_ipc`）把 text 原样交给 Everything，由它自己分词做 AND。
--
-- 所以策略是：**IPC 优先；IPC 不可用时回落「只查 ext:lnk + Lua 客户端筛」**。
-- 后者只能搜到快捷方式（搜不到 Program Files 的裸 exe），但至少能用。

kf.log("[app] 应用搜索插件已加载")

local function rank_of(path)
    local p = (path or ""):lower()
    if p:find("\\start menu\\", 1, true) then return 3 end
    if p:find("\\program files", 1, true) then return 2 end
    return 1
end

--- 查询。返回 (rows, channel)。
--- channel: "ipc" | "es-lnk" | "none"
local function query_rows(q, limit)
    -- ① IPC 主通道：支持 `ext:lnk;ext:exe 关键词` 这种组合
    if type(kf.everything.query_ipc) == "function" then
        local ok, rows = pcall(function()
            return kf.everything.query_ipc("ext:lnk;ext:exe " .. q, limit)
        end)
        -- 🔴 只要 IPC **调用成功**（哪怕返回空表）就直接采用，不再回落。
        --
        -- 2026-12-05 自查发现：原条件写的是 `#rows > 0`，于是「主通道正常
        -- 但没有匹配应用」时也会掉进回落 —— 白跑一次 es.exe（约 130ms），
        -- 还把提示误报成「主通道不可用」。
        --
        -- 空表 = 「查过了，确实没有」，不是「通道坏了」。两者必须区分：
        -- 失败时 query_ipc 返回 (nil, err)，`type(rows) == "table"` 自然为假。
        if ok and type(rows) == "table" then
            return rows, "ipc"
        end
    end

    -- ② 回落：只查 ext:lnk（单条件，es.exe 可用），客户端筛关键词。
    --    上限 2000 —— 快捷方式总数约 764 条，够覆盖。
    local ok, rows = pcall(function() return kf.everything.query("ext:lnk", 2000) end)
    if ok and type(rows) == "table" then
        local ql = q:lower()
        local hit = {}
        for _, r in ipairs(rows) do
            local name = (r.name or ""):lower()
            local path = (r.path or ""):lower()
            if name:find(ql, 1, true) or path:find(ql, 1, true) then
                -- 回落通道的 path 是父目录，拼成完整路径
                local full = (r.path or "")
                if full ~= "" and (r.name or "") ~= "" then
                    hit[#hit + 1] = { name = r.name, path = full .. "\\" .. r.name, is_folder = r.is_folder }
                end
            end
        end
        return hit, "es-lnk"
    end

    return {}, "none"
end

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:match("^%s*(.-)%s*$")

    if q == "" then
        kf.suggest.show({ {
            title = "应用搜索：输入应用名",
            sub = "如 a 微信、a code、a chrome",
        } }, { selected = 0, single_line = true })
        return
    end

    local rows, chan = query_rows(q, 40)

    if #rows == 0 then
        local hint = "试试更短的名字"
        if chan == "none" then
            hint = "两条通道都不可用（命令框/Everything 未运行？）"
        elseif chan == "es-lnk" then
            hint = "仅搜到快捷方式（主通道不可用）· 试试更短的名字"
        end
        kf.suggest.show({ { title = "没找到应用：" .. q, sub = hint } },
            { selected = 0, single_line = true })
        return
    end

    local all = {}
    for _, r in ipairs(rows) do
        local full = r.path or ""
        local name = r.name or ""
        if full ~= "" and name ~= "" then
            all[#all + 1] = {
                full = full,
                rank = rank_of(full),
                label = (name:gsub("%.lnk$", ""):gsub("%.exe$", "")),
            }
        end
    end

    table.sort(all, function(a, b)
        if a.rank ~= b.rank then return a.rank > b.rank end
        if #a.label ~= #b.label then return #a.label < #b.label end
        return a.label < b.label
    end)

    -- 通道标记：让用户一眼看出走的是主通道还是回落。
    --
    -- 🔴 这不是调试残留，是**可观测性**：appsearch 第一版因为 es.exe
    -- 不支持组合查询而完全失效，但日志全绿、加载成功 —— 用户看到的只是
    -- 「没找到应用」。把通道显式写出来，出问题时能立刻分辨是「真没有」
    -- 还是「通道降级了」。
    local tag = (chan == "ipc") and "· IPC" or "· 回落(仅快捷方式)"

    local seen, items = {}, {}
    for _, it in ipairs(all) do
        local key = it.label:lower()
        if not seen[key] and #items < 12 then
            seen[key] = true
            items[#items + 1] = {
                title = it.label,
                sub = it.full .. "   " .. tag,
                open = it.full,
            }
        end
    end

    kf.suggest.show(items, { selected = 0, single_line = false })
end)

kf.log("[app] on_query 已注册")