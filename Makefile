version = 1.0-beta1
ahkVersion = 2.0.19
folder = KeyFlux-$(version)
zip = $(folder).7z

# ---- 前置硬门禁: 缺 sh 时**解析期**失败 (多维度优化报告 N1 / 防假绿) ----
# 背景: 本机 PATH 无 sh 时, GNU make 退回用 **cmd** 执行配方; 而本文件配方是 POSIX sh 风格
#   (`test` / `rm` / `cp` / `||` / `; exit 1`)。后果**不是报错, 而是假绿** —— 2026-10-08 实测:
#   `make check-deploy-tree` 在 cmd 下先打印 "'test' 不是内部或外部命令", 随后仍 `exit 0`,
#   存在性守卫完全失效(同类还有 lint 的 `$(find …)` 不被展开等)。
# 判据: `$(shell printf ok)` 在 POSIX sh 下回 "ok"; cmd 下为空 (cmd 无 printf)。
# 正常跑法: 在 Git Bash 里运行 make, 或把 Git 的 `usr\bin` 加进 PATH(CI 的 runner 天然满足)。
ifeq ($(shell printf ok),ok)
else
$(error make requires a POSIX sh on PATH (got cmd): run make from Git Bash, or add Git usr\bin to PATH -- see the comment above)
endif

# sync-templates: 模板资产 → bin/templates (运行时引擎读: Launcher.ahk 的
# NeedsRegenerate 判定 + MiscTools.ahk 的计划任务模板)。模板真源 = 仓库根 templates/
# (2026-10-06 自 config-server/templates 迁出, Go 后端同日退役)。
# settings.exe 本体由 cargo 直接产出 (config-ui-reactor, bin 目标 settings),
# 版本注入走 KEYFLUX_VERSION 环境变量 (见 tools/cargo-gates.ps1 -Version)。
sync-templates:
	rm -f -r bin/templates
	cp -r templates bin/templates

# 发布 Rust/WinUI3 原生设置界面 (config-ui-reactor) 到 bin/ui/。
# 三道闸门 (迁移知识库 12 号): fmt --check / clippy -D warnings / test, 全绿才允许出包。
# ⚠️ 单一真源: 闸门序列只在 tools/cargo-gates.ps1 定义一处 (analyzers / release.yml /
#   两个 GitHub workflow 全部调用它), 勿在本文件再抄一份。
# 自包含: build.rs 的 as_self_contained() 把 pinned Windows App Runtime stage 进 target/release
#   (exe + 28 DLL + 4 PRI + ~87 语言资源目录), 排除 cargo 中间产物后整体拷入 bin/ui
#   ⇒ 实测 207 文件 / 65MB。
# ⚠️ 产物必须改名 KeyFlux.Settings.exe: 引擎按该文件名拉起面板
#   (bin/lib/core/Functions.ahk: Run('...ui\KeyFlux.Settings.exe') / ProcessClose 同名)。
# i18n 用 include_str! 编译期内嵌 (唯一真源 resources/i18n.json), 故无「散资源」拷贝;
#   键数与语义一致性由 i18n 单测闸门守护 (cargo test)。
# robocopy 退出码 0-7 均为成功 (与 deploy 目标同一约定)。
buildClientReactor:
	rm -f -r bin/ui
	mkdir bin/ui
	# 🔴 -Version 不可省 (2026-10-07 补): 版本经 KEYFLUX_VERSION 注入 settings.exe / 面板
	#    (本文件顶部注释即如此声明, deploy_panel.ps1 与 release.yml 也都带)。此前本地漏传 ⇒
	#    本地 `make out`/`deploy` 产出**无版本号**的二进制, 与 CI / 面板部署脚本产出不一致。
	#    注: reactor 两个 bin 的构建**非逐字节可复现** (同一源码+参数重编 md5 亦不同) ⇒
	#    判定一致性只能用「配置/参数一致」, 不能拿 md5 相等当证据 (与 command-input 不同)。
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Release -Version $(version) -EnvScript config-ui-reactor/env.ps1
	# 排除集**单一真源** = tools/lib/kf-tools.ps1 的 Get-KfReactorExcludes / Invoke-KfReactorStaging
	#   (2026-10-08 收编): 该 /XD+/XF 列表曾在本 Makefile / tools/deploy_panel.ps1 /
	#   .github/workflows/release.yml 三处逐字各抄一份 —— 正是本仓库已付过代价的
	#   「同一命令抄多份 ⇒ 悄悄漂移」模式。改排除集只改 kf-tools.ps1 一处。
	@pwsh -NoProfile -Command '. ./tools/lib/kf-tools.ps1; $$src=(Resolve-Path "config-ui-reactor/target/release").Path; $$dst="bin/ui"; $$code=Invoke-KfReactorStaging -Source $$src -Destination $$dst; if($$code -ge 8){Write-Error ("[FAIL] robocopy exit " + $$code); exit 1}; Copy-Item "$$src/keyflux-settings.exe" "$$dst/KeyFlux.Settings.exe" -Force; Write-Host ("[OK] reactor client -> bin/ui: " + (Get-ChildItem $$dst -Recurse -File | Measure-Object).Count + " files")'
	@pwsh -NoProfile -Command 'New-Item -ItemType Directory -Force -Path "bin/ui/fonts" | Out-Null; Copy-Item "config-ui-reactor/resources/fonts/*.ttf" "bin/ui/fonts/" -Force; Write-Host "[OK] bundled fonts -> bin/ui/fonts: " + (Get-ChildItem "bin/ui/fonts" -File).Count + " files"'
	# 🔴 后端 settings.exe 也必须落 bin/ (2026-10-07 补): 它是 `sync-out` 白名单要推给部署树的
	#    暂存副本 (bin/settings.exe 被 .gitignore, 非入库)。此前本地**没有任何目标生产它** ——
	#    release.yml 有显式 `Copy-Item ... settings.exe bin/` 一步, 本地缺 ⇒ 它会悄悄变旧并被
	#    推上部署树 (实测停在 17:24 旧构建 8A66F100, 而当时 target/release 已是 CB43276B)。
	@pwsh -NoProfile -Command 'Copy-Item "config-ui-reactor/target/release/settings.exe" "bin/settings.exe" -Force; if(!(Test-Path bin/settings.exe)){Write-Error "[FAIL] missing bin/settings.exe"; exit 1}; Write-Host ("[OK] settings.exe (CLI/backend) -> bin/  md5=" + (Get-FileHash bin/settings.exe -Algorithm MD5).Hash)'
	@test -f bin/ui/KeyFlux.Settings.exe || (echo "[FAIL] missing bin/ui/KeyFlux.Settings.exe"; exit 1)

copyFiles: CopyAHK
	rm -f -r $(folder)
	mkdir $(folder)
	mkdir $(folder)/shortcuts

	rm -f -r bin/site
	cp -r site-assets bin/site

	cp -r data $(folder)/
	cp -r bin $(folder)/
	cp -r tools $(folder)/
	rm -f $(folder)/tools/oracle.ps1
	cp KeyFlux.exe $(folder)/
	cp 误报病毒时执行这个.bat $(folder)/

# 如果直接用 wsl 的 cp 命令复制, 复制出的文件会有 read-only 属性, 比较奇怪
CopyAHK:
	@echo '@copy /y "C:\\Program Files\\AutoHotkey\\v2\AutoHotkey64.exe" .\\bin\\' > CopyAHK.bat
	cmd.exe /c CopyAHK.bat
	rm CopyAHK.bat

build: sync-templates buildClientReactor copyFiles
	cd bin; ./settings.exe ChangeVersion $(version)
	rm -f KeyFlux-*.7z
	7z.exe a $(zip) $(folder)
	rm -f -r $(folder)
	@echo ------------------------- build ok -------------------------------

createRelease:
	curl -L \
		-X POST \
		-H "Accept: application/vnd.github+json" \
		-H "Authorization: Bearer $$(cat ~/gh_token)" \
		-H "X-GitHub-Api-Version: 2022-11-28" \
		https://api.github.com/repos/Hermuc/KeyFlux/releases \
		-d '{"tag_name":"v$(version)","target_commitish":"main","name":"v$(version)","body":"Description of the release"}' 2>/dev/null | jq -r '.id' > release_id
	curl -L \
		-X POST \
		-H "Accept: application/vnd.github+json" \
		-H "Authorization: Bearer $$(cat ~/gh_token)" \
		-H "X-GitHub-Api-Version: 2022-11-28" \
		-H "Content-Type: application/octet-stream" \
		"https://uploads.github.com/repos/Hermuc/KeyFlux/releases/$$(cat release_id)/assets?name=$(zip)" \
		--data-binary "@$(zip)" | jq
	rm release_id


# uploadLanZou: 上传蓝奏云 + 把分享链接写回 readme/站点文档。
# 前置检查与文本改写 = `build-tools` bin（原 Go `scripts/build_tools.go` 的 Rust 移植，
# 逻辑在 config-ui-reactor/src/services/build_tools.rs，bin 只做 argv→退出码映射）；
# Go 工具链已于 2026-10-07 从本机退役。原 tools/build-tools.ps1 包装器已于 2026-10-08 移除，
# 此处直接 cargo run（本目标是维护者发布路径、非常态 CI 闸门，reactor crate 此时已构建）。
# lanzou_client.py 保留：依赖第三方 lanzou-api + 蓝奏云上传协议，非纯逻辑、不可离线验证。
uploadLanZou:
	pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path config-ui-reactor/Cargo.toml --bin build-tools -- checkForAHKUpdate $(ahkVersion)'
	python scripts/lanzou_client.py $(zip) 2> share_link.json
	pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path config-ui-reactor/Cargo.toml --bin build-tools -- updateShareLink $(version)'
	rm -f share_link.json

upload: uploadLanZou createRelease
	@echo ------------------------- upload ok -------------------------------

# 下面是开发时用到的命令:

ahk:
	@bin/settings.exe GenerateAHK ./data/config.json ./templates/keyflux.tmpl ./bin/KeyFlux.ahk

# ===== 编译输出目录 (单一真源) =====
# 编译产物的最终落点, 默认 = **与仓库同级**的 KeyFlux-compiled (相对路径 ⇒ 跨机器一致;
# 本机即 D:\PortableApps\KeyFlux-compiled)。此前硬编码绝对路径 D:/PortableApps/...,
# 换机器/换 clone 位置即失效。需要临时换落点时用 make OUT_DIR=<路径> 覆盖。
# 说明: bin/ 只是「暂存区」(check 回归、build 打 7z 包都要读它, 不能取消),
#       真正对外生效的产物由 sync-out 从这里同步到 OUT_DIR, 不会留在项目目录里。
# 本机部署树固定在 D:\PortableApps\KeyFlux-compiled —— 仓库已迁到 D:\Repos\KeyFlux-source,
# 旧的"与仓库同级"相对默认值 (../KeyFlux-compiled) 会指向不存在的 D:\Repos\KeyFlux-compiled。
# 换机器/换部署位置时用 make OUT_DIR=<路径> 覆盖 (命令行优先级最高)。
OUT_DIR ?= D:/PortableApps/KeyFlux-compiled

# 输出目录不存在时自动创建 (order-only 前置目标: 目录已存在则直接跳过, 不会误触发重建)
$(OUT_DIR):
	@mkdir -p "$(OUT_DIR)"
	@echo "[mkdir] 编译输出目录已就绪: $(OUT_DIR)"

# ===== 本机回归与部署 (2026-09-03 新增) =====
# 部署目录 = 正在使用的软件 (行为基线配置所在, 见 docs/CONTRACTS.md 约束 1)
DEPLOY_DIR := $(OUT_DIR)
CHECK_CONFIG := $(DEPLOY_DIR)/data/config.json

# check-deploy-tree: 「部署树已就绪」守卫。
#   由来 (2026-09-30): check 直接读 $(CHECK_CONFIG) 生成 + /Validate, 但此前没有任何前置
#   断言 —— 全新环境(make out 到临时 OUT_DIR、或 OUT_DIR 写错)会先跑完 sync-templates/lint/
#   check-texttypes/check-hooks 才在 GenerateAHK 处报一句含糊的失败, 分不清是「部署树没
#   就绪」还是「生成器坏了」。本目标把「缺什么、怎么补」提前说清楚。
#   必须声明为 order-only (|) 前置: 它只做存在性断言、不产出任何文件, 不能参与时间戳比较。
# ⚠️ 本目标的 recipe(含后面 api-parity)刻意只输出 ASCII: 本机 make 是 Windows 原生版, 它把
#   recipe 行经 ANSI 代码页转给 sh —— UTF-8 中文会被错位解码, 个别字节组合甚至会把引号吞掉,
#   报出 "unexpected EOF while looking for matching `"' 这类与真实原因毫不相干的语法错误
#   (2026-09-30 实测)。结论: 中文说明只放注释(注释走 make 自己, 安全), 不放进 recipe。
check-deploy-tree:
	@test -f "$(CHECK_CONFIG)" || (echo "[FAIL] deploy tree not ready: missing $(CHECK_CONFIG)"; echo "       deploy tree = the live installed app dir (OUT_DIR=$(OUT_DIR))"; echo "       fix: set OUT_DIR to the installed app, or seed the factory config first:"; echo "         mkdir -p \"$(DEPLOY_DIR)/data\" && cp data/config.json \"$(CHECK_CONFIG)\""; exit 1)
	@echo "[ok] deploy tree ready: $(CHECK_CONFIG)"

# check-freshness: 暂存产物「新鲜度」门禁 (多维度优化报告 #5)。
#   断言 bin/settings.exe 与 bin/ui/KeyFlux.Settings.exe 的 mtime **晚于 HEAD** —— 二进制
#   「被调包 / 没重建」时, check 会在**旧生成器**上假绿、release 会带**旧面板**; 本门禁把这种
#   静默陈旧变成红灯。单一真源 = devtools check-freshness (原 tools/check-freshness.ps1, 2026-10-08 移植为 Rust; 默认只查 .gitignore 的构建产物;
#   已入库的 KeyFlux-CommandInput.exe 与 vendor 的 AutoHotkey64.exe 刻意排除 —— 见脚本头「SCOPE」)。
#   注: 正因如此 deploy 目标已改为「先 build 再 check」(否则本门禁会在 deploy 会自行重建的情况下
#   先一步拦下), 详见 deploy 目标注释。
check-freshness:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-freshness'

# check-upstream: 上游 windows-reactor 是否有新版 (多维度优化报告 #7)。
#   vendored fork (vendor/windows-reactor, P1..P8) 的补丁面对编译器/测试/CI 全不可见 ⇒
#   上游发新版时仓库不会有任何提示。本目标把"上游已往前走"变成一次可见信号, 交给人按
#   PATCHES.md §四 的 rebase 清单重放补丁 (不自动升级)。
#   ⚠ 需要网络 ⇒ **不并入 check** (check 是随时可跑的无副作用闸门); 每周由
#     .github/workflows/deps-watch.yml 跑一次 (单一真源 = devtools check-upstream-reactor, 原 tools/check-upstream-reactor.ps1)。
check-upstream:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-upstream-reactor'

# check-deps: 依赖供应链审计 (多维度优化报告 #8) —— RUSTSEC 漏洞库 + 许可/来源合规。
#   单一真源 = devtools check-deps (原 tools/check-deps.ps1, 2026-10-08 移植为 Rust; 覆盖三个 cargo 工程); 配置 = 仓库根 deny.toml。
#   ⚠ 需要网络 + 预装 cargo-audit / cargo-deny (cargo install cargo-audit cargo-deny)
#     ⇒ **不并入 check**; 每周由 .github/workflows/deps-watch.yml 跑一次。
check-deps:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-deps'

# lint: 标识符冲突静态闸门 (AHK 大小写不敏感, /Validate 查不出「局部变量遮蔽同名函数」类
# 运行时崩溃; 详见阶段 0 §7.3)。扫描 bin/lib 下全部 AHK 源文件, 有 ERROR 即非零退出。
# (原 tools/lint_ident.py 已移植为独立轻量 crate devtools/; env.ps1 仅本机需要 —— 钉的是本机
#  MSVC 路径, CI 上 cargo 已在 PATH 故跳过, 见 analyzers.yml 的「刻意不传 -EnvScript」同理)
lint:
	pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- lint-ident @args' $$(find bin/lib -name '*.ahk')

# lint-ahk-style: AHK 侧「风格一致性 + 静默失败面」护栏 (2026-10-08, 规范化批 G)。
#   检查项: try 无 catch/finally、catch 无留痕、日志 sink 数、BOM/CRLF/缩进偏差、拼写分裂。
#   判据 = **不高于基线**（tools/lint_ahk_style.baseline.json）—— 存量债分批偿还
#   （批 L/M/N/O 各把对应数字往下压一次），每条改完重新 --write-baseline。
#   上线首日即绿（基线就是当时的实态）；它守的是"不让它变坏"，而不是"立刻归零"。
#   ⚠️ 有意放宽某类计数时必须显式重写基线，不得绕门禁。
lint-ahk-style:
	pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- lint-ahk-style'

# check-texttypes: 内置文本特征**三端一致性**闸门 (Rust 镜像 services/selected_action.rs
# ::TEXT_TYPES ⇄ AHK TextFeatureSpecs ⇄ 共享向量 testdata/text_types.json)。
# 两层: ① 静态对账 (值/大小写开关/正则/顺序逐项比对, 兜底项唯一且居末);
#       ② 运行时对账 (从 AHK 源逐字提取函数体跑向量全部用例 —— 2026-09-17 之前
#          SelectedAction.ahk 声称由 match_ops.json 守护, 但该向量只有 Go 侧消费, 属无强制契约)。
check-texttypes:
	pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- texttype-conformance'

# check-plugins-mirror: 两棵官方插件树必须一致。
#   🔴 **唯一手改点 = `plugins/examples/<id>`**（入库、有版本历史、devtools sync-plugins / CI 沙箱
#      staging / cargo 生成器测试 / parity 语料 `factory-plugins` 都读它）；
#   `data/plugins/<id>` 是**发布源**（Makefile copyFiles 与 release.yml 的 `cp -r data` 打包它，
#      被 .gitignore 反选放行），改完 examples 用 `make sync-plugin-mirror` 单向同步过来。
#   两树历史上曾静默分叉（examples 落后 data/plugins）⇒ 本门禁把静默漂移变成显式失败；
#   漂移的后果不是「少个文件」而是**部署时用旧插件覆盖生产树**（已发生过一次）。
#   ⚠ 比较用 `--strip-trailing-cr`：本仓库两树的行尾形态不统一（Windows 的 core.autocrlf=true
#     会把检出写成 CRLF），逐字节比较会把纯行尾差异报成漂移 ⇒ 假红淹没真信号。
#   ⚠ 未做「整树去重」：去重前须先让 release.yml 从 examples 补齐 data/plugins，否则发布包会丢插件。
check-plugins-mirror:
	@diff -rq --strip-trailing-cr plugins/examples data/plugins >/dev/null 2>&1 || (echo "[FAIL] bundled plugin mirror drift (plugins/examples != data/plugins):"; diff -ru --strip-trailing-cr plugins/examples data/plugins; echo "  fix: make sync-plugin-mirror   (examples 是唯一手改点)"; exit 1)
	@echo "[ok] bundled plugin mirror in sync"

# check-vendor: 第三方随包内容「勿改」hash 门禁 (多维度优化报告 #13)。
#   守护 Monitor.ahk / AHK 运行时 / 小工具 / windows-reactor fork —— 防止好人误"修正"上游
#   (拼写、看似死代码的分支、格式)。清单与理由见 vendor/README.md;
#   单一真源 = devtools check-vendor-hashes（原 tools/check-vendor-hashes.ps1，2026-10-08 移植为 Rust）+ tools/vendor-manifest.json。
#   有意变更后跑 `cargo run --release --manifest-path devtools/Cargo.toml -- check-vendor-hashes -Write` 重录并在提交里说明原因。
check-vendor:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-vendor-hashes'

# check-vendor-patch: 补丁文件「勿改」门禁 —— check-vendor 的补充，不是重复。
#
#   两者守护的对象不同：
#
#   | 门禁 | 守护什么 | 漂移时的信息量 |
#   |---|---|---|
#   | `check-vendor`       | 整棵 vendor 树 + 4 个单文件 | 只说「树变了」 |
#   | `check-vendor-patch` | PATCHES.md 第三节的 8 个补丁文件 | 说「哪个补丁文件变了」 |
#
#   为什么需要后者：`PATCHES.md:8-10` 自述这些补丁「对编译器、测试、CI 全都是不可见的」
#   （依赖 crate 被 `--cap-lints allow`，且没有任何闸门比对上游）。补丁丢了或被覆盖不会有
#   任何提示 —— 而整树哈希只能告诉你「有东西变了」，分不清是上游内容还是我们的补丁。
#
#   2026-11-30 接入：此前这个脚本存在但**没有任何门禁调用它**，只能手动跑。
#   实测它是有效的：P9 补丁（`cb4254b`）改了 2 个文件，`check-vendor` 只报「树漂移」，
#   而这个脚本能精确指出是哪 8 个受保护文件之一。
#
#   有意变更补丁后：`pwsh -NoProfile -File tools/check-vendor-patch.ps1 -Update` 重录，
#   并在提交里说明原因（与 `check-vendor` 的 `-Write` 同一纪律）。
check-vendor-patch:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/check-vendor-patch.ps1

# sync-plugin-mirror: 把**唯一手改点** plugins/examples 单向同步到发布源 data/plugins。
#   让「同步」从口头约定变成一条可执行、可自验的动作（跑完立即复验门禁）。
#   /MIR 是有意的：官方插件目录就该是 examples 的精确镜像。
#   ⚠ 载荷里的 `$` 必须写成 make 的 `$$`（否则被 make 当变量吃掉，2026-10-08 实测踩到）。
sync-plugin-mirror:
	@pwsh -NoProfile -Command 'foreach($$id in @("everything_search","quick_switch")){ $$s=Join-Path "plugins/examples" $$id; $$d=Join-Path "data/plugins" $$id; if(!(Test-Path $$s)){Write-Error ("[FAIL] missing " + $$s); exit 1}; robocopy $$s $$d /MIR /NFL /NDL /NJH /NJS | Out-Null; if($$LASTEXITCODE -ge 8){Write-Error ("[FAIL] robocopy " + $$id + " exit " + $$LASTEXITCODE); exit 1}; Write-Host ("[ok] " + $$id + " -> data/plugins") }'
	@diff -rq --strip-trailing-cr plugins/examples data/plugins >/dev/null || (echo "[FAIL] mirror still out of sync after sync"; exit 1)
	@echo "[ok] plugin mirror synced (examples -> data/plugins)"

# # deploy-panel: guarded manual deploy of the settings panel (probe-marker gate +
# cargo-gates single source + staging + prod hash gate + relaunch). Replaces the
# error-prone hand-rolled chain; -SkipGates skips fmt/clippy/test but never the marker gate.
deploy-panel:
	MSYS_NO_PATHCONV=1 pwsh -NoProfile -ExecutionPolicy Bypass -File tools/deploy_panel.ps1

.PHONY: deploy-panel

# check-hooks: CommandInputHooks 的 provider 分发契约回归探针 (AHK 运行时断言, 自带 0/1 退出码)。
# 2026-09-19: _Call 曾以「取方法引用再 .Call()」的方式派发, 而 AHK v2 的 `obj.Method` **不绑定 this**
#   (this 只是普通首参, 取值前无值) ⇒ 首个实参被顶成 this、末位实参缺失 ⇒ 每次回调抛
#   `Missing a required parameter.`, 被分发的 try/catch 吞掉并视为「未消费」。
#   症状: provider 从未执行 = 命令框按空格触发键完全无反应, 且与「插件没挂上」无法区分 ——
#   /Validate 与 lint 都查不出 (纯运行时语义)。本目标即该缺陷的守门人。
#   实测: 旧实现 4 项断言红, 修复后全绿。
# (MSYS_NO_PATHCONV: 防止 Git Bash 把 /ErrorStdOut 误转换为路径)
# ⚠ Windows: make 用 cmd 执行配方, `VAR=1 cmd` 的 POSIX 前缀语法会报
#   "'MSYS_NO_PATHCONV' 不是内部或外部命令" ⇒ 本机跑本目标请用 Bash 直跑同款命令
#   (CI 的 sh 环境不受影响)。2026-10-08 批 K 注: 曾因误判此失败为环境问题而跳过
#   check-hooks, 漏检了一个真实回归 (批 M 改 _log 委派后 harness 缺桩挂住)。
check-hooks:
	MSYS_NO_PATHCONV=1 bin/AutoHotkey64.exe /ErrorStdOut tools/command_input_hooks_test.ahk

# check-abbr: 候选建议层 (AbbrSuggest + ResultList + AbbrHints) 的离线契约探针。
# 锁两件最容易两端漂移的事: ① 0x406 载荷**逐字节** (对端 = command-input/src/results.rs);
# ② 候选排序口径 (前缀 > 包含, 同级按长度/字典序, 等值不入列, 截断 MaxItems)。
# 纯离线: 不建窗口、不注入按键、不需要命令框/引擎在跑 ⇒ 可随时并入 check。
# 证据落 %TEMP%\kf-abbr-suggest-probe.txt (AHK 的 stdout 在部分宿主下拿不到);
# 未捕获异常另落 %TEMP%\kf-abbr-probe-error.txt (带 Stack, 退出码 3)。
check-abbr:
	MSYS_NO_PATHCONV=1 bin/AutoHotkey64.exe /ErrorStdOut tools/abbr_suggest_probe.ahk

# check-ime: ImeInputHost 的存在理由回归闸门 —— 断言 InputHook **无 V 时**确实无法承载 IME 输入
# (该事实正是 §3.12 动态可见性方案的理论基础: IME 开启的会话由 MakeCapsHook 建为 V 透传)。
# ⚠ 本目标需要**按键注入**, 且 KeyFlux 必须已退出 (其 #UseHook 独占键盘钩子会让全部用例收 0 字符)。
#   因此刻意**不并入 check**: check 是「随时可跑」的无副作用闸门, 而本目标会短暂占用键盘钩子
#   并依赖系统已装中文输入法。改动 command-box 输入通道 (ImeInputHost / CommandDisplay /
#   CommandInputHooks) 时手动跑一次; 若断言变红 (无 V 也收到了中文码点), 说明 AHK 默认形态
#   已透传 IME, 应更新 §3.12 的断言前提, 而非退役模块 (2026-09-19 v3 起动态 V 方案已落地)。
check-ime:
	MSYS_NO_PATHCONV=1 bin/AutoHotkey64.exe /ErrorStdOut tools/ime_input_test.ahk

# check-fuzzy: FuzzyStrategy 容错匹配回归 (60/60 断言)。
#   2026-10-08 批 K: 此前该 harness **不在任何 make 目标里** (孤儿测试) —— 批 M 改 _log
#   委派后它缺 EngineLogWarn 桩挂住, 却无人察觉, 靠人工才发现。入闸门防再犯。
#   Windows 跑法同 check-hooks 的 ⚠ (cmd 版 make 不认 POSIX 前缀, 用 Bash 直跑)。
check-fuzzy:
	MSYS_NO_PATHCONV=1 bin/AutoHotkey64.exe /ErrorStdOut tools/fuzzy_strategy_test.ahk

# check: 一键回归 = 标识符 lint + 文本特征一致性 + 命令框拦截点契约 + Go 单测 + 重新生成产物 + AHK 语法校验 + Oracle 运行时对账
# (MSYS_NO_PATHCONV: 防止 Git Bash 把 /ErrorStdOut /Validate 等开关误转换为路径)
# 2026-09-17 修「生成产物落点」缺陷 (原配方只要部署配置启用了插件就**必然**失败, 实测阻断 make deploy):
#   生成器给插件入口发的是**相对输出文件所在目录**的 `#Include ../data/plugins/<id>/<file>`
#   (generators/plugins.go renderPluginBlocks, 硬编码 ../data/plugins); 这套相对关系只在
#   部署树成立 (bin/ 与 data/ 同级), 而仓库根根本没有 data/plugins ⇒ 产物写回 ./bin/KeyFlux.ahk
#   后 /Validate 必然报 (26): #Include file "../data/plugins/sample_greeter/main.ahk" cannot be opened。
#   修法: 主生成落点改为**部署树** bin/KeyFlux.ahk (相对关系正确, 且校验覆盖真实的插件注入路径),
#         /Validate 校验这一份; 再复制一份回仓库 bin/ 供 oracle.ps1 用 (它硬编码读 $repo\bin\KeyFlux.ahk)。
#   注: 生成幂等 (同一 config ⇒ 同一字节, 已用 SHA256 验证), 不改变运行时行为;
#       唯一新增约束是校验期间实例不应正持锁写入同一文件 (deploy 流程本就要求先关窗)。
check: sync-templates check-freshness lint lint-ahk-style check-texttypes check-hooks check-fuzzy check-plugins-mirror check-vendor check-vendor-patch check-command-input check-engine sync-plugins | check-deploy-tree $(OUT_DIR)
	@mkdir -p "$(DEPLOY_DIR)/bin"
	MSYS_NO_PATHCONV=1 bin/settings.exe GenerateAHK "$(CHECK_CONFIG)" ./templates/keyflux.tmpl "$(DEPLOY_DIR)/bin/KeyFlux.ahk"
	cp "$(DEPLOY_DIR)/bin/KeyFlux.ahk" ./bin/KeyFlux.ahk
	MSYS_NO_PATHCONV=1 bin/AutoHotkey64.exe /ErrorStdOut /Validate "$(DEPLOY_DIR)/bin/KeyFlux.ahk"
	# 缩写注册表对账（替代 tools/oracle.ps1 的核心验证）。
	#
	# 原来的 oracle 用 AutoHotkey64.exe 跑生成的脚本、导出 AHK 运行时注册表，
	# 再与 DumpPlan 比对 —— 验证「AHK 解释 register 行的结果」与投影一致。
	#
	# AHK 引擎退场后，kf-engine 从 config.json 直接建 CommandResolver、不读任何 .ahk，
	# 所以「AHK 如何解释」已无运行时意义。但它保护的问题仍然真实：
	# **引擎注册的缩写集合，与 config 声明的集合是否一致？**
	# 不一致的后果是用户加了缩写、面板显示成功、按键却没反应。
	#
	# abbr_reconcile 走与引擎完全相同的代码路径（command_mode_hotkeys +
	# CommandTable::register），与 DumpPlan 的 abbr.capslock 比对，不需要 AHK。
	bin/settings.exe DumpPlan "$(CHECK_CONFIG)" "$(DEPLOY_DIR)/data/_abbr_plan.json"
	cargo run --quiet --offline --manifest-path kf-core/Cargo.toml --bin abbr_reconcile -- \
		"$(CHECK_CONFIG)" "$(DEPLOY_DIR)/data/_abbr_plan.json"
	@rm -f "$(DEPLOY_DIR)/data/_abbr_plan.json"

# parity: 生成端差分对账闸门 (P0, 见 docs/plan-rust-migration.md)。
#   用当前 bin/settings.exe 复现 tools/parity/reference 的逐字节基线 —— 守护「基准不漂移」；
#   Rust 生成器接入后, 同一脚本即为 Go vs Rust 的等价性闸门 (迁移的切换许可证)。
#   -Capture 仅在**有意的**生成规则变更后重新录制 reference。
parity:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/parity/run_parity.ps1

# api-parity: API 级差分对账闸门 (P0, 见 tools/api-parity/README.md)。
#   对 bin/settings.exe (Rust) 复现 tools/api-parity/reference 基线 (2026-09-30 自 Go 版
#   settings.exe 冻结录制 —— Go 后端已于 2026-10-06 退役, 基线即契约快照)。
#   脚本末行 "API-PARITY: 23/23 PASS [CHECK]" (exit 0); FAIL (exit 1) = 端点行为漂移。
#   ⚠️ bin/settings.exe 必须带 KEYFLUX_VERSION 构建 (option_env! 注入), 否则 GET /config 的
#      keyfluxVersion 字段与基线不同字节 ⇒ step 2 报 MISMATCH。构建口径: KEYFLUX_VERSION=$(version)
#      cargo build --release (或 tools/cargo-gates.ps1 -Release -Version $(version))。
api-parity:
	@test -f bin/settings.exe || (echo "[FAIL] api-parity: missing bin/settings.exe -- build: KEYFLUX_VERSION=$(version) cargo build --release -C config-ui-reactor (bin settings), then copy to bin/"; exit 1)
	@test -d bin/templates && test -d data/plugins || (echo "[FAIL] api-parity: sandbox source tree incomplete (needs bin/templates and data/plugins)"; echo "       run: make sync-templates; mkdir -p data/plugins && cp -r plugins/examples/. data/plugins/"; exit 1)
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/api-parity/run_api_parity.ps1 -Check -Exe bin/settings.exe

# check-cs: (已退役) 原 C# 设置界面单测随 config-ui-avalonia 一并移除;
#   等价契约覆盖在 config-ui-reactor 的 cargo test (models/services 单测) 中。
# analyzers: 代码风格闸门。.NET 闸门随 Avalonia 退役; Rust 侧由 clippy -D warnings 承担
#   (与 .github/workflows/analyzers.yml 的 reactor-gates 保持一致: 同一个 tools/cargo-gates.ps1)。
# 前置: 工具链经 config-ui-reactor/env.ps1 注入 (脚本内以 -EnvScript 传入)。
# 🔴 三个 cargo 工程都要跑 (2026-10-09): command-input 此前**零闸门** —— 它装着全部 Win32
#   unsafe 并产出正式发布的 bin/KeyFlux-CommandInput.exe, 却从不在 CI/本地过 fmt/clippy;
#   devtools 是 2026-10-08 新增的第三个 crate (原 tools/*.py 的 Rust 移植), CI 的 reactor-gates
#   已含它, 本目标此前漏配 ⇒ 本地 analyzers 与 CI 口径不一致 (同一个 cargo-gates.ps1, 只是少一项目)。
analyzers:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project config-ui-reactor -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project command-input -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project devtools -EnvScript config-ui-reactor/env.ps1

# check-command-input: command-input 三闸门 (fmt --check / clippy -D warnings / test)。
#   由来 (2026-10-09): 该 crate 装着全部 Win32 unsafe 并产出正式发布的
#   bin/KeyFlux-CommandInput.exe, 但 CI 与本地**都没有任何闸门** (cargo-gates 此前硬编码
#   config-ui-reactor) —— 闸门覆盖漏洞。现纳入 `check` 与 `command-input` 构建前置。
check-command-input:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project command-input -EnvScript config-ui-reactor/env.ps1

# sync-plugins: 把官方示例插件放到部署树 data/plugins。
#   由来 (2026-09-18): 生成端只扫 `<config.json 同级>/plugins` (generators/plugins.go),
#   而 check 用**部署树**的 config.json 生成 + /Validate, 所以插件必须先落到
#   $(OUT_DIR)/data/plugins 才在真实的插件注入路径上被校验到 —— 否则 check 会
#   在「插件未部署」的空目录上假绿, 插件自身的语法错误要等运行时才炸。
#   robocopy 刻意**不带 /MIR**: 只增改, 不删 —— 用户自己导入到 data/plugins 的插件
#   不会被这一步清掉 (仓库里的 plugins/examples 是「随软件分发的官方插件」单一真源)。
#   2026-10-02 P4 墓碑: 复制后按 config.json options.plugins.removed 删除对应目录 ——
#   用户主动删除的随包插件不再被同步带回 (devtools sync-plugins, 原 tools/sync-plugins.ps1)。
sync-plugins: | $(OUT_DIR)
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- sync-plugins -OutDir "$(OUT_DIR)"'

# sync-out: 把编译产物同步到 OUT_DIR (robocopy 退出码 0-7 均为成功)
# 守卫 ① 「部署树已就绪」(check-deploy-tree): 见该目标注释 —— 防止 OUT_DIR 写错后在别的
#   地方静默造出一棵新树, 或把产物同步到不存在的部署树上。
# 守卫 ② 「引擎已停止」: 覆盖 bin/*.exe / bin/ui 之前必须先确认引擎与命令框 exe 未在运行。
#   🔴 实测经验 (2026-09-30): robocopy 遇到被独占打开(运行中 exe 自锁)的目标文件**不报错,
#      而是无限重试**(默认 /R:1000000 /W:30 ≈ 每次等 30 秒), 表现为 make 卡死而非失败 ——
#      与本文件其它「失败即失败」的闸门语义完全相反, 只能靠前置检测兜住。
#   🔴 命令框 exe 例外 (/XF, 2026-10-07): `bin/KeyFlux-CommandInput.exe` **不参与**本步同步。
#      它是自研 Rust 产物 (command-input/, 开源), 由 `make command-input` 收编到仓库供打包;
#      部署树那一份是同一源码的构建, 由人工复制。此前白名单里的 '*.exe' 会用仓库副本覆盖
#      部署树 (实测把部署树命令框回退), 且随后 `patch-commandinput` 必失败 (哨兵不符, 见下)
#      ⇒ make 在**破坏之后**才中断。/XF 后该路径整体消失, keycap patch 亦无重施必要。
sync-out: sync-plugins | check-deploy-tree $(OUT_DIR)
	# 🔴 启动器落在部署树**根目录**（用户双击的就是它），不是 bin/。
	#    bin/ 的 '*.exe' 白名单 robocopy 碰不到根目录，所以单独一条。
	@test -f launcher/target/release/KeyFlux.exe || (echo "[FAIL] 先跑 make launcher"; exit 1)
	MSYS_NO_PATHCONV=1 cp launcher/target/release/KeyFlux.exe $(OUT_DIR)/KeyFlux.exe
	@pwsh -NoProfile -Command '. ./tools/lib/kf-tools.ps1; Assert-KfEngineStopped; Write-Host "[ok] engine not running: bin/*.exe can be overwritten"'
	MSYS_NO_PATHCONV=1 robocopy bin/lib $(OUT_DIR)/bin/lib /MIR /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	MSYS_NO_PATHCONV=1 robocopy bin/templates $(OUT_DIR)/bin/templates /MIR /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	MSYS_NO_PATHCONV=1 robocopy site-assets $(OUT_DIR)/bin/site /MIR /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	MSYS_NO_PATHCONV=1 robocopy bin/ui $(OUT_DIR)/bin/ui /MIR /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	# 文件模式必须加引号: 否则在 make 工作目录(仓库根)被 shell 展开, *.exe 会变成根目录下的 KeyFlux.exe,
	# 导致 bin/settings.exe 等永远同步不到部署目录 (历史遗留缺陷)
	# /XF 追加 abbr-hints.gen.txt: 它是**按本机 config 生成**的派生物 (缩写备注), 仓库里那份
	# 对应仓库配置 —— 一并推过去会把部署树的备注覆盖成仓库的 (条数都对不上)。
	# 正确来源是部署树的 settings.exe GenerateAHK (见 hints.rs), 故与 KeyFlux.ahk 同列排除。
	# 🔴 `*.wav` 必须在内（2026-11-30 补）：命令框的四条音效在 `bin/sound/*.wav`，
#   而 `sound_file()` 按 `exe 目录\sound\<name>` 解析。白名单漏了 wav ⇒
#   整个 sound 目录不会被复制 ⇒ `SND_NODEFAULT` 下 PlaySoundW 静默失败 ⇒
#   弹出/关闭/打字/退格**四个音效全哑**，且编译期毫无提示。
#   这正是「音效 bug 修了好几次总复发」的一半原因：代码改对了，文件没部署过去。
MSYS_NO_PATHCONV=1 robocopy bin $(OUT_DIR)/bin '*.ahk' '*.exe' '*.ps1' '*.txt' '*.dll' '*.wav' /XF KeyFlux.ahk KeyFlux-CommandInput.exe abbr-hints.gen.txt /NFL /NDL /NJH /NJS; [ $$? -le 7 ]

# patch-commandinput: 对**闭源上游**命令框 exe 重施「抑制八角 keycap」数据 patch (契约 §3.11)。
# 🔴 现状 (2026-10-07): 命令框已是自研 Rust 产物 (command-input/), 不含上游那段 0x1CCA0
#    keycap 白名单 ⇒ 本 patch 对它**不适用**; devtools patch-command-input 会自动识别并跳过
#    (exit 0)。该目标保留为诊断/还原工具 (对历史上游 exe 仍有效), 但 **sync-out 不再调用它**。
# 历史背景 (回归上游 exe 时仍适用): 该 patch 曾必须放在 sync-out **之后** —— 白名单 robocopy
#    的 '*.exe' 会用仓库未 patch 的副本覆盖部署树, keycap 每次被冲掉 (2026-09-21 实测:
#    sync-out 后部署树 exe SHA 退回 f14bba71… = 官方原版)。2026-10-07 起 sync-out 已用
#    /XF KeyFlux-CommandInput.exe 排除命令框 ⇒ 该回退路径整体消失, 故无需再重施。
# 🔴 运行中的 exe 自锁不可写 ⇒ 先结束命令框进程 (懒加载, 引擎会在下次唤起时重建)。
patch-commandinput: | $(OUT_DIR)
	@pwsh -NoProfile -Command 'Stop-Process -Name KeyFlux-CommandInput -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 400'
	MSYS_NO_PATHCONV=1 pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- patch-command-input "$(OUT_DIR)/bin/KeyFlux-CommandInput.exe"'

# check-commandinput-patch: 断言部署树 exe 的 keycap patch 在位 (只读, 供诊断/CI 用)。
check-commandinput-patch:
	MSYS_NO_PATHCONV=1 pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- patch-command-input "$(OUT_DIR)/bin/KeyFlux-CommandInput.exe" --check'

# command-input: 构建自研 Rust 命令框并**收编到仓库 bin/** (仓库随包携带)。
# 🔴 release.yml 不做 command-input 构建, 打包段是 `cp -r bin` ⇒ 仓库这份**必须**是当前
#    源码的构建, 否则发布包带旧命令框 (2026-10-07 实测: 仓库 3A0FFCB4 (10-06 构建)
#    vs 当前源码构建 E1E09585)。部署树那一边由人工复制本目标产物 —— sync-out 已 /XF 排除它。
# 幂等: 同一源码 + 同一工具链在同一路径下构建字节稳定 (已实测).
command-input: check-command-input
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (Test-Path ./config-ui-reactor/env.ps1) { . ./config-ui-reactor/env.ps1 }; cargo build --release --manifest-path command-input/Cargo.toml'
	cp command-input/target/release/keyflux-command-input.exe bin/KeyFlux-CommandInput.exe
	@pwsh -NoProfile -Command 'Write-Host ("[ok] command-input -> bin/KeyFlux-CommandInput.exe  md5=" + (Get-FileHash bin/KeyFlux-CommandInput.exe -Algorithm MD5).Hash)'

# kf-engine: 构建 Rust 引擎并**收编到仓库 bin/** (仓库随包携带)。
# 🔴 由来 (2026-11-29 审计 BD-01): 计划任务实际跑的是 bin/kf-engine.exe (实测
#    Action.Execute = D:/PortableApps/KeyFlux-compiled/bin/kf-engine.exe), 但本文件
#    **没有任何目标生产它** —— 引擎此前靠手工 cargo build 落地, 任何一次 make deploy
#    都不会更新它。实测证据: 仓库 bin/ 下根本没有 kf-engine.exe, 部署树那份 16:27
#    而命令框 16:33, 两者不同批。
# 与 command-input 同款形态 (构建 + 收编 + 打印 md5):
#   * 仓库 bin/kf-engine.exe 是 release.yml `cp -r bin` 的打包源 ⇒ 必须是当前源码构建;
#   * 部署树那一边由 sync-out 的 '*.exe' 白名单推送 (本目标**不**直接写部署树)。
# 前置: check-engine 跑 fmt/clippy -D warnings/test —— 与 reactor/command-input 同一把闸门
#   (tools/cargo-gates.ps1, 单一真源), 不在此另抄一份序列。
kf-engine: check-engine
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (Test-Path ./config-ui-reactor/env.ps1) { . ./config-ui-reactor/env.ps1 }; cargo build --release --manifest-path kf-engine/Cargo.toml'
	cp kf-engine/target/release/kf-engine.exe bin/kf-engine.exe
	@test -f bin/kf-engine.exe || (echo "[FAIL] missing bin/kf-engine.exe"; exit 1)
	@pwsh -NoProfile -Command 'Write-Host ("[ok] kf-engine -> bin/kf-engine.exe  md5=" + (Get-FileHash bin/kf-engine.exe -Algorithm MD5).Hash)'

# launcher: 编译用户双击的入口 `KeyFlux.exe`（部署树**根目录**，不是 bin/）。
#
# 🔴 为什么不直接把 kf-engine.exe 改名成 KeyFlux.exe：
#    引擎要装 WH_KEYBOARD_LL，必须高完整性令牌。普通进程 spawn 的子进程
#    继承父令牌，装钩子会被 UIPI 拒绝。计划任务配了 RunLevel=HighestAvailable，
#    只有经它拉起才拿得到 —— 所以启动器的职责是「触发计划任务」，不是「启动引擎」。
#
# 🔴 图标与版本信息由 launcher/build.rs 调 rc.exe 嵌入（PE 资源，不是文件旁的 .ico）。
#    找不到 rc.exe 时 build.rs 会 warning 并跳过，**不让构建失败** —— 图标缺失
#    不影响功能。但那样 exe 会是空白图标，用户会以为程序坏了，所以 CI 上要保证 SDK 在。
launcher:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (Test-Path ./config-ui-reactor/env.ps1) { . ./config-ui-reactor/env.ps1 }; cargo build --release --manifest-path launcher/Cargo.toml'
	@test -f launcher/target/release/KeyFlux.exe || (echo "[FAIL] missing launcher/target/release/KeyFlux.exe"; exit 1)
	@pwsh -NoProfile -Command 'Write-Host ("[ok] launcher -> launcher/target/release/KeyFlux.exe  md5=" + (Get-FileHash launcher/target/release/KeyFlux.exe -Algorithm MD5).Hash)'

# check-engine: kf-core + kf-engine 的 fmt/clippy/test 闸门。
# 🔴 由来 (2026-11-29 审计 BD-02): 装着全部钩子/执行/插件代码的两个 crate **从不**跑
#    fmt/clippy/test —— .github/workflows/analyzers.yml 只覆盖 reactor + command-input,
#    Makefile 的 analyzers 目标同样只有三工程。结果: make check 全绿不代表引擎能编译。
# 注: 首次接入大概率立刻红 (历史代码未必过 clippy -D warnings); 若如此, 应先修而不是
#     放宽闸门 —— 与 reactor/command-input 同一把尺子。
check-engine:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project kf-core -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project kf-engine -EnvScript config-ui-reactor/env.ps1

# out: 只编译并把产物落到 OUT_DIR (不跑回归、不重启实例, 便于验证输出目录配置)
# ⚠️ 配方里的 echo 串必须带引号: 裸写的 `-> $(OUT_DIR)` 会被 sh 解析成**重定向**
#    (`-` 后跟 `>`), 报 "D:/...: Is a directory" 并让 make 以 Error 1 收尾 —— 依赖链已全部执行完,
#    但退出码骗人 (2026-09-17 实测踩到, 已加引号)。同一坑对 `build` 目标不适用 (其 echo 无 `->`)。
out: sync-templates buildClientReactor sync-out
	@echo "------------------------- out ok -> $(OUT_DIR) -------------------------------"

# deploy: 回归通过后编译并同步到部署目录, 重启实例 (robocopy 退出码 0-7 均为成功)
# 2026-10-08 (报告 #5): 顺序由 `check buildClientReactor sync-out` 改为
#   `buildClientReactor check sync-out` —— 两处理由:
#   ① check 用 bin/settings.exe 生成/校验, 而 bin/settings.exe 是 buildClientReactor 的产物;
#      旧顺序会在**上一次**的产物上 check, 再用**新**产物 sync-out (新产物未经校验即上线);
#   ② 新增的 check-freshness 前置要求产物新于 HEAD, 若先 check 会在 deploy 本就会重建时先拦下。
#   改为「先建后检」后: 产物新鲜 ⇒ 门禁自然通过, 且校验的正是即将上线的这一版。
# 2026-09-17 修重启步骤的 shell 展开缺陷: 原写法用**双引号**包裹 pwsh 载荷, make 折半后的 $$d
#   会被 /bin/sh 先按变量展开成空串 ⇒ pwsh 收到 `=(Resolve-Path ...).Path`, 报
#   "The term '=' is not recognized" + "Join-Path: missing mandatory parameters: ChildPath"
#   (实测 make Error 1; 此时前置步骤其实已全部成功, 只是实例没被重启)。
#   改为**单引号**包裹载荷 (与 buildClientAvalonia 的 i18n 校验行同款): 单引号阻断 sh 展开,
#   make 的 $$ 折半后原样送进 pwsh; 载荷内只用双引号与 ASCII。
deploy: buildClientReactor kf-engine launcher check sync-out
	@pwsh -NoProfile -Command '$$d=(Resolve-Path "$(OUT_DIR)").Path; Stop-Process -Name KeyFlux,KeyFlux-CommandInput -Force -ErrorAction SilentlyContinue; Start-Sleep 1; Start-Process (Join-Path $$d "KeyFlux.exe") -WorkingDirectory $$d'

# verify-deploy: 部署「双腿」一致性机械校验 (多维度优化报告 #6)。
#   后端 bin/settings.exe 与面板 bin/ui/KeyFlux.Settings.exe 是同一个 cargo release 的
#   两个独立产物, 由**不同步骤**落地 (buildClientReactor / release.yml) —— 本仓库每次
#   「部署看着没问题」的误判 (md5 四侧一致反而是错 / robocopy 假平) 都是某条腿悄悄变旧。
#   断言 4 条: built==staged (各腿) + staged 两腿彼此 != (防一个 exe 被拷进两个槽) + 两者都在。
#   ⚠ 比较对象是「副本 vs 源」(逐字节相同), 与 reactor「同一源码重编非逐字节可复现」无关
#     (见 buildClientReactor 注释); deploy_panel.ps1 的第 4 步校验的是另一段 (仓库 bin/ui
#     -> 生产部署树), 与本节互补。
verify-deploy:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- verify-deploy'

.PHONY: ahk lint-ahk-style sync-templates buildClientReactor copyFiles upload build check check-texttypes check-hooks check-ime check-fuzzy check-plugins-mirror check-vendor check-vendor-patch check-command-input check-engine sync-plugin-mirror analyzers lint sync-out sync-plugins patch-commandinput check-commandinput-patch command-input kf-engine launcher out deploy verify-deploy check-freshness check-upstream check-deps parity api-parity check-deploy-tree