-- 单位换算插件
--
-- 触发：`u <数值> <源单位> <目标单位>`（前缀 `u` 由 Rust 侧 actionKeywords 路由剥离）。
-- 例：`10 km mi`、`100 c f`、`5 kg lb`、`1024 mb gb`。
--
-- 设计：**每个类别一个基准单位 + 各单位的换算系数**。
-- 这样加一个新单位只需在表里加一行，不用写 N×N 的转换对。
-- 温度是唯一的例外 —— 它是**仿射**关系（有偏移），不是纯比例。

kf.log("[unit] 单位换算插件已加载")

-- 每类：base 是基准单位；units 是 单位名 → 相对基准的系数。
--
-- 🔴 系数的精度来源：全部用**国际定义值**，不用近似。
--    例：1 in = 0.0254 m（定义值，不是 2.54cm 的近似）；
--        1 lb = 0.45359237 kg（国际磅定义，2019 SI 重定义后仍精确）。
--    用近似值会让「英寸转厘米」算出 2.5400001 这类脏数字。
local CATS = {
    length = {
        base = "m",
        units = {
            mm = 0.001, cm = 0.01, dm = 0.1, m = 1, km = 1000,
            ["in"] = 0.0254, ft = 0.3048, yd = 0.9144, mi = 1609.344,
            nmi = 1852,
        },
    },
    mass = {
        base = "kg",
        units = {
            mg = 0.000001, g = 0.001, kg = 1, t = 1000,
            oz = 0.028349523125, lb = 0.45359237,
        },
    },
    data = {
        base = "b",   -- 字节
        units = {
            b = 1, kb = 1024, mb = 1024^2, gb = 1024^3, tb = 1024^4,
        },
    },
    time = {
        base = "s",
        units = {
            ms = 0.001, s = 1, min = 60, h = 3600, d = 86400, wk = 604800,
        },
    },
    speed = {
        base = "mps",
        units = {
            mps = 1, kmh = 1 / 3.6, mph = 0.44704, kn = 0.514444,
        },
    },
}

-- 温度：仿射。存「转成摄氏」和「从摄氏转出」两个函数。
local TEMP = {
    c = { to_c = function(v) return v end,          from_c = function(v) return v end,          label = "°C" },
    f = { to_c = function(v) return (v - 32) * 5 / 9 end, from_c = function(v) return v * 9 / 5 + 32 end, label = "°F" },
    k = { to_c = function(v) return v - 273.15 end, from_c = function(v) return v + 273.15 end, label = "K" },
}

-- 常见别名 → 规范名。用户不会记得我们用的是 kg 还是 kilogram。
local ALIAS = {
    ["米"] = "m", ["千米"] = "km", ["公里"] = "km", ["厘米"] = "cm", ["毫米"] = "mm",
    ["英寸"] = "in", ["英尺"] = "ft", ["码"] = "yd", ["英里"] = "mi",
    ["克"] = "g", ["千克"] = "kg", ["公斤"] = "kg", ["吨"] = "t", ["磅"] = "lb", ["盎司"] = "oz",
    ["字节"] = "b", ["秒"] = "s", ["分钟"] = "min", ["小时"] = "h", ["天"] = "d",
    ["摄氏度"] = "c", ["华氏度"] = "f", ["开尔文"] = "k",
    celsius = "c", fahrenheit = "f", kelvin = "k",
    meter = "m", metre = "m", meters = "m", kilometer = "km", kilometers = "km",
    kilogram = "kg", kilograms = "kg", gram = "g", grams = "g", pound = "lb", pounds = "lb",
    byte = "b", bytes = "b", second = "s", seconds = "s", minute = "min", hour = "h",
}

local function canon(u)
    u = u:lower()
    return ALIAS[u] or u
end

-- 数字格式化：整数不带小数点，其余最多 6 位有效数字并去尾零。
local function fmt(v)
    if v ~= v then return "NaN" end
    if v == math.huge then return "∞" end
    if v == -math.huge then return "-∞" end
    if v == math.floor(v) and math.abs(v) < 1e15 then
        return string.format("%d", v)
    end
    local s = string.format("%.6g", v)
    return s
end

--- 找某个单位属于哪个类别。
local function find_cat(u)
    for name, cat in pairs(CATS) do
        if cat.units[u] then return name, cat end
    end
    return nil, nil
end

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:match("^%s*(.-)%s*$")

    if q == "" then
        kf.suggest.show({ {
            title = "单位换算：输入 数值 源单位 目标单位",
            sub = "如 10 km mi、100 c f、5 kg lb、1024 mb gb",
        } }, { selected = 0, single_line = true })
        return
    end

    -- 解析：数值 单位 单位（允许 "10km mi" 这种紧贴写法）
    -- 🔴 单位部分必须是 `[^%s]+` 而不是 `[%a°]+`：
    --
    -- 2026-12-05 自查发现：原来是 `[%a°]+`（只匹配 ASCII 字母和度符号），
    -- 而下面 ALIAS 表里 22 条**中文别名**（米/公里/千克/磅…）永远匹配不到 ——
    -- 全是死代码，用户输入 `u 10 公里 英里` 只会看到「格式错误」。
    --
    -- `[^%s]+` 把「非空白字符」都当单位名，中文自然可用；
    -- 不认识的单位仍由后面的 find_cat 报错，不会误接受。
    local num_s, from_s, to_s = q:match("^([%-%d%.]+)%s*([^%s]+)%s+([^%s]+)$")
    if not num_s then
        kf.suggest.show({ {
            title = "格式：u 数值 源单位 目标单位",
            sub = "例：u 10 km mi（你输入了：" .. q .. "）",
        } }, { selected = 0, single_line = true })
        return
    end

    local v = tonumber(num_s)
    if not v then
        kf.suggest.show({ { title = "不是一个数字：" .. num_s, sub = "例：u 10 km mi" } },
            { selected = 0, single_line = true })
        return
    end

    local from, to = canon(from_s), canon(to_s)

    -- 温度：单独分支（仿射）
    if TEMP[from] and TEMP[to] then
        local c = TEMP[from].to_c(v)
        local out = TEMP[to].from_c(c)
        kf.suggest.show({ {
            title = string.format("%s%s = %s%s", fmt(v), TEMP[from].label, fmt(out), TEMP[to].label),
            sub = "回车复制结果",
            copy = fmt(out),
        } }, { selected = 0, single_line = true })
        return
    end

    -- 比例类：必须同类
    local nf, cf = find_cat(from)
    local nt, ct = find_cat(to)
    if not nf then
        kf.suggest.show({ { title = "不认识的单位：" .. from_s, sub = "试试 km / mi / kg / lb / c / f / mb / gb" } },
            { selected = 0, single_line = true })
        return
    end
    if not nt then
        kf.suggest.show({ { title = "不认识的单位：" .. to_s, sub = "试试 km / mi / kg / lb / c / f / mb / gb" } },
            { selected = 0, single_line = true })
        return
    end
    if nf ~= nt then
        kf.suggest.show({ {
            title = "不能跨类别换算：" .. from .. " 属于 " .. nf .. "，" .. to .. " 属于 " .. nt,
            sub = "长度/重量/数据/时间/速度 各自独立",
        } }, { selected = 0, single_line = true })
        return
    end

    local out = v * cf.units[from] / cf.units[to]
    kf.suggest.show({ {
        title = string.format("%s %s = %s %s", fmt(v), from_s, fmt(out), to_s),
        sub = "回车复制结果",
        copy = fmt(out),
    } }, { selected = 0, single_line = true })
end)

kf.log("[unit] on_query 已注册")