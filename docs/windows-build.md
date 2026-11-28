# 在 Windows 上拉取 `plan/sync-improvements` 并构建、测试

本文说明如何在一台 Windows 10/11(x64)电脑上拿到 `plan/sync-improvements`
分支的最新代码,构建 CLI 和桌面 app,并测试这一分支的新功能(托盘图标、关窗后
继续播放、`send --sync-test`、`send --watermark`、校准页的蓝牙伺服)。

> 只能用 **MSVC 工具链**在 Windows 本机构建。从 Mac 交叉编译出的 GNU 版 exe
> 打开后是 WebView2 的 "localhost refused to connect" 页面,不能用
> (见 [windows-cross-build.md](windows-cross-build.md))。

## 1. 前置条件(一次性)

用 PowerShell 安装(体积较大的是 VS Build Tools,约 2–6 GB):

```powershell
winget install Git.Git
winget install Rustlang.Rustup
winget install OpenJS.NodeJS.LTS
winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

装完**关掉并重新打开** PowerShell,让 PATH 生效,然后:

```powershell
rustup default stable-x86_64-pc-windows-msvc
rustc -vV        # host 一行应为 x86_64-pc-windows-msvc
node --version   # 22 或更新
```

其他依赖:

| 依赖 | 说明 |
|---|---|
| WebView2 Runtime | Windows 11 自带;Windows 10 若没有,从微软官网装 Evergreen 版 |
| [VB-Cable](https://vb-audio.com/Cable/) | **只有本机当发送端时需要**:把 *CABLE Input* 设为默认播放设备,Crossfeed 从它做 loopback 采集,再在真实扬声器上播放 |
| 麦克风 | 只有跑 `--sync-test` 或蓝牙校准时需要 |

## 2. 拉取分支

第一次:

```powershell
git clone https://github.com/JzHnGA/crossfeed.git
cd crossfeed
git checkout plan/sync-improvements
```

已经 clone 过:

```powershell
cd crossfeed
git status                       # 先确认没有未提交的改动
git fetch origin
git checkout plan/sync-improvements
git pull --ff-only origin plan/sync-improvements
```

若 `git status` 里有自己的改动,先 `git stash` 再拉,拉完 `git stash pop`。

## 3. 构建

### CLI(`crossfeed.exe`)

在仓库根目录:

```powershell
cargo build --release -p crossfeed-cli
.\target\release\crossfeed.exe doctor
```

第一次编译约 5–10 分钟。`doctor` 会检查 VB-Cable;如果本机只当接收端,
"Default playback = CABLE Input" 一项 FAIL 可以忽略。

### 桌面 app(Tauri)

```powershell
cd app
npm ci
npm run build
npx tauri build
```

产物在仓库根目录的 `target\release\` 下(workspace 共用一个 target 目录):

- `target\release\crossfeed-app.exe`:可直接运行的 app
- `target\release\bundle\nsis\Crossfeed_X.Y.Z_x64-setup.exe`:安装包

开发时也可以用 `npx tauri dev`(热重载前端)。

## 4. 防火墙

Crossfeed 用 UDP 47800 和 mDNS。第一次运行时 Windows 会弹窗,勾选**专用网络**
并允许。如果错过了弹窗,用管理员 PowerShell 放行(路径换成你的实际位置):

```powershell
New-NetFirewallRule -DisplayName "crossfeed" -Direction Inbound -Action Allow -Program "$PWD\target\release\crossfeed.exe"
New-NetFirewallRule -DisplayName "crossfeed-app" -Direction Inbound -Action Allow -Program "$PWD\target\release\crossfeed-app.exe"
```

## 5. 测试本分支的新功能

建议让 Mac 当发送端、Windows 当接收端,再反过来各测一次。

| 功能 | 怎么测 | 预期 |
|---|---|---|
| 托盘图标 | 启动 app | 任务栏右下角通知区出现 Crossfeed 图标;菜单第一行显示会话状态(发送中 · 设备数 · 配对码),另有「显示 Crossfeed」「停止会话」「退出 Crossfeed」 |
| 关窗后继续播放 | 开一个 Send 或 Receive 会话,关掉主窗口 | 声音不断;从托盘图标重新打开窗口,会话仍在 |
| `--sync-test` | 发送端带麦克风:`crossfeed send --sync-test 15 --sync-log sync.csv`,接收端正常配对 | 每 15 秒音乐停几秒、各设备播放 chirp;结束时打印设备间误差和漂移,`sync.csv` 有逐次记录 |
| `--watermark` | `crossfeed send --watermark` | 默认**关闭**,不加参数时行为不变;加上后各设备流里带不可闻水印(实验性) |
| 蓝牙伺服 | 接一个蓝牙音箱做输出,进入 app 的校准页 | 能检测到蓝牙输出;延迟跳变时立刻跟随,修正值按输出设备记住,重连后仍在 |

接收端命令行测试(Mac 先跑 `crossfeed send --source tone --code 246810`):

```powershell
.\target\release\crossfeed.exe devices
.\target\release\crossfeed.exe receive --code 246810              # 同一局域网
.\target\release\crossfeed.exe receive --sender IP:47800 --code 246810   # 指定地址
```

也可以跑现成脚本,它会把结果写进 `crossfeed-windows-test.txt`:

```powershell
.\scripts\windows-test.ps1 -Sender IP:47800
```

## 6. 常见问题

- **`link.exe not found` / `MSVC not found`**:VS Build Tools 没装好或没勾
  "使用 C++ 的桌面开发"(VCTools)工作负载,重新运行上面的 winget 命令。
- **`rustc -vV` 显示 `windows-gnu`**:执行
  `rustup default stable-x86_64-pc-windows-msvc`。
- **app 打开是 "localhost refused to connect"**:用的是 GNU 工具链编出的 exe,
  按第 1 节换成 MSVC 重新构建。
- **`npm ci` 报错**:确认 Node 版本 ≥ 22,删掉 `app\node_modules` 后重试。
- **找不到发送端**:确认两台机器在同一网段且防火墙已放行;跨网段(例如
  Tailscale)时用 `--sender IP:47800` 显式指定。
- **以发送端身份没声音**:默认播放设备要是 *CABLE Input*;以独占模式
  (WASAPI exclusive)播放的程序无法被采集。
