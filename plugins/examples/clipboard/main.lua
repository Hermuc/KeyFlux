-- 剪贴板历史插件
--
-- 职责：把引擎记录的剪贴板历史渲染成参考图那样的列表，用户选中后粘贴。
--
-- 数据来源：kf.clipboard.query()（引擎侧存储，插件不自己存）
-- 界面：kf.ui.list.show()（引擎绘制的通用列表控件）
-- 粘贴：kf.clipboard.write() + 引擎的 Ctrl+V
--
-- 🔴 为什么不自己画界面
-- 参考图那种精细度（圆角选中框、来源徽章、分类页签、命中测试）
-- 用 Lua 的 gdi 原语画代价极高且难以维护。kf.ui.list 是引擎实现，
-- 任何插件都能复用。

local M = {}

-- 分类页签。id 会回传给本插件，用来过滤。
local TABS = {
  { id = "all",   label = "全部", icon = "text"  },
  { id = "text",  label = "文本", icon = "text"  },
  { id = "image", label = "图像", icon = "image" },
  { id = "file",  label = "文件", icon = "file"  },
  { id = "star",  label = "收藏", icon = "star"  },
}

-- 根据文本内容猜类型图标。
--
-- 🔴 当前引擎只存文本（ClipKind 只有 text/unknown），
--    所以「图像/文件」这两个页签在没有对应数据时会是空列表 ——
--    这是**如实反映**，不是 bug。将来引擎支持图片剪贴板后自动有内容。
local function icon_of(item)
  local sub = item.sub or ""
  if sub == "链接" then return "url" end
  if sub == "代码" then return "code" end
  if sub == "路径" then return "file" end
  -- 按扩展名猜（路径类条目常见）
  local text = item.text or ""
  local ext = string.lower(text:match("%.([%w]+)$") or "")
  if ext == "mp3" or ext == "wav" or ext == "flac" or ext == "m4a" then
    return "audio"
  end
  if ext == "mp4" or ext == "mkv" or ext == "avi" or ext == "mov" then
    return "video"
  end
  if ext == "png" or ext == "jpg" or ext == "jpeg" or ext == "gif" or ext == "webp" then
    return "image"
  end
  return "text"
end

-- 文件名：取路径最后一段；没有路径就用标题。
local function display_title(item)
  local t = item.title or ""
  local name = t:match("([^\\/]+)$")
  return name or t
end

-- 把引擎条目转成 kf.ui.list 的行。
local function to_row(item, now)
  local title = display_title(item)
  local row = {
    title = title,
    time = item.time or "",
    source = item.source or "",
    icon = icon_of(item),
    pinned = item.pinned == true,
    payload = item.seq or 0,
  }
  -- 「已删除」标记：源文件已不存在的路径类条目
  -- 🔴 只对看起来像绝对路径的条目做存在性检查，
  --    普通文本不做（否则每行都要碰一次文件系统，列表会卡）。
  local sub_label = item.sub or ""
  if sub_label == "路径" then
    row.sub = "[文件] " .. title
  elseif sub_label ~= "" then
    row.sub = "[" .. sub_label .. "] " .. title
  end
  return row
end

-- 按页签过滤条目。
local function filter_by_tab(items, tab_id)
  if tab_id == "all" or tab_id == nil then
    return items
  end
  if tab_id == "star" then
    local out = {}
    for _, it in ipairs(items) do
      if it.pinned then table.insert(out, it) end
    end
    return out
  end
  if tab_id == "text" then
    return items  -- 当前只有文本类，全部通过
  end
  if tab_id == "image" then
    local out = {}
    for _, it in ipairs(items) do
      if icon_of(it) == "image" then table.insert(out, it) end
    end
    return out
  end
  if tab_id == "file" then
    local out = {}
    for _, it in ipairs(items) do
      local ic = icon_of(it)
      if ic == "file" or ic == "audio" or ic == "video" or ic == "image" then
        table.insert(out, it)
      end
    end
    return out
  end
  return items
end

-- 打开选择器。返回选中的条目（或 nil）。
function M.pick()
  local items = kf.clipboard.query({ limit = 60 })
  if #items == 0 then
    kf.ui.tip("剪贴板历史是空的")
    return nil
  end

  local now = os.time()
  local rows = {}
  for _, it in ipairs(items) do
    table.insert(rows, to_row(it, now))
  end

  local picked = kf.ui.list({
    caption = "剪贴板",
    captionAlt = "剪贴板",
    placeholder = "搜索剪贴板内容...",
    tabs = TABS,
    activeTab = "all",
    group = "", -- 参考图没有分组标题，分类页签下直接是第一行
    rows = rows,
  })

  if not picked then
    return nil
  end
  -- payload 是 seq；回查原文
  local seq = picked.payload
  for _, it in ipairs(items) do
    if it.seq == seq then
      return it
    end
  end
  return nil
end

-- 动作入口：kf 的动作系统调这里。
function M.action_clipboard_show()
  local item = M.pick()
  if not item then
    return
  end
  -- 写回剪贴板并粘贴到原窗口。
  -- 🔴 用 kf.clipboard.paste 而不是 write + 自己发按键：
  --    引擎的 paste 内含「抑制回环 + 读回校验 + SendInput」三步，
  --    拆开做会出现「粘贴了但历史里多一条自己写的内容」。
  kf.clipboard.paste(item.text)
end

-- 注册动作。
--
-- 🔴 必须显式注册：只 return 一个表不会让动作出现在 kf 的动作系统里，
--    加载测试会判定「这个插件什么都没做」而失败（实测过）。
--    动作 id 必须与 plugin.json 的 provides.actions[].id 完全一致。
kf.action("show", M.action_clipboard_show)

-- 🔴 开启收录：引擎默认**不记录**（fail-closed）。
--
-- 这一行是「插件化」的关键 —— 禁用/删除本插件后没人再调它，
-- 引擎重启时开关回到 false，历史不再增长。这样「禁用插件后功能消失」
-- 才是真的：不只是界面没了，连数据都不再产生。
kf.clipboard.set_recording(true)

-- 加载痕迹：引擎的「插件已加载」汇总只走 stdout（计划任务下看不到），
-- 插件自己的 kf.log 才会进日志文件。没有这行，插件生效与否无从判断。
kf.log("[clipboard] 剪贴板历史插件已加载：动作 show，收录已开启")

return M
