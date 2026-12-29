# Rust Clash 开发技术文档（fork 维护手册）

> 本文档面向后续接手的 AI / 程序员，记录本 fork（`xlikuai/Rust-Clash`，分支 `margaret`）
> 相对上游 [Fu021/Clash-of-Rust](https://github.com/Fu021/Clash-of-Rust) 的全部改动、
> 构建方式、关键落点、已知限制与验收方法。
> 使用者视角的操作说明见 [使用手册](rust-clash-user-manual.md)。
>
> 基线：上游 `0.7.7-dev.11.direct-latency`（提交 `e70ba931`）。
> 最后一版构建：GitHub Actions run `52234102398`（head `5be229c2`，portable 数据目录版），
> artifact `Rust-Clash-portable`（76,360,573 B，保留至 2027-01-11）。
> 此前 run `52152440300`（head `20fdd3b6`）为使用者 2026-12-28 实机确认可用的
> CPU/内存平衡版；最后一版在其上只加 portable 数据目录判定（§4.12）。
> 许可证沿用上游 GPL-3.0-only（部分 IP 检测代码 AGPL-3.0），见仓库 `LICENSE`。

## 1. 定位与形态

- 本 fork 只交付 **Windows x64 便携版**（portable zip，解压即用，无安装器、无 CLI）。
- 数据目录在软件目录内（`data\`）。判定顺序（`Store::default_root`，
  `crates/client-core/src/config/mod.rs`）：环境变量 `CLASH_OF_RUST_DATA_DIR`
  （`start.bat` 设置）> portable 标记检测（exe 旁有 `start.bat`、
  `data\settings.json`/`profiles.json`，或 fork exe 名 + `resources\`）
  > 上游默认 `%LOCALAPPDATA%\clash-of-rust\ClashOfRust\data`。
  直接双击 exe、开始菜单快捷方式、开机自启、通知激活都不带环境变量，
  靠标记检测落到 exe 旁 `data\`；早期版本无检测时直启 exe 会在 AppData
  建一整套数据，升级后若 portable `data\` 无 `settings.json` 会自动从
  AppData 旧目录迁移拷贝（不覆盖已有文件、不删旧目录，确认无误后手动删
  `%LOCALAPPDATA%\clash-of-rust` 与 `%APPDATA%\clash-of-rust`）。
  通知图标在 `data\notifications\app.png`。开始菜单快捷方式
  （`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Rust Clash\`）是
  Windows 任务栏/通知身份要求，保留。TUN 模式例外，见 §4.6。
- 构建在 GitHub Actions 云端完成（本地无 MSVC 工具链要求），见 §3。
- 产品名 **Rust Clash**：主程序 `Rust Clash.exe`、界面进程 `Rust Clash UI.exe`、
  TUN launcher 保留内部名 `clash-tun-launcher.exe`（牵涉已注册服务的受保护副本同步路径，勿改名）。
- **严禁提交**：个人订阅 YAML、节点信息、token、API key、现场日志、截图中的个人数据。
  仓库只放代码与文档；订阅文件只存在于使用者本机。

## 2. 项目结构（上游原有，未重构）

Rust workspace（edition 2024，Slint `=1.19.1` 软件渲染，工具链锁定 Rust 1.100.1 MSVC）：

| 路径 | 职责 |
|---|---|
| `crates/client-core` | 核心逻辑：配置生成、controller（mihomo API）、规则、订阅模型、更新元数据 |
| `crates/client-runtime` | 运行时引擎：内核进程管理、TUN 租约、平台层（通知/服务/系统代理）、订阅事务 |
| `crates/client-ui` | Slint UI 定义（`ui/pages/*.slint` 等）与 UI 状态 |
| `crates/desktop-protocol` | 宿主进程 ↔ 界面进程协议（版本化，改字段须升版本） |
| `crates/desktop-shell` | 桌面宿主外壳 |
| `crates/mobile-ffi` | 移动端 FFI（本 fork 不构建，但改共享接口时须保持编译） |
| `apps/desktop` | 桌面宿主进程（托盘、后台、拉起 UI）；二进制原名 `clash-of-rust` |
| `apps/desktop-ui` | 界面进程；二进制原名 `clash-desktop-ui`，关窗即退出释放内存 |
| `apps/cli` | `cor` 命令行（本 fork **不编译、不打包**，代码保留便于 rebase） |
| `apps/android` / `apps/ios` | 移动端（不构建；共享改动需顾及） |
| `resources/` | 图标、主题素材、Geo 数据种子等 |
| `scripts/prepare-resources.py` | 构建期下载并校验 mihomo 内核与 Geo 数据库到 `bundle/resources` |
| `docs/` | 上游文档（`development.md`、`subscriptions.md` 等仍为权威参考） |
| `vendor/` | winit、slint-android-activity 的 vendor patch |

进程模型：宿主进程常驻（托盘/后台，关窗约 20 MiB），界面进程开窗时拉起、关窗退出；
mihomo 内核为独立进程，普通模式以当前用户运行，TUN 模式由 Windows 服务以 SYSTEM 运行（见 §4.6）。

上游开发约束见仓库根 `AGENTS.md` 与 `docs/development.md`（平台编译边界、FFI/特权边界、
按改动选择验证等），本 fork 继承之；与本文冲突时以使用者当次指令为准。

## 3. 构建 workflow

文件：`.github/workflows/build-windows.yml`（本 fork 新增，上游全量 CI / release workflow 不要在本 fork 运行）。

- 触发：push 到 `margaret` 分支，或手动 `workflow_dispatch`。并发组同分支取消旧构建。
- 环境：`windows-latest`，Python 3.15（`PYTHONUTF8=1`），Rust `1.100.1-x86_64-pc-windows-msvc`，
  `Swatinem/rust-cache` 缓存（key 含 `Cargo.lock` 哈希）。权限仅 `contents: read`，无 secrets。
- 步骤：
  1. `cargo build -p clash-of-rust -p clash-desktop-ui --release --locked --bins`（不编 CLI）；
  2. `cargo test -p clash-client-core -p clash-client-runtime --release --locked`，
     跳过一个上游不稳定的下载类测试
     `oxidepath::tests::downloads_verifies_updates_and_preserves_old_binary_on_checksum_failure`；
  3. `python scripts/prepare-resources.py --system windows --arch x64` 准备 mihomo + Geo；
  4. 组装 `dist/Rust-Clash-portable/`：`Rust Clash.exe`、`Rust Clash UI.exe`、
     `clash-tun-launcher.exe`、`resources/`、`LICENSE`、`start.bat`，打 zip 并生成 `.sha256`；
  5. 上传 artifact `Rust-Clash-portable`，保留 14 天。
- 与上游差异说明：去掉了多平台构建快照冻结步骤（`build_inputs.py resolve` 在 Windows 上有
  CRLF 哈希问题，单平台构建不需要）；`cargo --locked` 锁定依赖。
- 首次冷构建约 21 分钟，缓存命中后数分钟。exe 未签名（与上游 Windows 构建一致），
  使用者下载后需右键 zip 属性「解除锁定」。
- 本地构建（可选）：Windows + VS2022 MSVC + Rust 1.100.1 + Python 3.11+，
  命令同 workflow；Linux 交叉编译到 Windows MSVC 目标不可行（大量原生 Windows 代码）。

## 4. Patch 清单（相对上游基线，逐项）

提交按时间顺序列出；同一主题的后续修复合并叙述。`git log e70ba931..margaret` 可复核。

### 4.1 代理组按 YAML 定义顺序（`d5b7cb84`）

- 问题：上游组顺序为字母序 + 活跃链置顶，YAML `proxy-groups` 定义顺序被丢弃
  （mihomo `/proxies` 反序列化进 `BTreeMap`），中文组名按 Unicode 码点排，切换节点顺序跳动。
- 改法：顺序源取渲染后的 `runtime/config.yaml` 中 `proxy-groups` 列表，贯穿
  runtime 快照 → desktop-protocol → 桌面呈现；未列出的组保持原序排在后面；
  GLOBAL 在全局模式置首、非全局沉底；组内节点排序（原序/延迟升降/自然名）不变。
- 活跃组置顶已移除（稳定顺序优先）。Android 传空顺序表，仍为字母序（已知限制）。

### 4.2 连接页「已关闭」tab，保留 3 分钟可看详情（`abb37d15`、`38779448`）

- 原理：mihomo 只报活跃连接；连接页打开时每秒采样全量 `/connections`，
  与上一帧按 id diff，消失者即刚关闭，记录地址/规则/代理链/流量/关闭时间/进程。
- 保留 **3 分钟**（初版 30 秒，使用者反馈太短后改），最新在前，复用搜索与分页，
  隐藏关闭按钮与速率列，有计数文案与清空按钮；行可点击打开与活跃相同的详情面板
  （数据为最后采样值，详情中隐藏「关闭连接」按钮，`connection-detail-closed` 标记）。
- 只在连接页打开时采样，不做后台全量轮询，保住关窗低内存设计。
  代价：页面未打开时关闭的连接看不到；亚秒级短连接可能漏记；最终流量为最后采样值。
- desktop-protocol 版本因此 38 → 39。

### 4.3 规则类型中文说明（`968d9de2`）

- 18 种规则类型（DOMAIN、DOMAIN-SUFFIX、DOMAIN-KEYWORD、DOMAIN-REGEX、GEOSITE、GEOIP、
  IP-CIDR、IP-CIDR6、IP-ASN、SRC-IP-CIDR、SRC-PORT、DST-PORT、NETWORK、IN-PORT、IN-TYPE、
  RULE-SET、DSCP、MATCH）下拉显示「中文说明 + 关键字」，存储仍为英文关键字。
- 落点：Slint 映射 + 桌面/移动端 Select 的 display-value 接线 + 英文 `.po` 补齐；
  附带输入占位示例与 `no-resolve` 说明。纯文本层，无逻辑/存储影响。

### 4.4 本地订阅更新与 provider 缓存失效

（`16aed6ba`、`e60ee39e`、`620890d9`、`b2a18ca2` 及修复 `29035230`/`0aefb7dc`/`a9b056e8`/`fb7d1223`）

- 背景：上游导入本地 YAML 时拷贝内容到 `data/profiles/<uuid>.yaml`，原路径仅为元数据，
  「更新」按钮对本地订阅置灰，替换原文件不生效。
- 改法一：放开本地订阅更新——重读原文件，走既有校验/事务重载/失败回滚链路
  （桌面与移动端；builtin 订阅仍置灰）。外部编辑器按钮未做。
- 改法二（更新后代理组不刷新三连修）：
  1. reload 后强制刷新全部 proxy/rule provider（`PUT /providers/{proxies|rules}/{name}`，
     controller 新增 `update_provider`），**并行**执行（串行时多个 provider 逐个叠加
     15 秒超时，UI 长时间像冻住）；每个 provider 记录成败与耗时，日志分段输出
     「订阅更新分段：内核校验 Xms / 内核重载 Yms / provider 刷新… / 代理组核对 Wms」。
  2. 成员级核对：payload 中每组内联 `proxies:` 成员必须出现在内核 `/proxies` 该组 `all` 中，
     缺失按重载失败回滚报错（只查组名存在会假通过）。proxy provider 刷新失败同样
     报错回滚，不再假成功；rule provider 失败只记日志。
  3. **provider 缓存文件失效（真凶）**：mihomo http provider 缓存在
     `data/runtime/providers/*.yaml`（或声明的 `path:`、默认 `proxy-providers/<name>.yaml`），
     `interval` 未到期时跨 reload、跨重启直接读缓存，订阅更新只 reload 不失效，
     代理组永远是旧节点；TUN 快照还会把缓存回写带回。修复：订阅更新时
     （运行中 reload 前、内核未运行时同样）删除 payload 声明的全部 http provider 缓存，
     内核启动时删除早于 profile 拷贝修改时间的缓存，且在 TUN 快照复制之前；
     file/inline provider 是源文件不删；越出 runtime 目录的路径不碰；删除逐个记日志。
- 附带：活动订阅在内核未运行时更新也落盘 `runtime/config.yaml`；无活动订阅时新导入
  成为活动订阅走 active 路径；桌面更新/导入/切换订阅的回包 poll Proxies scope，
  携带最新代理组快照；reload 超时 8 秒 → 30 秒。

### 4.5 测速结果保留（`793378b4`、`08c882d3`）

- 问题：组测速后选中节点，延迟显示全变「未测速」且排序混乱（上游既有逻辑）。
- 根因两处：选中回包被误判为外部变更而 `node_delays.clear()` + 取消测速；
  更前面 `dispatch_scope` 对 Select 动作先调用 `reset_network_results()`。
- 改法：回包带 `selected_node` 时不清空、不取消；Select 从重置名单移除。
  回归测试 `selecting_a_node_keeps_measured_delays` 及 dispatch 路径测试。

### 4.6 TUN 租约、快照清理与受保护目录改名

（`72ab9460`、`5a0bf811`、`63b790c1`、`aa0c98d8`）

- 设计背景（上游）：TUN 内核以 SYSTEM 运行，不能读普通用户可写的配置/规则，
  启动时把整个 runtime 目录（约 37 MB，主要 Geo）复制为受保护快照
  `C:\Program Files\Rust Clash Network\runtime\core-*`（ACL 锁定 SYSTEM/管理员，
  上限 512 MiB），mihomo 以快照为目录运行；共享一份不安全，勿改。
- 快照清理：取得租约锁后清扫残留 `core-*`；显式关闭快照带重试与失败日志
  （上游临时目录析构失败静默忽略、无启动清扫，异常退出会累积）。
- 离开 TUN 即删：切系统代理/关闭代理时主动结束特权租约、重启为普通用户内核
  （保留模式与节点选择，失败回滚恢复 TUN 内核）；桥接→服务优雅停止协议
  （stdin 通知 → 服务停内核、回写缓存、删快照后回确认），切换返回时快照已删；
  GUI 崩溃时 stdin EOF 触发同一清理；降级标记防事务中途重启悄悄重回特权租约。
- **系统代理修复（重要教训）**：曾为省等待在停内核时跳过 `tun.enable=false` 补丁、
  硬杀服务内核，mihomo 没机会拆 auto-route 路由/DNS hijack/防火墙规则，
  残留毒化出站——系统代理不通且测速全灭。现恢复：停前先 patch 关 TUN 并等确认，
  再结束租约。附带启动探针做 mixed-port 真实 TCP 连接验证；
  系统代理 owned 判定核对端口，journal 指向旧端口时重写注册表。
- 目录/服务改名：受保护目录 `C:\Program Files\Rust Clash Network`，
  服务名 `RustClash.Network`（显示名 Rust Clash Network），管道名同步。
  迁移自动完成：新版首次进 TUN 或切内核弹一次 UAC，装新目录/新服务并停删旧服务
  `ClashOfRust.Network` 与旧目录；TUN 模式中迁移会短暂断网，属正常。
- 进 TUN 提速：跳过重复 `mihomo -t` 配置校验（已由目标内核校验时）、
  快照文件 4 路并行复制、服务进程内缓存内核校验结果（同路径/长度/mtime/摘要），
  每次进 TUN 不再哈希 66 MB 内核。

### 4.7 内核（mihomo）切换（`bf865c9d`、`63b790c1`、`08c882d3`）

- 背景：多版本内核管理为上游 dev 功能（下载/校验/热重启/恢复内置/TUN 副本同步）。
  下载的内核在 `data/cores/mihomo/<tag>/`，每版约 60 MB，无自动上限，需手动删旧版。
- 切换失败修复：换新内核后开启 TUN 要拆建虚拟网卡改路由，`PATCH /configs`
  超过普通控制接口 8 秒超时被误判失败整条回滚。改 TUN 切换 PATCH 给 30 秒，
  超时再轮询 `/configs` 最长 20 秒确认实际生效，生效则继续用新内核。
  后续优化为 patch 在途并发轮询，生效即返回；内核操作加 working 状态与进度提示。
- 提速：同一份 66 MB 内核原被反复全量哈希/校验（`-v`、`mihomo -t`、同步副本哈希、
  verify 哈希、重启再校验）。现重启跳过重复校验、同步去掉冗余 verify 哈希、
  迁移/修复直接装目标内核不再先装内置再替换、日志分段（校验中→同步受保护内核→重启中）。
  横幅进度条仍为动画式，非真实百分比。
- 切换时弹一次 UAC 同步受保护副本，批准后等待完成，勿中途关软件；无需重注册 TUN 服务。

### 4.8 设置页简化与更新通道（`1118fe69`）

- 删除设置页顶部「帮助 / 官网使用指南」整块；更新区只剩当前版本 +
  「查看 Release」+ Geo 数据（保留）；去掉预发布开关、检查更新/下载安装按钮、
  自动检查更新间隔行。
- 更新通道整体改指本 fork：`crates/client-core/src/update/metadata.rs` 的
  RELEASES/API 与 `crates/client-runtime/src/update/discovery.rs` 的 LATEST_URL
  改为 `xlikuai/Rust-Clash`，避免 portable 自构建版被官方安装包覆盖。
  fork 暂无 Release，查不到更新属正常。移动端设置页未动。

### 4.9 改名 Rust Clash、RC 图标与任务栏身份

（`f6e54ab8`、`5ae8c12d`、`33b93357`）

- 打包改名：`clash-of-rust.exe` → `Rust Clash.exe`，`clash-desktop-ui.exe` → `Rust Clash UI.exe`
  （workflow 组装阶段改名，`start.bat` 同步带引号路径；宿主拉起 UI 的名称已同步）。
  FileDescription/ProductName/OriginalFilename/CompanyName、窗口标题、托盘提示、
  侧栏字标、通知显示名、开始菜单快捷方式全部同步 Rust Clash。
  覆盖旧版时旧 `clash-of-rust.exe`/`clash-desktop-ui.exe` 需手动删，避免混目录。
- 新图标：深青圆角底 + 锈橙「RC」字母（底部琥珀点），多尺寸 ico（16–256）嵌入两 exe；
  UI exe 补图标与版本资源；托盘 RC 图保留状态色（普通深青、系统代理琥珀、TUN 绿色）；
  侧栏品牌图标不再用季节主题图，字标为 Rust Clash 文字（季节字标图片曾漏改，注意
  pack-wordmark 路径）；README 字标 svg 同步。
- Win10 任务栏白纸修复：图标资源本身正常，白纸出在任务栏身份层——UI 进程 AUMID
  原为上游 `org.clashofrust.desktop`，任务栏按 AUMID 匹配开始菜单快捷方式取图标，
  旧身份可能匹配到失效快捷方式。改 AUMID 为 `org.rustclash.desktop`
  （`crates/client-runtime/src/platform/notification/windows.rs`），启动时（窗口创建前）
  即注册通知身份与开始菜单快捷方式，显式 `SetIconLocation(exe, 0)` 并设工作目录，
  注册表 IconUri 每次启动刷新。旧白纸固定项需使用者右键取消固定后重新固定。

### 4.10 代理组默认收拢（C 档）与连接进程（`487c5b56`）

- 收拢：`crates/client-core/src/rules/active_route.rs` 的 `group_expanded()` 去掉
  活跃链自动展开，默认全收拢，只保留搜索时前几个匹配组展开；手动展开/收拢
  会话内记忆（切页面、内核停止不清空），选中节点不清除手动状态、不强制展开；
  组标题行仍显示当前选中节点。未做跨重启持久化（B 档未选）。
- 连接进程：上游运行时配置强制 `find-process-mode: off`。新增设置
  `connection_process` 默认开（设置页「常规」开关「连接显示进程」），开时写 `always`、
  关时 `off`（订阅写什么都被覆盖），切换触发配置重载；应用规则的 `strict`
  不再降级已请求的 `always`（strict 只在有 PROCESS-NAME 规则时才查，等于没开）。
  进程名拼连接行主机列第二行（活跃/已关闭一致，如 `WeChat.exe · tcp · 时间`），
  查不到不显示；搜索支持进程名；详情面板进程行随之有值。
  设置字段已登记 READABLE/MUTABLE 清单，英文翻译已补。
- 限制：显示 exe 名而非应用名（浏览器子进程、svchost 等看不懂属通病）；
  UDP 短连接、已退出进程可能查不到显示「—」；每条新连接一次进程表查询，
  几千连接频繁新建时有额外 CPU，可关开关。

### 4.11 UI CPU / 内存优化历程（多轮，含教训）

使用者实机数据驱动（Win10，窗口 985×693）；上游官方版对照约 CPU 8% / 内存 430 MB 常驻。
CPU/内存最终状态（run `52152440300`，最后一版 `52234102398` 沿用）使用者确认可用：静默约 0.5% / 59 MB，
设置页约 7% / 134 MB（硬件加速开），代理页峰值明显低于此前 376 MB 且十几秒内回落。
关窗/最小化到托盘后 UI 进程退出、CPU 归零是上游双进程设计，不是 bug。

1. **工作集修剪初版（`bd45491c`、`fb88eb56`）**：翻代理页后 UI 工作集停在约
   100 MB 高水位（上游回收只优化堆、不修剪）。Windows 回收在堆优化后加
   `SetProcessWorkingSetSize(-1,-1)`（宿主/UI 共用，`crates/client-runtime/src/platform/memory.rs`）；
   失焦 5 秒、遮挡 2 秒触发。结果内存压到 16–25 MB，但 CPU 瞬间飙到 11–23%。
2. **修剪节流（`8dbbf3e0`）**：根因修剪太勤且不可取消，把活页调出、每秒重绘再
   fault 回来。全局节流 20 秒一次；工作集 ≤48 MB 只优化堆不修剪；失焦/遮挡回收
   改可取消定时器（失焦 15 秒、遮挡 10 秒，重新聚焦即取消）；切页回收 350ms→3 秒。
3. **局部重绘（`4125ad1d`、`166dd374`）**：宿主每秒帧数值必变，UI 原无条件
   `repaint::invalidate` 整窗标脏，软件渲染每秒整窗重绘主题大图/渐变/阴影。
   改为整窗失效只给切页/语言/外观/主题变化（`apps/desktop-ui/src/process.rs` 的
   paint_key 比对），普通帧靠 Slint 属性脏区局部重绘；静态页轮询 1 秒→3 秒。
   单独此轮未压住 CPU（仍 28%），因为真热点在下一项。
4. **animation-tick 真热点（`4cc678d4`）**：通知倒计时条、不确定进度条、忙碌转圈
   三处 `animation-tick()` 绑定让 Slint 每显示帧请求重绘，软件渲染 60fps 重绘
   阴影/渐变，与主题无关（白色主题同样 28%）。改定时器步进：倒计时 200ms/步
   （后放宽 500ms）、进度条与转圈 100ms/步（`crates/client-ui/ui/components/motion.slint`）；
   去掉每帧无条件 `request_redraw()`；`notice_elapsed` 量化到整秒恢复帧字节去重。
   代价：进度/转圈/倒计时略带步进感。
5. **与上游对齐平衡（`7a7a9929`、`03f50e5f`、`4c6e7d3d`、`36b3d583`）**：
   逐项 diff 结论——字体/季节主题/构建优化级别（opt-level="s"）/硬件加速默认关
   与上游一致；我们的渲染与轮询改动都是减负（上游每帧整窗失效 + 全 1 秒轮询）；
   **唯一放大项是自加的工作集修剪**：上游从不修剪，430 MB 常驻不调页所以 CPU 稳；
   我们修剪引入 fault-back 尖峰，放宽阈值后聚焦使用又不回收、峰值停 369 MB。
   平衡方案：恢复上游切页/节点减少后 350ms 回收；修剪只作高水位护栏
   （阈值 160 MB、节流 15 秒）；UI 每 15 秒周期自检（独立 `periodic_reclaim` 定时器）；
   首页/代理/规则/日志轮询 2 秒（连接页保持 1 秒速率）；软件渲染阴影模糊封顶 6px
   （硬件加速保持原设计，经 Motion 全局传标志，勿走 `state.slint` 会循环导入）；
   去掉 Focused 时整窗失效。设置页约 134 MB 不触发修剪，保 CPU。
6. **代理页峰值（`20fdd3b6`）**：代理页 376 MB 峰值活集排查——
   数据模型无罪（28 组只是字符串行，折叠组不带节点模型，离页清空）；
   季节主题图合计约 1 MB 无罪；字形/emoji 缓存是 femtovg 内部 atlas，
   Slint 1.19 无公开上限 API，无法直接封顶。放大项是图层：代理列表整体入场
   透明度动画在硬件加速下生成整列表离屏层、28 张组卡片各带模糊阴影纹理、
   列表下方全宽季节地平线图层。改法：去掉列表整体入场透明度（页面级淡入保留）、
   组卡片阴影关闭（节点卡片原本就关）、去掉代理页地平线装饰层；
   周期自检与修剪节流同步 15 秒、阈值 160 MB。
   若峰值仍冲 300 MB+，下一步是默认分页（每页 8 组）或列表窗口化——
   使用者点底部「分页显示」即可验证是否卡片实例化量主导。

后续优化注意：修剪与 CPU 是跷跷板，改阈值/频率必须双指标实机验收；
不要恢复 `animation-tick()` 高频绑定或每帧整窗失效；阴影/透明度图层在
软件渲染与硬件加速下都是成本项，新增大面积动画先评估离屏层。

### 4.12 Portable 数据目录判定与 AppData 迁移（`5be229c2`，最后一版）

问题：数据目录原先只认 `start.bat` 设置的环境变量 `CLASH_OF_RUST_DATA_DIR`。
直接双击 exe、开始菜单快捷方式、开机自启、通知激活都不带该变量，于是回落
上游默认 `%LOCALAPPDATA%\clash-of-rust\ClashOfRust\data`，整套数据
（cores/profiles/runtime/settings 等）写进 C 盘 AppData 且沿用上游文件名；
通知图标写死在 `%APPDATA%\clash-of-rust\ClashOfRust\notifications\app.png`。

改法（判定顺序见 §1）：

- `Store::portable_root_for` 做 portable 标记检测：exe 旁有 `start.bat`、
  `data\settings.json`/`profiles.json`，或 fork exe 名（`Rust Clash*`）+
  `resources\`，任一满足即数据落 exe 旁 `data\`，与启动方式无关（含单元测试）。
- 通知图标改到 `data\notifications\app.png`，不再写 Roaming。
  开始菜单 `Rust Clash` 快捷方式保留（任务栏/通知身份要求，见 §4.9）。
- 迁移：首次启动若软件目录 `data\` 无 `settings.json`，自动从 AppData
  旧目录拷贝迁移（跳过 lock 文件、不覆盖已有文件、不删旧目录）。
  软件目录已有配置则不迁移，AppData 那套只是直启时建的副本。
- 清理（手动，确认 D 盘 `data\settings.json` 时间更新且 AppData 时间不再变后）：
  删除 `%LOCALAPPDATA%\clash-of-rust` 与 `%APPDATA%\clash-of-rust`。
  若最新订阅/设置只存在于 AppData 那套，先把其 `data` 内容拷到软件目录
  `data\` 覆盖后再删。
- 例外不变：TUN 受保护副本 `C:\Program Files\Rust Clash Network\`
  是 SYSTEM 内核隔离设计（§4.6），不随 portable 迁移。

### 4.13 WebRTC 防泄露（系统代理模式）

问题：系统代理模式下 WebRTC 测试显示真实 IP（STUN 服务器在中国），TUN 不泄露。
根因不是规则缺失：系统代理（WinINet）只承载 HTTP/TCP，浏览器 STUN 是 UDP
直连，根本不进 mihomo，注入 `DOMAIN-KEYWORD,stun,REJECT` /
`DST-PORT,3478,REJECT` 等规则在系统代理模式下看不到这份流量、无从拦截；
TUN 捕获全部 UDP 并经节点出站，所以不泄露。Clash Verge 系统代理不泄露
通常是浏览器当时已有 WebRTC 策略/扩展或环境差异，非其规则之功。

改法：设置 `webrtc_leak_protection`（默认开，旧配置无此字段也默认开，
设置页「网络 → WebRTC 防泄露」可关）。系统代理激活期间，Windows 下写
HKCU 用户策略 `Software\Policies\Google\Chrome` 与
`Software\Policies\Microsoft\Edge` 的
`WebRtcIPHandling=disable_non_proxied_udp`（无需管理员；用户已自设该值
则不覆盖，撤除时只删我们写入的值）。切 TUN/关闭代理/退出软件时撤除，
避免无代理时误伤通话。同步点：`Engine::sync_webrtc_policy`
（切模式、启动恢复、保存设置后），平台函数
`platform::apply_webrtc_leak_policy`（非 Windows 为空操作）。
注意：策略需重启浏览器生效；Firefox 不读此策略，需其自身设置；
代价是系统代理下 WebRTC UDP 被禁，网页通话可能降级或不可用，
关掉开关或切 TUN 可恢复。不做 mihomo STUN REJECT 规则：对系统代理
无效，对 TUN 又会误伤正常通话。

### 4.14 构建 workflow 与修复提交

`2341aaf8` 新增 workflow；`1adcee46`/`525df91e`/`33ef338d`/`765037af`/`06f0a228`
为构建修复（GH_TOKEN、CRLF、去快照冻结、跳过不稳定测试）；
`1223188e`、`8d02b7c5` 为编译错误修复。详见 §3。

## 5. 关键文件落点速查

| 主题 | 落点 |
|---|---|
| 组顺序/展开 | `crates/client-core/src/rules/active_route.rs`，runtime 快照与 desktop 呈现 |
| 测速保留 | `apps/desktop/src/application/mod.rs`（`node_delays`、dispatch 重置名单） |
| 已关闭连接 | runtime 采样/diff、desktop 连接页、协议 `connection-detail-closed` |
| 规则中文 | `crates/client-ui` Slint 映射与 Select display-value |
| 订阅更新/provider | `crates/client-runtime/src/engine/mod.rs`（事务、缓存清理、分段日志）、`crates/client-core` controller `update_provider`、配置生成 |
| 连接进程 | 配置生成 `find-process-mode`、设置 `connection_process`、连接行模型 |
| TUN 租约/快照 | `crates/client-runtime` 引擎与 Windows 服务层、桥接停止协议 |
| 内核切换 | `crates/client-core/src/controller/mod.rs`（`patch_with_timeout`）、`crates/client-runtime/src/engine/mod.rs`（`set_tun_state`） |
| 更新通道 | `crates/client-core/src/update/metadata.rs`、`crates/client-runtime/src/update/discovery.rs` |
| 设置页 | `crates/client-ui/ui/pages/settings.slint` |
| 图标/AUMID | exe 图标资源、`crates/client-runtime/src/platform/notification/windows.rs` |
| CPU/内存 | `crates/client-runtime/src/platform/memory.rs`（修剪护栏）、`apps/desktop-ui/src/process.rs`（paint_key/回收触发/周期自检）、`crates/client-ui/ui/components/motion.slint`（动画步进） |
| Portable 数据目录 | `crates/client-core/src/config/mod.rs`（`Store::default_root`/`portable_root_for`、AppData 迁移）、`crates/client-runtime/src/platform/notification/windows.rs`（图标路径） |
| 构建 | `.github/workflows/build-windows.yml`、`scripts/prepare-resources.py` |

改共享接口时注意：desktop-protocol 版本、移动端（Android/iOS）调用者、
设置字段 READABLE/MUTABLE 登记、`.po` 英文翻译、相关单元测试同步。

## 6. 已知限制与注意事项

- Android 代理组仍字母序（未接 YAML 顺序）；移动端设置页帮助/预发布未简化。
- A÷检测页保留原样（删除改动面过大，使用者已决定不隐藏不删除）。
- `clash-tun-launcher.exe` 保留内部名；改名需连带改服务校验逻辑并重注册服务，风险不值。
- exe 未签名，SmartScreen/杀软可能提示；下载后解除锁定。
- 内核多版本目录 `data/cores/` 无自动上限，每版约 60 MB，手动删旧版。
- 已关闭连接仅连接页打开期间采样，保留 3 分钟，内存中不落盘。
- 进程显示为 exe 名；UDP/已退出进程可能为「—」。
- TUN 快照每次进 TUN 复制约 37 MB 是隔离设计成本，不要试图与 data 目录共享。
- 离开 TUN 必须先 patch 关 TUN 等 mihomo 拆路由/DNS，再停内核（§4.6 教训），勿为提速跳过。
- 订阅更新会删 http provider 缓存并强制重拉；provider 拉不到会报错回滚，
  看日志分段行定位（网络/文件路径 vs reload 未生效）。file 型 provider 路径
  相对内核运行目录解析，不在模板目录。
- 版本字符串仍为上游 `0.7.7-dev.11.direct-latency`，未改 fork 版本号。
- GUI 行为只能在 Windows 实机验收；云端构建只保证编译与 core/runtime 测试。
- UI 开窗 CPU/内存高于一般软件是软件渲染 + 每秒帧的固有成本（§4.11）；
  字形缓存无上限 API，代理页显示全部组时峰值仍可达一两百 MB，分页显示可降。
  硬件加速（设置→外观，femtovg）可试开，失败自动回退软件渲染，开窗额外占内存/显存。

## 7. 跟进上游 rebase 策略

- 本 fork 改动全部在 `margaret` 分支、逐项独立提交（§4），便于逐个重放/丢弃。
- 上游迭代很快（dev 预发布频繁）。跟进时：先看上游 release notes 是否已吸收
  本 fork 某项（如内核管理即上游 dev 功能），已吸收的 patch 直接丢弃；
  其余 patch 按 §4 顺序 cherry-pick/rebase 到新基线，冲突重点在
  `engine/mod.rs`、桌面 application、Slint 设置页、协议版本。
- 不要把上游全量 CI / release workflow 在本 fork 运行（依赖作者签名 secrets）。
- rebase 后必须完整跑一轮 §8 验收再交付；TUN/系统代理/订阅更新三条链路
  历史上最容易互相影响（见 §4.4、§4.6 教训）。

## 8. 验收清单（Windows 实机）

覆盖方式：下载新 artifact，解压覆盖 exe 与 resources，`data\` 目录不动；
覆盖前从托盘彻底退出旧版，避免旧进程驻留转发（曾因此误判修复未生效）。

1. 启动：字标/图标为 Rust Clash，任务栏 RC 图标（非白纸），进程名 Rust Clash / Rust Clash UI。
2. 代理组：顺序与 YAML 定义一致；默认全收拢，手动展开切页回来仍展开，选节点不摊开。
3. 测速：组测速后选最低延迟节点，ms 显示与延迟排序保持。
4. 规则：新增临时规则，类型下拉为中文说明。
5. 订阅：改本地模板组/节点后点更新，日志出现 provider 缓存清理与分段耗时，
   代理页直接看到新组/新节点，重启后仍是新节点。
6. 连接：活跃/已关闭第二行显示进程名，搜索进程名可过滤；
   已关闭保留 3 分钟，行可点开详情且无「关闭连接」按钮。
7. TUN：开 TUN 后 `C:\Program Files\Rust Clash Network\runtime\core-*` 存在；
   切系统代理后不退出软件，该目录消失；再切回 TUN 正常启用；
   系统代理模式下网页与测速正常（重点回归）。
8. 内核：切换 mihomo 版本成功（弹一次 UAC），不回滚、不长时间卡 UI。
9. 设置：无帮助块，更新区只有当前版本/查看 Release/Geo，链接指向本 fork。
10. CPU/内存：静默约 0.5% / 59 MB；代理页停一分钟峰值明显低于 376 MB 且十几秒回落；
    设置页/首页 CPU 不差于上游约 8% 量级；关窗到托盘 UI 进程消失属正常。
    触发 toast/切内核时 CPU 不再两位数；进度动画略步进属预期。
11. 数据/portable：直接双击 exe（不用 `start.bat`）启动并改一个设置，
    软件目录 `data\settings.json` 时间更新，AppData 下 `clash-of-rust`
    时间不再变（确认后可手动删 Local/Roaming 两处旧目录，见 §4.12）；
    通知图标在 `data\notifications\app.png`；配置/订阅/节点选择都在
    `data\` 内，整目录可拷贝到另一台 Windows 机器使用
    （TUN 服务需在新机重新注册，见使用手册）。
