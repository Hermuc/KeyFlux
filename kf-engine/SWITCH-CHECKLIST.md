# KeyFlux Rust 引擎切换验证清单

> 切换前请完整读一遍。出问题按最后一节回滚。

## 零、切换前记录基线（重要）

切换前先记录当前状态，出问题才能对比。在 PowerShell 里跑：

```powershell
# 1. 当前进程
Get-Process KeyFlux,KeyFlux-CommandInput -ErrorAction SilentlyContinue |
  Select-Object Id,ProcessName,StartTime

# 2. 计划任务配置（切回来时要用）
Get-ScheduledTask -TaskName KeyFlux |
  Select-Object TaskName,State,@{n='Action';e={$_.Actions.Execute}},
                @{n='RunLevel';e={$_.Principal.RunLevel}}

# 3. 引擎错误日志（记录当前行数，切换后对比有无新增）
(Get-Content 'D:\PortableApps\KeyFlux-compiled\logs\engine_error.log' -ErrorAction SilentlyContinue).Count
```

把输出记下来。

## 一、切换

双击 `D:\Repos\KeyFlux-source\kf-engine\switch-to-rust.cmd`

会弹 UAC，同意后自动完成：停 KeyFlux → 改计划任务指向 kf-engine → 启动。

## 二、逐项验证（按顺序，每项都要过）

### 2.1 进程起来了

```powershell
Get-Process kf-engine -ErrorAction SilentlyContinue | Select-Object Id,ProcessName
```

**期望**：看到 kf-engine 进程。**失败**：见第四节。

### 2.2 日志无错误

```powershell
Get-Content 'D:\PortableApps\KeyFlux-compiled\logs\engine_error.log' -Tail 20
```

**期望**：无新增的 `✗` 行。**失败**：把 `✗` 行内容记下来。

### 2.3 缩写命令表加载完整

引擎启动输出应包含：

```
缩写命令: 43 条
```

**这是关键数字**。少于 43 说明配置解析有问题。

### 2.4 CapsLock 引导键

按住 CapsLock 不放，然后：

| 按 | 期望行为 | 依据 |
|---|---|---|
| `c` `w` | 打开「标签页」类动作 | Command:cw |
| `d` `l` | 打开下载文件夹 | Command:dl |
| `x` | 关闭当前窗口 | SmartClose |
| `t` | 绑定当前窗口（短按）| BindWindow |

**如果按了没反应**，说明钩子没接管。**如果按键直接漏到前台程序**（比如在记事本里打出了 `cw`），说明拦截没生效。

### 2.5 命令框弹出

按住 CapsLock 后敲 `c`，命令框应该弹出并显示候选列表。

**这是最可能失败的一项**。原因：命令框以管理员权限运行，引擎若降级会被 UIPI 挡住。

**失败表现**：日志出现 `✗ 打开命令框失败: 拒绝访问`。

**如果失败**：缩写匹配和执行仍然工作，只是看不到候选。可以接受，但要记录。

### 2.6 鼠标长按加速

按住 CapsLock + 方向键，鼠标应持续移动且越来越快。

### 2.7 亮度/音量

```powershell
# 亮度（WMI 后端，已验证可用）
D:\Repos\KeyFlux-source\kf-engine\target\release\kf-engine.exe --brightness list
```

**期望**：列出显示器并显示当前亮度。

## 三、发现问题的处理

| 现象 | 可能原因 | 处理 |
|---|---|---|
| kf-engine 进程秒退 | 配置解析失败 / 端口占用 | 看日志最后几行 |
| 热键完全无反应 | 钩子没装上 | 看日志有无「钩子已安装」 |
| 按键漏到前台程序 | 拦截未启用 | 检查是否以 `--intercept` 启动 |
| 命令框不弹 | UIPI | 日志会有 `拒绝访问`，功能其余正常 |
| 缩写命令数 < 43 | 配置读取问题 | 记录实际数字 |

## 四、切回生产树

切到源码树构建后要回到生产版，把计划任务的目标改回：

```
D:\PortableApps\KeyFlux-compiled\bin\kf-engine.exe --config ... --log ... --intercept --allow-input --exec
```

切换脚本只改计划任务的目标，不改任何配置文件，`config.json` 始终不动。

## 五、紧急逃生

如果键盘完全失灵（钩子把自己锁死了）：

**按住 Esc 2 秒** → kf-engine 自杀退出，系统自动卸载钩子，键盘恢复。

这是引擎内置的逃生通道（`PANIC_ESC_MS = 2000`），已在代码里验证。

如果连 Esc 也不行（极少见），打开任务管理器杀掉 kf-engine 进程即可。

---

## 我无法预先验证的部分

诚实说明：以下三项**只有在真实切换后才能知道**，我在这里做不了：

1. **钩子是否真的接管了按键** —— `--intercept` 因为 KeyFlux 正在运行被拒绝（exit 5）
2. **命令框是否弹得出来** —— UIPI 限制，需要同权限级
3. **43 条缩写是否每条都能执行** —— 需要真实按键流

上面清单的每一项都是为此设计的。
