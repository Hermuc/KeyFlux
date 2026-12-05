-- 网页搜索插件
--
-- 触发：命令框输入 `g 关键词`（前缀 `g` 由 Rust 侧 actionKeywords 路由剥离）。
-- 回车用浏览器打开搜索结果页 —— 靠 item 的 `open` 字段，
-- 见 kf-engine/src/esearchcmd.rs 的 esearch_open_selected。

kf.log("[web] 网页搜索插件已加载")

-- 各引擎的查询 URL 模板。%s 会被替换成 URL 编码后的关键词。
--
-- 🔴 都用 https：明文 http 会被现代浏览器标「不安全」，且部分引擎强制跳转。
local ENGINES = {
    bing = { name = "Bing", url = "https://www.bing.com/search?q=%s" },
    google = { name = "Google", url = "https://www.google.com/search?q=%s" },
    baidu = { name = "百度", url = "https://www.baidu.com/s?wd=%s" },
    duckduckgo = { name = "DuckDuckGo", url = "https://duckduckgo.com/?q=%s" },
}

--- 严格 RFC 3986 的 URL 编码。
---
--- 只保留 `A-Za-z0-9-_.~`，其余按 UTF-8 字节 %XX。
--- 🔴 不能用 `string.format("%%%02X", byte)` 处理多字节字符：
---    中文一个字符是 3 个 UTF-8 字节，逐字节编码才是对的 ——
---    直接对字符编码会产出 `%4F60` 这种超出单字节的错误值。
local function url_encode(s)
    return (s:gsub("[^A-Za-z0-9%-_%.~]", function(c)
        local bytes = {}
        for i = 1, #c do
            bytes[#bytes + 1] = string.format("%%%02X", string.byte(c, i))
        end
        return table.concat(bytes)
    end))
end

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    text = text:match("^%s*(.-)%s*$")  -- trim

    -- 只打了 `g`：提示用法。
    if text == "" then
        kf.suggest.show({ {
            title = "网页搜索：输入关键词",
            sub = "如 g rust 教程",
        } }, { selected = 0, single_line = true })
        return
    end

    -- 读引擎设置；未知值回落 bing（不让一个坏配置把插件变成死插件）。
    local key = "bing"
    local ok_cfg, cfg = pcall(function() return kf.config.get("engine") end)
    if ok_cfg and type(cfg) == "string" and ENGINES[cfg] then
        key = cfg
    end
    local eng = ENGINES[key]

    local url = string.format(eng.url, url_encode(text))
    kf.suggest.show({ {
        title = string.format("用 %s 搜索「%s」", eng.name, text),
        sub = "回车在浏览器打开",
        -- `open` 不上屏，引擎在回车时用 ShellExecute 打开它。
        open = url,
    } }, { selected = 0, single_line = true })
end)

kf.log("[web] on_query 已注册")