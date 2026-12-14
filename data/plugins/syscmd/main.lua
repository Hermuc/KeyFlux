-- 系统命令插件
--
-- 触发：命令框输入 `> 短名`（前缀 `>` 由 Rust 侧 actionKeywords 路由剥离）。
-- 回车用 ShellExecute 打开对应程序 —— 靠 item 的 `open` 字段，
-- 见 kf-engine/src/esearchcmd.rs 的 esearch_open_selected。
--
-- 🔴 为什么是**白名单**而不是「执行任意命令」：
--    任意命令等于把键盘变成 shell。一旦会话被误触（CapsLock 后手滑按到 >），
--    一条 `> del /s /q D:\` 就能删掉整个盘。
--    白名单让「误触」最坏只是打开一个程序 —— 用户关掉即可。

kf.log("[sys] 系统命令插件已加载")

-- 短名 → { 显示名, 目标 }。目标交给 ShellExecuteW（exe 名走 PATH）。
local CMDS = {
    { key = "cmd",      name = "命令提示符",   target = "cmd.exe" },
    { key = "ps",       name = "PowerShell",   target = "powershell.exe" },
    { key = "pwsh",     name = "PowerShell 7", target = "pwsh.exe" },
    { key = "calc",     name = "计算器",       target = "calc.exe" },
    { key = "notepad",  name = "记事本",       target = "notepad.exe" },
    { key = "task",     name = "任务管理器",   target = "taskmgr.exe" },
    { key = "ctrl",     name = "控制面板",     target = "control.exe" },
    { key = "reg",      name = "注册表编辑器", target = "regedit.exe" },
    { key = "explorer", name = "文件资源管理器", target = "explorer.exe" },
    { key = "mstsc",    name = "远程桌面",     target = "mstsc.exe" },
    { key = "devmgmt",  name = "设备管理器",   target = "devmgmt.msc" },
    { key = "diskmgmt", name = "磁盘管理",     target = "diskmgmt.msc" },
    { key = "services", name = "服务",         target = "services.msc" },
    { key = "eventvwr", name = "事件查看器",   target = "eventvwr.msc" },
    { key = "snipping", name = "截图工具",     target = "snippingtool.exe" },
    { key = "mspaint",  name = "画图",         target = "mspaint.exe" },
    { key = "charmap",  name = "字符映射表",   target = "charmap.exe" },
    { key = "osk",      name = "屏幕键盘",     target = "osk.exe" },
}

kf.suggest.on_query(function(text)
    if text == nil then text = "" end
    local q = text:lower():match("^%s*(.-)%s*$")

    -- 只打了 `>`：列出全部（上限 10 条，避免刷屏）。
    if q == "" then
        local items = {}
        for i, c in ipairs(CMDS) do
            if i > 10 then break end
            items[#items + 1] = {
                title = string.format("%-8s %s", c.key, c.name),
                sub = c.target,
                open = c.target,
            }
        end
        kf.suggest.show(items, { selected = 0, single_line = true })
        return
    end

    -- 有内容：前缀匹配 + 名称包含，最多 8 条。
    local items = {}
    for _, c in ipairs(CMDS) do
        if #items >= 8 then break end
        local hit = c.key:sub(1, #q) == q or c.name:lower():find(q, 1, true) ~= nil
        if hit then
            items[#items + 1] = {
                title = string.format("%-8s %s", c.key, c.name),
                sub = c.target,
                open = c.target,
            }
        end
    end

    if #items == 0 then
        kf.suggest.show({ {
            title = "没有匹配的系统命令：" .. q,
            sub = "试试 >cmd / >task / >ctrl",
        } }, { selected = 0, single_line = true })
        return
    end
    kf.suggest.show(items, { selected = 0, single_line = true })
end)

kf.log("[sys] on_query 已注册")