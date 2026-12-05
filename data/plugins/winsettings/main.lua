-- Windows 设置搜索插件
--
-- 触发：`s 关键词`（前缀 `s` 由 Rust 侧 actionKeywords 路由剥离）。
--
-- # 实现方式
--
-- 用 **`ms-settings:` URI** —— 这是 Windows 10/11 官方支持的设置页深链，
-- `ShellExecuteW("ms-settings:display")` 直接打开「显示」设置页。
-- 不需要枚举任何系统数据，也没有权限要求。
--
-- # 为什么用静态表而不是动态枚举
--
-- Windows 没有提供「列出所有设置页」的公开 API。第三方做法要么是硬编码表
-- （Flow Launcher 的 WindowsSettings 插件就是这么做的），要么是爬 `ms-settings`
-- 的注册表映射 —— 后者版本间不稳定。静态表 + 关键词匹配是可靠的选择。

kf.log("[set] 系统设置插件已加载")

-- { 关键词(用于匹配), 显示名, ms-settings URI }
--
-- 关键词用**拼音/英文/中文**三种，覆盖不同输入习惯：
--   `s wifi`、`s wangluo`、`s 网络` 都能命中同一项。
local ITEMS = {
    { kw = "显示 display screen",        name = "显示",          uri = "ms-settings:display" },
    { kw = "夜间 night light",           name = "夜间模式",      uri = "ms-settings:nightlight" },
    { kw = "声音 sound audio",           name = "声音",          uri = "ms-settings:sound" },
    { kw = "通知 notification",          name = "通知",          uri = "ms-settings:notifications" },
    { kw = "电源 power battery",         name = "电源和电池",    uri = "ms-settings:powersleep" },
    { kw = "存储 storage",               name = "存储",          uri = "ms-settings:storagesense" },
    { kw = "wifi wlan wangluo 无线",     name = "WLAN",          uri = "ms-settings:network-wifi" },
    { kw = "网络 network",               name = "网络和 Internet", uri = "ms-settings:network" },
    { kw = "蓝牙 bluetooth",             name = "蓝牙",          uri = "ms-settings:bluetooth" },
    { kw = "打印机 printer",             name = "打印机和扫描仪", uri = "ms-settings:printers" },
    { kw = "应用 app apps",              name = "应用和功能",    uri = "ms-settings:appsfeatures" },
    { kw = "默认 default",               name = "默认应用",      uri = "ms-settings:defaultapps" },
    { kw = "启动 startup",               name = "启动应用",      uri = "ms-settings:startupapps" },
    { kw = "账户 account",               name = "账户",          uri = "ms-settings:yourinfo" },
    { kw = "时间 time date 日期",        name = "时间和语言",    uri = "ms-settings:dateandtime" },
    { kw = "语言 language",              name = "语言和区域",    uri = "ms-settings:regionlanguage" },
    { kw = "更新 update windows update", name = "Windows 更新",  uri = "ms-settings:windowsupdate" },
    { kw = "隐私 privacy",               name = "隐私和安全性",  uri = "ms-settings:privacy" },
    { kw = "安全 security defender",     name = "Windows 安全中心", uri = "ms-settings:windowsdefender" },
    { kw = "开发者 developer",           name = "开发者选项",    uri = "ms-settings:developers" },
    { kw = "远程 remote desktop",        name = "远程桌面",      uri = "ms-settings:remotedesktop" },
    { kw = "鼠标 mouse",                 name = "鼠标",          uri = "ms-settings:mousetouchpad" },
    { kw = "键盘 keyboard",              name = "键盘",          uri = "ms-settings:keyboard" },
    { kw = "字体 font",                  name = "字体",          uri = "ms-settings:fonts" },
    { kw = "关于 about",                 name = "关于本机",      uri = "ms-settings:about" },
}

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:lower():match("^%s*(.-)%s*$")

    if q == "" then
        -- 只打 `s`：列出全部（最多 12 条）
        local items = {}
        for i = 1, math.min(12, #ITEMS) do
            items[i] = {
                title = ITEMS[i].name,
                sub = ITEMS[i].uri,
                open = ITEMS[i].uri,
            }
        end
        kf.suggest.show(items, { selected = 0, single_line = true })
        return
    end

    -- 匹配：关键词串里包含 q，或显示名包含 q
    local hits = {}
    for _, it in ipairs(ITEMS) do
        local kw = it.kw:lower()
        local nm = it.name:lower()
        local score = 0
        -- 单词级精确匹配权重最高（`wifi` 直接命中 wifi 项）
        for w in kw:gmatch("%S+") do
            if w == q then score = 100; break end
            if w:sub(1, #q) == q then score = math.max(score, 70) end
        end
        if score == 0 and nm:find(q, 1, true) then score = 60 end
        if score == 0 and kw:find(q, 1, true) then score = 30 end
        if score > 0 then
            hits[#hits + 1] = { score = score, name = it.name, uri = it.uri }
        end
    end

    if #hits == 0 then
        kf.suggest.show({ {
            title = "没找到设置项：" .. q,
            sub = "试试 显示 / 电源 / wifi / 更新",
        } }, { selected = 0, single_line = true })
        return
    end

    table.sort(hits, function(a, b)
        if a.score ~= b.score then return a.score > b.score end
        return #a.name < #b.name
    end)

    local items = {}
    for i = 1, math.min(10, #hits) do
        items[i] = {
            title = hits[i].name,
            sub = hits[i].uri,
            open = hits[i].uri,
        }
    end
    kf.suggest.show(items, { selected = 0, single_line = true })
end)

kf.log("[set] on_query 已注册")