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
# fetch-fonts: 拉取不再入库的随包字体（5 个 / 48 MB），按 tools/fonts-manifest.json 校验 sha256。
#
# 🔴 2026-12-13：字体是**第三方素材**（JetBrains Maple Mono = OFL-1.1；MiSans = 小米授权），
#    不属于源码，已从仓库移出（见 .gitignore）。它们仍然必须存在：
#      bin/font/font.ttf                      —— 命令框 exe 内烧录的唯一字体路径（相对 exe 目录）
#      config-ui-reactor/resources/fonts/*.ttf —— 面板 buildClientReactor 时拷进 bin/ui/fonts
#    缺失时 `make fetch-fonts` 从 release 附件下载并逐个校验；也可以 `-FromLocal <dir>`
#    从已有副本复制（换机器/离线时用）。
#
# 幂等：已存在且 sha256 匹配的文件会被跳过（48 MB 的哈希约 1 秒），所以挂在构建前置是安全的。
fetch-fonts:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/fetch-fonts.ps1

sync-templates:
	rm -f -r bin/templates
	cp -r templates bin/templates

# 发布 Rust/WinUI3 原生设置界面 (config-ui-reactor) 到 bin/ui/。
# 三道闸门 (迁移知识库 12 号): fmt --check / clippy -D warnings / test, 全绿才允许出包。
# ⚠️ 单一真源: 闸门序列只在 tools/cargo-gates.ps1 定义一处 (analyzers / release.yml /
#   两个 GitHub workflow 全部调用它), 勿在本文件再抄一份。
# 自包含: build.rs 的 as_self_contained() 把 pinned Windows App Runtime stage 进 target/release
#   (exe + 28 DLL + 4 PRI + ~87 语言资源目录), 排除 cargo 中间产物后整体拷入 bin/ui
#   ⇒ 实测 45 文件 / 92.7 MB（2026-12-13 复核）。
#   ⚠️ 这两个数字**会随 Windows App Runtime 版本变化**，不要当成契约：
#     旧注释写「207 文件 / 65MB」那组值早已过时（差一倍），读到异常先复核再下结论。
#     构成大致是：面板 exe ~9 MB + 自包含运行时 ~52 MB + 4 个 MiSans 字体 ~31 MB。
# ⚠️ 产物必须改名 KeyFlux.Settings.exe: 引擎按该文件名拉起面板
#   (bin/lib/core/Functions.ahk: Run('...ui\KeyFlux.Settings.exe') / ProcessClose 同名)。
# i18n 用 include_str! 编译期内嵌 (唯一真源 resources/i18n.json), 故无「散资源」拷贝;
#   键数与语义一致性由 i18n 单测闸门守护 (cargo test)。
# robocopy 退出码 0-7 均为成功 (与 deploy 目标同一约定)。
buildClientReactor: fetch-fonts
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
	@pwsh -NoProfile -Command '. ./tools/lib/kf-tools.ps1; $$src=(Resolve-Path "config-ui-reactor/target/release").Path; $$dst="bin/ui"; $$code=Invoke-KfReactorStaging -Source $$src -Destination $$dst; if($$code -ge 8){Write-Error ("[FAIL] robocopy exit " + $$code); exit 1}; Copy-Item "$$src/keyflux-settings.exe" "$$dst/KeyFlux.Settings.exe" -Force; (Get-Item "$$dst/KeyFlux.Settings.exe").LastWriteTime = Get-Date; Write-Host ("[OK] reactor client -> bin/ui: " + (Get-ChildItem $$dst -Recurse -File | Measure-Object).Count + " files")'
	@pwsh -NoProfile -Command 'New-Item -ItemType Directory -Force -Path "bin/ui/fonts" | Out-Null; Copy-Item "config-ui-reactor/resources/fonts/*.ttf" "bin/ui/fonts/" -Force; Write-Host "[OK] bundled fonts -> bin/ui/fonts: " + (Get-ChildItem "bin/ui/fonts" -File).Count + " files"'
	# 🔴 后端 settings.exe 也必须落 bin/ (2026-10-07 补): 它是 `sync-out` 白名单要推给部署树的
	#    暂存副本 (bin/settings.exe 被 .gitignore, 非入库)。此前本地**没有任何目标生产它** ——
	#    release.yml 有显式 `Copy-Item ... settings.exe bin/` 一步, 本地缺 ⇒ 它会悄悄变旧并被
	#    推上部署树 (实测停在 17:24 旧构建 8A66F100, 而当时 target/release 已是 CB43276B)。
	# 🔴 复制后必须刷新 mtime（2026-12-13 补）：check-freshness 判「staged 产物是否旧于 HEAD」，
	#    用的是文件 mtime。但 cargo 增量构建**不重写**未变化的产物，Copy-Item 又**保留源 mtime**
	#    ⇒ reactor 源码没改时，bin/settings.exe 的 mtime 会一直停留在上一次真正重编的时刻，
	#    于是每提交一次代码（哪怕只改别的 crate）check-freshness 就假红一次。
	#    这里显式把 mtime 设成本次构建时间，让判据重新对准它想问的问题：
	#    「这份产物是不是代表当前源码」—— 是，因为它刚刚被这个目标处理过。
	@pwsh -NoProfile -Command 'Copy-Item "config-ui-reactor/target/release/settings.exe" "bin/settings.exe" -Force; if(!(Test-Path bin/settings.exe)){Write-Error "[FAIL] missing bin/settings.exe"; exit 1}; (Get-Item "bin/settings.exe").LastWriteTime = Get-Date; Write-Host ("[OK] settings.exe (CLI/backend) -> bin/  md5=" + (Get-FileHash bin/settings.exe -Algorithm MD5).Hash)'
	@test -f bin/ui/KeyFlux.Settings.exe || (echo "[FAIL] missing bin/ui/KeyFlux.Settings.exe"; exit 1)

copyFiles:
	@test -f launcher/target/release/KeyFlux.exe || (echo "[FAIL] missing launcher/target/release/KeyFlux.exe -- run: make launcher"; exit 1)
	rm -f -r $(folder)
	mkdir $(folder)
	mkdir $(folder)/shortcuts

	rm -f -r bin/site
	cp -r site-assets bin/site

	cp -r data $(folder)/
	cp -r bin $(folder)/
	cp -r tools $(folder)/
	# 🔴 2026-12-13 修：此前这里是 `cp KeyFlux.exe` —— 拷的是**仓库根那份 AHK 壳**
	#    （2026-09-12 入库，含内嵌 .ahk 字符串，1.37 MB）。AHK 引擎已于 2026-12-01 退场，
	#    那个壳在新包里根本跑不起来；而真正的 Rust 启动器是 launcher/ 的产物（322 KB）。
	#    改为从构建产物取，与 sync-out 的口径一致（那边一直是 launcher/target/release）。
	cp launcher/target/release/KeyFlux.exe $(folder)/


rust-plugins:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/build_plugins.ps1

check-plugins-rust:
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo test --manifest-path plugins/Cargo.toml --workspace --quiet'

build: sync-templates buildClientReactor rust-plugins launcher copyFiles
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
#   check-texttypes 才在 GenerateAHK 处报一句含糊的失败, 分不清是「部署树没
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
	@# 🔴 判据与 sync-plugin-mirror **同源**：都走 devtools 的 list_plugin_dirs。
	@#   此前是 `diff -rq plugins/examples data/plugins` 全目录比对，会把「无 plugin.json
	@#   的目录」「ID 非法的目录」也算差异 ⇒ sync 只同步合法插件，check 仍报红，口径分叉。
	@#   详见 devtools/src/sync_plugins.rs 的 list_plugin_dirs 文档。
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-plugin-mirror'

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
	@# 🔴 插件 ID 由 devtools 动态枚举，**Makefile 里不写死任何 ID**。
	@#
	@#   历史问题（2026-12-03 实测）：此处曾硬编码 @("everything_search","quick_switch")，
	@#   而 check-plugins-mirror 是 diff 全目录比对 ⇒ 新增第三个插件后 check 报红，
	@#   但本条修复命令不处理它，反报 "mirror still out of sync" —— 死锁，无路可走。
	@#
	@#   枚举规则（含 plugin.json + ID 合法）在 devtools/src/sync_plugins.rs 的
	@#   list_plugin_dirs，与 check 目标同源，口径不可能再分叉。
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; $$ids = @(cargo run --quiet --release --manifest-path devtools/Cargo.toml -- list-plugin-dirs 2>&1); if ($$LASTEXITCODE -ne 0) { Write-Error "[FAIL] list-plugin-dirs failed"; exit 1 }; foreach ($$id in $$ids) { $$id = $$id.Trim(); if (-not $$id) { continue }; $$s = Join-Path "plugins/examples" $$id; $$d = Join-Path "data/plugins" $$id; robocopy $$s $$d /MIR /NFL /NDL /NJH /NJS | Out-Null; if ($$LASTEXITCODE -ge 8) { Write-Error ("[FAIL] robocopy " + $$id + " exit " + $$LASTEXITCODE); exit 1 }; Write-Host ("[ok] " + $$id + " -> data/plugins") }'
	@# 同步后再用同一判据复核一遍 —— 防止 robocopy 静默失败。
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- check-plugin-mirror'
# # deploy-panel: guarded manual deploy of the settings panel (probe-marker gate +
# cargo-gates single source + staging + prod hash gate + relaunch). Replaces the
# error-prone hand-rolled chain; -SkipGates skips fmt/clippy/test but never the marker gate.
deploy-panel:
	MSYS_NO_PATHCONV=1 pwsh -NoProfile -ExecutionPolicy Bypass -File tools/deploy_panel.ps1

.PHONY: deploy-panel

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
check: sync-templates check-freshness check-texttypes check-plugins-mirror check-vendor check-vendor-patch check-kf-log check-kf-win check-command-input check-engine check-plugins-rust sync-plugins | check-deploy-tree $(OUT_DIR)
	@mkdir -p "$(DEPLOY_DIR)/bin"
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
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --offline --manifest-path kf-core/Cargo.toml --bin abbr_reconcile -- "$(CHECK_CONFIG)" "$(DEPLOY_DIR)/data/_abbr_plan.json"'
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
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project kf-log -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project kf-win -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project config-ui-reactor -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project command-input -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -NoTest -Project devtools -EnvScript config-ui-reactor/env.ps1
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/unsafe-audit.ps1

# unsafe-audit: 自有 crate 的 unsafe 块计数闸门 (vendor/ 与 target/ 不计)。
#   基线 tools/unsafe-baseline.json；只降不升。确有下降时用 -WriteBaseline 重录。
unsafe-audit:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/unsafe-audit.ps1

# check-command-input: command-input 三闸门 (fmt --check / clippy -D warnings / test)。
#   由来 (2026-10-09): 该 crate 装着全部 Win32 unsafe 并产出正式发布的
#   bin/KeyFlux-CommandInput.exe, 但 CI 与本地**都没有任何闸门** (cargo-gates 此前硬编码
#   config-ui-reactor) —— 闸门覆盖漏洞。现纳入 `check` 与 `command-input` 构建前置。
# check-kf-log: 日志底座三闸门 (2026-12-15 补)。
#   由来：kf-log 是 kf-engine/command-input/launcher/config-ui-reactor 的 path 依赖，
#   却一度没有任何门禁 —— 它坏掉时四个下游全部编译失败，而 CI 只会在下游报红。
check-kf-log:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project kf-log -EnvScript config-ui-reactor/env.ps1

# check-kf-win: Win32 安全封装层三闸门 (fmt --check / clippy -D warnings / test)。
check-kf-win:
	@pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project kf-win -EnvScript config-ui-reactor/env.ps1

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
sync-plugins: rust-plugins | $(OUT_DIR)
	@pwsh -NoProfile -ExecutionPolicy Bypass -Command 'if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { . ./config-ui-reactor/env.ps1 }; cargo run --quiet --release --manifest-path devtools/Cargo.toml -- sync-plugins -OutDir "$(OUT_DIR)"'

# sync-out: 把编译产物同步到 OUT_DIR (robocopy 退出码 0-7 均为成功)
# 守卫 ① 「部署树已就绪」(check-deploy-tree): 见该目标注释 —— 防止 OUT_DIR 写错后在别的
#   地方静默造出一棵新树, 或把产物同步到不存在的部署树上。
# 守卫 ② 「引擎已停止」: 覆盖 bin/*.exe / bin/ui 之前必须先确认引擎与命令框 exe 未在运行。
#   🔴 2026-12-13 修「sync-out 卡死」：本目标下面三条 robocopy（templates / site / bin-ui）
#      此前**都没带 /R /W**，用的是 robocopy 默认 `/R:1000000 /W:30` —— 遇到被占用的目标文件
#      就是「重试 100 万次、每次等 30 秒」，表现为 make 挂十几分钟不结束（实测复现：锁住目标文件
#      后默认参数 20 秒仍不返回；加 /R:2 /W:1 后 2.5 秒返回 exit=8 明确报错）。
#      三条都已补 `/R:2 /W:1`，与下面白名单那条口径一致。
#   🔴 实测经验 (2026-09-30): robocopy 遇到被独占打开(运行中 exe 自锁)的目标文件**不报错,
#      而是无限重试**(默认 /R:1000000 /W:30 ≈ 每次等 30 秒), 表现为 make 卡死而非失败 ——
#      与本文件其它「失败即失败」的闸门语义完全相反, 只能靠前置检测兜住。
#   🔴 命令框 exe 例外 (/XF, 2026-10-07): `bin/KeyFlux-CommandInput.exe` **不参与**本步同步。
#      它是自研 Rust 产物 (command-input/, 开源), 由 `make command-input` 收编到仓库供打包;
#      部署树那一份是同一源码的构建, 由人工复制。此前白名单里的 '*.exe' 会用仓库副本覆盖
#      部署树 (实测把部署树命令框回退), 且随后 `patch-commandinput` 必失败 (哨兵不符, 见下)
#      ⇒ make 在**破坏之后**才中断。/XF 后该路径整体消失, keycap patch 亦无重施必要。
sync-out: sync-plugins | check-deploy-tree $(OUT_DIR)
	# 🔴 先停掉**面板与后端**（2026-12-13 补）：
	#    `settings.exe` 是引擎拉起的后端服务，运行时会锁住部署树的 bin/settings.exe；
	#    面板 KeyFlux.Settings.exe 锁着 bin/ui。两者都不在 Assert-KfEngineStopped 的名单里
	#    （它只管主程序），于是 robocopy 写目标时被占用 —— 实测表现为 settings.exe 静默不同步，
	#    面板每次都要手工补拷。这两个进程停掉是安全的：引擎下次唤起会自己重建。
	@pwsh -NoProfile -Command 'Stop-Process -Name settings,KeyFlux.Settings -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500'
	# 🔴 启动器落在部署树**根目录**（用户双击的就是它），不是 bin/。
	#    bin/ 的 '*.exe' 白名单 robocopy 碰不到根目录，所以单独一条。
	@test -f launcher/target/release/KeyFlux.exe || (echo "[FAIL] 先跑 make launcher"; exit 1)
	# 🔴 2026-12-13：这些产物已从仓库移出（.gitignore），新 clone 上没有。
	#    不检查就会走到下面的白名单 robocopy —— 它按 `*.exe` 匹配，源文件不存在时
	#    **静默跳过并返回 0**，部署树于是留着一份旧的或干脆没有，而 make 报成功。
	@test -f bin/kf-engine.exe || (echo "[FAIL] missing bin/kf-engine.exe -- run: make kf-engine"; exit 1)
	@test -f bin/font/font.ttf || (echo "[FAIL] missing bin/font/font.ttf -- run: make fetch-fonts"; exit 1)
	MSYS_NO_PATHCONV=1 cp launcher/target/release/KeyFlux.exe $(OUT_DIR)/KeyFlux.exe
	@pwsh -NoProfile -Command '. ./tools/lib/kf-tools.ps1; Assert-KfEngineStopped; Write-Host "[ok] engine not running: bin/*.exe can be overwritten"'
	MSYS_NO_PATHCONV=1 robocopy bin/templates $(OUT_DIR)/bin/templates /MIR /R:2 /W:1 /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	MSYS_NO_PATHCONV=1 robocopy site-assets $(OUT_DIR)/bin/site /MIR /R:2 /W:1 /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	MSYS_NO_PATHCONV=1 robocopy bin/ui $(OUT_DIR)/bin/ui /MIR /R:2 /W:1 /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	# 文件模式必须加引号: 否则在 make 工作目录(仓库根)被 shell 展开, *.exe 会变成根目录下的 KeyFlux.exe,
	# 导致 bin/settings.exe 等永远同步不到部署目录 (历史遗留缺陷)
	# 同步白名单: 只复制源码树里真实存在的产物类型。**不**含 *.ahk ——
	# 仓库已无 AutoHotkey 源码，产物由 settings.exe GenerateAHK 直接在部署树生成。
	# 🔴 `*.wav` 必须在内（2026-11-30 补）：命令框的四条音效在 `bin/sound/*.wav`，
#   而 `sound_file()` 按 `exe 目录\sound\<name>` 解析。白名单漏了 wav ⇒
#   整个 sound 目录不会被复制 ⇒ `SND_NODEFAULT` 下 PlaySoundW 静默失败 ⇒
#   弹出/关闭/打字/退格**四个音效全哑**，且编译期毫无提示。
#   这正是「音效 bug 修了好几次总复发」的一半原因：代码改对了，文件没部署过去。
	# 🔴 2026-12-13 修真凶：这一行**此前没有 tab 前缀**，从来就不是 make 的 recipe 行，
	#    于是 bin/*.exe（含 settings.exe）**从来没有被 sync-out 同步过** —— 面板走的是
	#    上面那条 bin/ui 的 /MIR，后端则一直停在旧构建，每次都要手工 Copy-Item。
	#    旁边那段「文件模式必须加引号」的注释描述的是同一行的另一个历史 bug（缺引号被
	#    shell 展开），两处都修好后这行才真正生效。
	# 🔴 2026-12-13 补 `/S`：robocopy **默认不递归子目录**（实测这条命令统计到 `Dirs: 1`，
	#    只扫 bin/ 这一层）。于是 `bin/sound/*.wav`、`bin/font/*` 这些子目录里的文件从来不归
	#    这条命令管 —— 上面「*.wav 必须在内」那段注释描述的修复，其实只覆盖 bin/ 根目录的 wav。
	#    实测部署树缺 `bin/font/LICENSE-JetBrainsMapleMono.txt` 即由此而来（其它子目录的文件是
	#    历史上手工复制过去的，不是这条命令的功劳）。加 /S 后与「把 bin 当整体产物树同步」的
	#    意图一致；ui/ 已有单独的 /MIR，重复复制无害。
	#    同时把 `*.ttf` 补进白名单：`bin/font/font.ttf` 是命令框 exe 按**相对路径**取的
	#    唯一字体源，漏同步会让部署树回落到系统字体（而仓库侧一切正常，很难发现）。
	MSYS_NO_PATHCONV=1 robocopy bin $(OUT_DIR)/bin '*.exe' '*.ps1' '*.txt' '*.dll' '*.wav' '*.ttf' /S /XF KeyFlux-CommandInput.exe /R:2 /W:1 /NFL /NDL /NJH /NJS; [ $$? -le 7 ]
	# 🔴 后端 settings.exe 再**显式补一条 + 自校验**（2026-12-13 补）：
	#    上面那条 robocopy 是白名单批量复制，一旦目标被占用它会**静默跳过**该文件
	#    （/NFL /NDL /NJS 把提示全关掉了，看起来像成功）。实测连续两次部署后面板是新的、
	#    后端却停在旧构建，每次都要手工 Copy-Item —— 那条静默路径就是根因。
	#    这里单独 cp 一次并断言存在，让「后端没更新」变成显式失败而不是静默。
	MSYS_NO_PATHCONV=1 cp bin/settings.exe $(OUT_DIR)/bin/settings.exe
	@test -f $(OUT_DIR)/bin/settings.exe || (echo "[FAIL] missing $(OUT_DIR)/bin/settings.exe"; exit 1)
	@pwsh -NoProfile -Command 'Write-Host ("[ok] backend settings.exe -> deploy  md5=" + (Get-FileHash "$(OUT_DIR)/bin/settings.exe" -Algorithm MD5).Hash)'
	# 🔴 命令框**不在** sync-out 的同步范围内（上面 /XF 排除，理由见注释），所以这里必须
	#   主动把「仓库那份是不是当前源码的构建」报出来 —— 否则它会像 2026-12-13 那样停在两个
	#   月前的版本，而 release.yml 的 `cp -r bin` 会把它原样打进发布包。
	#   只告警不失败：sync-out 的职责确实不含命令框，让整条部署因它中断反而逼人绕过。
	@pwsh -NoProfile -Command '$$b="bin/KeyFlux-CommandInput.exe"; $$t="command-input/target/release/keyflux-command-input.exe"; if ((Test-Path $$t) -and (Test-Path $$b) -and ((Get-FileHash $$b).Hash -ne (Get-FileHash $$t).Hash)) { Write-Host "[warn] command-input staged != built -- run: make command-input (release.yml packs bin/ as-is)" }'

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
#   🔴 2026-12-13 补 `command-input` 前置：
#   此前 deploy 的前置里**没有** command-input，而 sync-out 又用 /XF 把命令框排除在同步之外 ⇒
#   两条路都不更新仓库的 bin/KeyFlux-CommandInput.exe，它停在 2026-10-31，而 command-input/
#   源码此后有 26 个提交。后果是 release.yml 的 `cp -r bin` 会把**两个多月前的命令框**打进发布包
#   （verify-deploy 的 leg C 一直能报 STALE，但没人跑它，也没挂进任何主链路）。
#   加上它之后，`make deploy` 会先重建命令框并收编到 bin/，再同步其余产物。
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
deploy: buildClientReactor kf-engine launcher command-input check sync-out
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

.PHONY: sync-templates buildClientReactor copyFiles upload build check check-texttypes check-plugins-mirror check-vendor check-vendor-patch check-kf-log check-kf-win check-command-input check-engine sync-plugin-mirror analyzers unsafe-audit lint sync-out sync-plugins patch-commandinput check-commandinput-patch command-input kf-engine launcher out deploy verify-deploy check-freshness check-upstream check-deps parity api-parity check-deploy-tree