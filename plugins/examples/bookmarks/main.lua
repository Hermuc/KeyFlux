-- 书签搜索插件
--
-- 触发：`b 关键词`（前缀 `b` 由 Rust 侧 actionKeywords 路由剥离）。
--
-- # 数据源
--
-- Chrome / Edge 把书签存成 **JSON 文本文件**（不是 SQLite），可以直接读：
--   %LOCALAPPDATA%\Google\Chrome\User Data\Default\Bookmarks
--   %LOCALAPPDATA%\Microsoft\Edge  User Data\Default\Bookmarks
--
-- 这两个路径都在 `kf.paths` 的只读白名单里（见 luahost.rs 的 READ_WHITELIST）。
--
-- # 为什么不用 JSON 库
--
-- Lua 沙箱没有 JSON 库，也没有 load()。所以用**模式匹配**提取条目 ——
-- Chrome 的每个 URL 书签是固定形状：
--
--   {"date_added":"...","name":"GitHub","type":"url","url":"https://github.com"}
--
-- # 🔴 必须用 `[^}]-` 而不是 `.-`
--
-- 2026-12-05 自查发现：原来的 `.-` 会**跨对象匹配**，产生 7/46 条错误数据。
--
-- 书签里有 **folder 对象**（`"type":"folder"`），它有 name 但**没有 url**：
--
--   {"guid":"...","id":"7","name":"软件博客","source":"unknown","type":"folder"},
--   {"children":[ {"name":"脚本 · Hamibot", ... "url":"https://hamibot.com/..."} ]}
--
-- `.-` 会从「软件博客」一路跨过 `}` 找到**下一个子书签**的 url，于是：
--   错误条目：软件博客 → https://hamibot.com/dashboard/scripts
--   真实条目「脚本 · Hamibot」被整个跳过（它的 name 已在上一轮匹配中被跨过）。
--
-- 实测（本机 Edge，46 条书签）：7 条错、7 个真实书签搜不到。
--
-- `[^}]-` 限定「不跨越 `}`」，folder 的 name 后面紧跟 `}` ⇒ 匹配失败、跳过，
-- 而真正的 url 书签 name 与 url 在同一对象内 ⇒ 正常匹配。
-- 实测修复后 46 条逐条与 JSON 完全一致（0 漏 0 多）。
--
-- ⚠️ 已知局限：name/url 里含**转义引号**（`\"`）或 `}` 时会截断。
--    实测本机 46 条里 0 条含这两种字符；失败方向是「少几条」而不是「读出乱码」。

kf.log("[bm] 书签搜索插件已加载")

--- 读一个书签文件。返回 (text|nil)。
local function read_bookmarks(envname, relpath)
    if type(kf.paths.env) ~= "function" then return nil end
    local base = kf.paths.env(envname)
    if not base then return nil end
    local text = kf.paths.read_text(base .. "\\" .. relpath)
    return text
end

--- 从 Chrome 风格书签 JSON 里提取 (name, url) 对。
local function extract_entries(text)
    local out = {}
    if type(text) ~= "string" or #text == 0 then return out end
    -- 名字里可能含转义引号；用 [^"\] 排除引号与反斜杠，最简单的稳妥写法。
    -- 每条： "name":"<名字>"  ...  "url":"<链接>"
    for name, url in text:gmatch('"name"%s*:%s*"([^"\\]*)"[^}]-"url"%s*:%s*"([^"\\]*)"') do
        if url ~= "" and (url:sub(1, 4) == "http" or url:sub(1, 7) == "file://" or url:sub(1, 5) == "chrome") then
            out[#out + 1] = { name = name, url = url }
        end
    end
    return out
end

--- 加载全部书签。
---
--- 🔴 **不做缓存**：书签文件只有 ~38KB，读一次约 0.2ms，
---    而缓存会让「用户刚加的书签搜不到，必须重启引擎」。
---    书签是低频变更数据，但「加了就生效」比省那 0.2ms 重要得多。
local function load_all()
    local cache = {}
    local sources = {
        { "LOCALAPPDATA", "Google\\Chrome\\User Data\\Default\\Bookmarks" },
        { "LOCALAPPDATA", "Microsoft\\Edge\\User Data\\Default\\Bookmarks" },
    }
    for _, s in ipairs(sources) do
        local text = read_bookmarks(s[1], s[2])
        if text then
            for _, e in ipairs(extract_entries(text)) do
                cache[#cache + 1] = e
            end
        end
    end
    return cache
end

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:lower():match("^%s*(.-)%s*$")

    if q == "" then
        kf.suggest.show({ {
            title = "书签搜索：输入关键词",
            sub = "如 b github、b 文档。支持 Chrome 与 Edge。",
        } }, { selected = 0, single_line = true })
        return
    end

    local all = load_all()
    if #all == 0 then
        kf.suggest.show({ {
            title = "没有读到书签",
            sub = "需要 paths 权限，且 Chrome/Edge 有过书签记录",
        } }, { selected = 0, single_line = true })
        return
    end

    -- 打分：名字前缀 > 名字包含 > URL 包含
    local hits = {}
    for _, e in ipairs(all) do
        local n = e.name:lower()
        local u = e.url:lower()
        local score = 0
        if n == q then score = 100
        elseif n:sub(1, #q) == q then score = 80
        elseif n:find(q, 1, true) then score = 60
        elseif u:find(q, 1, true) then score = 30
        end
        if score > 0 then
            hits[#hits + 1] = { score = score, name = e.name, url = e.url }
        end
    end

    if #hits == 0 then
        kf.suggest.show({ { title = "没找到书签：" .. q, sub = "共 " .. #all .. " 条书签" } },
            { selected = 0, single_line = true })
        return
    end

    table.sort(hits, function(a, b)
        if a.score ~= b.score then return a.score > b.score end
        return #a.name < #b.name
    end)

    local items = {}
    for i = 1, math.min(12, #hits) do
        items[i] = {
            title = hits[i].name,
            sub = hits[i].url,
            open = hits[i].url,
        }
    end
    kf.suggest.show(items, { selected = 0, single_line = false })
end)

kf.log("[bm] on_query 已注册")