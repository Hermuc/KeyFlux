--[[
KeyFlux 单文件插件最小示例。

安装：把本文件复制到 <部署树>\data\plugins\hello.lua
      （例如 D:\PortableApps\KeyFlux-compiled\data\plugins\hello.lua）。
      引擎会在 2 秒内自动发现并加载，不需要 plugin.json，也不需要重启。

能力边界：单文件插件自动获得基础能力（action / log / ui / suggest / config），
          不能使用 selection / clipboard / window / run / send / http 等危险能力。
          需要这些能力时，请改为目录插件并在 plugin.json 里声明 permissions。
]]

kf.log("hello 插件已加载")

-- 命名动作：可通过 plugin:hello:hello 绑定到热键（配置里的 actionId）。
-- 注意：单文件插件没有 provides.actions，动作不会出现在面板的动作下拉里；
--       需要下拉可选时，请用目录插件 + plugin.json 的 provides 声明。
kf.action("hello", function()
  kf.ui.tip("Hello from KeyFlux")
end)
