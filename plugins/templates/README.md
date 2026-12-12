# KeyFlux 插件模板

## 两种插件形态

| | 单文件插件 | 目录插件 |
|---|---|---|
| 位置 | `<部署树>/data/plugins/hello.lua` | `<部署树>/data/plugins/hello/plugin.json` + `main.lua` |
| 清单 | 无（文件名即 id） | `plugin.json` |
| 权限 | 基础能力：`action` / `log` / `ui` / `suggest` / `config` | 可声明 `permissions` / `httpHosts` |
| 适合 | 随手写的小工具 | 需要取词、按键、窗口、网络等能力 |

单文件插件 id 规则：`^[a-z][a-z0-9_]{0,31}$`（小写字母开头，仅小写字母/数字/下划线）。

## 快速开始

1. 复制 `hello.lua` 到部署树的 `data/plugins/` 下。
2. 看引擎日志出现 `[lua] hello 插件已加载`；2 秒内热重载生效。
3. 在动作绑定里使用 `plugin:hello:hello`，或把插件改成目录形态以声明 `provides.actions`。

## 类型提示（可选）

把 `tools/lua-stubs/kf.d.lua` 复制到插件目录，或在插件的 `.luarc.json` 里写 KeyFlux 源码中 `tools/lua-stubs` 的绝对路径：

```json
{
  "workspace.library": ["D:/Repos/KeyFlux-source/tools/lua-stubs"]
}
```

这样编辑器能补全 `kf.*` 的全部 API。
