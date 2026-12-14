-- 剪贴板收录规则（策略层插件）
--
-- # 这个插件做什么 / 不做什么
--
-- 做：决定「这条剪贴板内容要不要入库」「归到哪个分组」。
-- 不做：监听剪贴板、存储历史、画窗口 —— 那些留在引擎。
--
-- 为什么这样分：Lua 侧没有剪贴板变化通知，也没有自绘卡片窗
-- （见 docs/CLIPBOARD-PLUGINIZATION-ANALYSIS.md）。但「要不要记」是纯决策，
-- 无状态、无时序要求、失败可降级 —— 正适合放 Lua。
--
-- # 回调契约
--
--   kf.clipboard.on_policy(function(text, source) ... end)
--
--   text   : string      剪贴板文本（已经过引擎的长度/敏感检测）
--   source : string|nil  来源应用的可执行文件名，如 "Code.exe"
--
-- 返回值（宽松解析，写错不会拖死引擎）：
--   nil / true               接受，用默认分组
--   false                    拒绝入库
--   "分组名"                 接受，归到该分组
--   { accept = false, reason = "..." }   拒绝并记录理由
--   { group = "分组名" }     接受并归到该分组
--
-- # 多个插件同时注册时
--
-- 任一插件返回拒绝 → 整条拒绝（保守：宁可少记）。
-- 分组取第一个给出分组的插件。

--- 把设置里的逗号分隔文本切成列表（去空白、去空项）。
--
-- 为什么不用 stringList 类型：KeyFlux 的插件设置只支持
-- char / text / number / file / bool 五种（config-ui-reactor SETTING_TYPES），
-- 没有列表类型。用 text + 逗号分隔是当前唯一可用的表达。
local function split_list(raw)
    local out = {}
    if type(raw) ~= "string" or raw == "" then return out end
    for item in raw:gmatch("[^,]+") do
        local trimmed = item:match("^%s*(.-)%s*$")
        if trimmed ~= "" then
            table.insert(out, trimmed)
        end
    end
    return out
end

--- 列表是否包含（大小写不敏感，用于应用名比较）。
local function contains_ci(list, value)
    if not value then return false end
    local lower = value:lower()
    for _, item in ipairs(list) do
        if item:lower() == lower then return true end
    end
    return false
end

--- 内容是否以任一前缀开头（大小写敏感，前缀通常是标记）。
local function starts_with_any(list, text)
    for _, prefix in ipairs(list) do
        if prefix ~= "" and text:sub(1, #prefix) == prefix then
            return true
        end
    end
    return false
end

kf.clipboard.on_policy(function(text, source)
    -- 1) 来源应用黑名单（密码管理器等）
    local apps = split_list(kf.config.get("excludeApps"))
    if contains_ci(apps, source) then
        return { accept = false, reason = "来源应用在排除列表：" .. tostring(source) }
    end

    -- 2) 内容前缀黑名单
    local patterns = split_list(kf.config.get("excludePatterns"))
    if starts_with_any(patterns, text) then
        return { accept = false, reason = "内容匹配排除前缀" }
    end

    -- 3) 可选：按来源应用分组
    --
    -- 🔴 必须比字面 "true"，不能写 `== true`：
    --    settings 在磁盘/引擎里都是**字符串**（plugin.json 的 default 也是
    --    "true"/"false" 字符串，见 quick_switch 的同款注释）。
    --    写 `== true` 时布尔开关永远不生效（字符串 ≠ 布尔，恒 false），
    --    而且不会报错，属于静默失效。
    if kf.config.get("groupByApp") == "true" and source and source ~= "" then
        return { group = source }
    end

    return true
end)

kf.log("剪贴板收录规则插件已加载")
