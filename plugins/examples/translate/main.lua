-- 划词翻译插件
--
-- 链路：热键/选中动作 → 取词 → OpenAI 兼容接口 → 面板显示译文
--
-- 只翻「非中文」：中文直接跳过（用户要求：中文不弹窗）。
-- 判定见下方 needs_translation。

kf.log("[tr] 划词翻译插件已加载")

-- ── 语言判定 ────────────────────────────────────────────
-- 只做「有没有汉字」这一个判断，不猜语种。
-- 汉字范围用 Unicode 区间：CJK 统一表意文字 + 扩展 A。
local function has_chinese(s)
    for _, c in utf8.codes(s) do
        if (c >= 0x4E00 and c <= 0x9FFF) or (c >= 0x3400 and c <= 0x4DBF) then
            return true
        end
    end
    return false
end

local function needs_translation(s)
    if s == nil or s == "" then return false end
    -- 🔴 旧写法 `not s:match("%a") and not s:match("[%z\1-\127]")` 有两个问题：
    --    ① [%z\1-\127] 覆盖全部 ASCII，所以「有任何 ASCII 字符」就通过 ——
    --       纯符号 "!!!" 也会被送去翻译（浪费一次请求）。
    --    ② 纯 emoji / 希腊文 / 俄文 这类**没有 ASCII 也没有汉字**的文本
    --       会被误判为「不用翻」而静默跳过。
    -- 改成：只跳过「确实没有可译内容」的情况。
    --   有字母（任意语种）→ 译
    --   有汉字 → 不译（用户要求：中文不弹窗）
    --   其余（纯数字、纯符号、纯空白）→ 不译
    if has_chinese(s) then return false end
    -- 有没有「字母或非 ASCII 可打印字符」？
    for _, cp in utf8.codes(s) do
        -- ASCII 字母
        if (cp >= 0x41 and cp <= 0x5A) or (cp >= 0x61 and cp <= 0x7A) then
            return true
        end
        -- 非 ASCII 且不是控制字符/空白（希腊文、西里尔文、emoji 等）
        if cp > 0x7F and cp ~= 0xA0 and not (cp >= 0x2000 and cp <= 0x200F) then
            return true
        end
    end
    return false
end

-- ── JSON 转义（只做字符串部分）────────────────────────
local function json_escape(s)
    -- 顺序要紧：先转义反斜杠，否则后面插入的 \\ 会被再转一次。
    s = s:gsub('\\', '\\\\')
    s = s:gsub('"', '\\"')
    s = s:gsub('\n', '\\n')
    s = s:gsub('\r', '\\r')
    s = s:gsub('\t', '\\t')
    -- 🔴 其余控制字符（\b \f 以及 0x00-0x1F）不转义会产出**非法 JSON**，
    --    服务端直接 400。选中文本里混进这些字符完全可能（从终端复制的输出）。
    s = s:gsub('[%z\1-\8\11\12\14-\31]', function(ch)
        return string.format('\\u%04x', string.byte(ch))
    end)
    return s
end

-- ── 从响应里取 content ────────────────────────────────
-- 不引入 JSON 库（沙箱里没有）；OpenAI 兼容响应的
-- choices[0].message.content 是一个 JSON 字符串值，
-- 用「找 \"content\" 后的第一个字符串」足够稳。
--
-- 🔴 必须处理 UTF-16 代理对（\uD83D\uDE00 = 😀）：
--    JSON 里 U+10000 以上一律编码成两个 \uXXXX。
--    Lua 的 utf8.char(0xD83D) 会**直接抛错**（value out of range，
--    代理区不是合法 Unicode 标量），整个译文会因此丢失。
--    实测：原文含 emoji 时译文全空。
local function extract_content(resp)
    if resp == nil then return nil, "响应为空" end

    -- 🔴 只认 `"content"`，不能匹配到 `"reasoning_content"`。
    --
    -- 推理型模型（magpie 网关转发的所有模型都是）会在 message 里同时给
    -- `reasoning_content`（思维链）和 `content`（最终答案）。
    -- `"reasoning_content":"...` 的结尾引号后面跟着冒号，而我们要找的是
    -- `"content":"`，两者不冲突 —— 但**字段顺序不保证**，且一旦模型
    -- 只给 reasoning 不给 content，就会把思维链当译文显示给用户。
    --
    -- 这里显式排除 reasoning_content 这个 key。
    local NEEDLE = '"content"%s*:%s*"'
    local PREFIX = '"reasoning_'   -- 11 字节
    local i = resp:find(NEEDLE)
    while i do
        -- 命中位置往前 11 字节若是 "reasoning_，说明落在 reasoning_content 上，跳过
        local before = resp:sub(math.max(1, i - #PREFIX), i - 1)
        if before == PREFIX then
            i = resp:find(NEEDLE, i + 1)
        else
            break
        end
    end

    if not i then
        -- content 可能是 null（模型没给最终答案，只有思维链）
        if resp:find('"content"%s*:%s*null') then
            return nil, "模型只返回了思维链，没有给出译文（content 为 null）"
        end
        -- 有些服务端把错误放在 message 里
        local e = resp:match('"message"%s*:%s*"([^"]*)"')
        if e then return nil, e end
        return nil, "响应里没有 content 字段"
    end
    local j = i + #resp:sub(i):match('^"content"%s*:%s*"') - 1
    local out = {}
    local k = j + 1
    while k <= #resp do
        local ch = resp:sub(k, k)
        if ch == '\\' then
            local nx = resp:sub(k + 1, k + 1)
            if nx == 'n' then table.insert(out, "\n")
            elseif nx == 't' then table.insert(out, "\t")
            elseif nx == 'r' then table.insert(out, "\r")
            elseif nx == '"' then table.insert(out, '"')
            elseif nx == '\\' then table.insert(out, '\\')
            elseif nx == 'u' then
                local hex = resp:sub(k + 2, k + 5)
                local code = tonumber(hex, 16)
                if code then
                    if code >= 0xD800 and code <= 0xDBFF then
                        -- 高位代理：必须紧跟 \uDC00-\uDFFF 低位代理，
                        -- 合并成 (hi-0xD800)*0x400 + (lo-0xDC00) + 0x10000
                        local hex2 = resp:sub(k + 8, k + 11)
                        local lo = tonumber(hex2, 16)
                        if lo and lo >= 0xDC00 and lo <= 0xDFFF then
                            local cp = (code - 0xD800) * 0x400 + (lo - 0xDC00) + 0x10000
                            table.insert(out, utf8.char(cp))
                            k = k + 10   -- 吃掉两组 \uXXXX
                        else
                            -- 孤立高位代理：无法表示，跳过（不抛错）
                            k = k + 4
                        end
                    elseif code >= 0xDC00 and code <= 0xDFFF then
                        -- 孤立低位代理：同上，跳过
                        k = k + 4
                    elseif code < 0x80 then
                        table.insert(out, string.char(code))
                        k = k + 4
                    else
                        table.insert(out, utf8.char(code))
                        k = k + 4
                    end
                else
                    k = k + 4
                end
            else table.insert(out, nx) end
            k = k + 2
        elseif ch == '"' then
            break
        else
            table.insert(out, ch)
            k = k + 1
        end
    end
    return table.concat(out)
end

-- ── 主流程 ────────────────────────────────────────────
--
-- win_id：重译时传入**已有窗口**的编号，译文回填到那个窗口（下方就地更新）；
--         首次翻译为 nil，开新窗口并注册重译回调。
local function translate(text, win_id)
    local cfg = {
        baseUrl = kf.config.get("baseUrl") or "https://api.deepseek.com/chat/completions",
        apiKey  = kf.config.get("apiKey") or "",
        model   = kf.config.get("model") or "deepseek-chat",
        target  = kf.config.get("targetLang") or "简体中文",
    }
    -- 窗口右上角显示的来源标签
    cfg.provider_label = cfg.model ~= "" and cfg.model or "插件"

    -- 🔴 target 之前读了却没用 —— 用户在设置里改目标语言完全无效。
    local sys = "你是翻译引擎。把用户给的内容翻译成" .. cfg.target
        .. "。只输出译文，不要解释、不要引号、不要原文。"
    local body = string.format(
        '{"model":"%s","messages":[{"role":"system","content":"%s"},{"role":"user","content":"%s"}],"temperature":0.2}',
        json_escape(cfg.model), json_escape(sys), json_escape(text)
    )

    local headers = { ["Content-Type"] = "application/json" }
    if cfg.apiKey ~= "" then
        headers["Authorization"] = "Bearer " .. cfg.apiKey
    end

    local ok = kf.http.request_async({
        url = cfg.baseUrl,
        method = "POST",
        body = body,
        headers = headers,
        timeout = 15000,
    }, function(resp, err)
        if err then
            kf.log("[tr] 翻译失败: " .. tostring(err))
            if win_id then
                kf.ui.translate_update(win_id, nil, tostring(err))
            else
                kf.ui.panel({ title = "翻译失败", body = tostring(err) })
            end
            return
        end
        local content, perr = extract_content(resp)
        if not content then
            kf.log("[tr] 解析失败: " .. tostring(perr))
            if win_id then
                kf.ui.translate_update(win_id, nil, tostring(perr or "未知错误"))
            else
                kf.ui.panel({
                    title = "翻译失败",
                    body = (perr or "未知错误") .. "\n\n原始响应：\n" .. tostring(resp),
                })
            end
            return
        end
        kf.log("[tr] 翻译成功 len=" .. #content)
        if win_id then
            -- 重译：译文回填到**原窗口**，下方就地更新（不新开窗口）
            kf.ui.translate_update(win_id, content)
            return
        end
        -- 🔴 用 T60/T61 的 Pot 风格专用翻译窗，不用朴素 kf.ui.panel。
        --    专用窗自带浅/深主题、复制、滚动、月亮/太阳切换。
        -- 第 4 参：当前目标语言 —— 显示在窗口语言栏，点它可切换并写回设置
        -- 第 5 参：重译回调 —— 用户在原文框改完按回车时，引擎在主循环里调它。
        --
        -- 🔴 `local id` 必须**先声明再赋值**：闭包捕获的是 upvalue，
        --    写成 `local id = kf.ui.translate(...)` 时，闭包里的 id 指向的是
        --    外层作用域（nil），回车重译会拿不到窗口编号。
        local id
        id = kf.ui.translate(text, content, cfg.provider_label, cfg.target, {
            retranslate = function(new_text)
                translate(new_text, id)
            end,
        })
    end)

    if not ok then
        kf.log("[tr] http 入队失败（地址不在白名单 / 未申请 network 权限 / 队列满）")
        local msg = "请求被拒绝。请检查：\n"
            .. "1. 插件清单的 httpHosts 是否包含 " .. cfg.baseUrl .. " 的域名\n"
            .. "2. permissions 是否包含 network\n"
            .. "3. 是否连续触发太多次（队列上限 2）"
        if win_id then
            -- 重译失败要回到原窗口，否则那里永远停在「翻译中…」
            kf.ui.translate_update(win_id, nil, msg)
        else
            kf.ui.panel({ title = "翻译未发起", body = msg })
        end
    end
end

kf.action("translate", function()
    -- 🔴 优先用「选中动作」已经取到的文本。
    --
    -- 选中动作的链路是：引擎取词 → execute → plugin:translate:translate。
    -- 也就是说触发本 action 时，引擎**已经取过词了**。
    -- 这时再调 capture_async 会失败：
    --   1. 本 action 跑在主循环线程，而 capture 的入队用 try_lock —— 容易失败；
    --   2. 选区可能已经被第一次取词用掉。
    -- 实测症状：日志刷「[tr] 取词入队失败」，按 RShift 毫无反应。
    --
    -- take 语义（读后清空）保证：独立触发（命令框等）时这里是 nil，
    -- 会走下面的 capture_async 分支，不会拿到上一次的陈旧文本。
    local pre = kf.selection.take_action_text()
    if pre and pre ~= "" then
        if not needs_translation(pre) then
            kf.log("[tr] 跳过：已是中文或无可译内容")
            return
        end
        translate(pre)
        return
    end

    local ok = kf.selection.capture_async(function(text, err)
        if err then
            kf.log("[tr] 取词失败: " .. tostring(err))
            return
        end
        if not needs_translation(text) then
            kf.log("[tr] 跳过：已是中文或无可译内容")
            return
        end
        translate(text)
    end)
    if not ok then
        kf.log("[tr] 取词入队失败")
    end
end)

kf.log("[tr] 已注册动作 translate")
