<p align="center">
  <img src="docs/images/banner.png" alt="Crossfeed — 多台设备，同一首歌，同步播放 / Many devices. One song. In sync." width="100%">
</p>

<p align="center">
  <a href="https://github.com/JzHnGA/crossfeed/releases/latest"><img src="https://img.shields.io/github/v/release/JzHnGA/crossfeed?style=for-the-badge&color=FFCB00&labelColor=141414&label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20iOS-4FBFFB?style=for-the-badge&labelColor=141414&logo=apple&logoColor=white" alt="macOS, Windows, iOS">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-aad545?style=for-the-badge&labelColor=141414" alt="MIT license"></a>
  <br>
  <img src="https://img.shields.io/badge/Rust-141414?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/Tauri%202-141414?style=flat-square&logo=tauri&logoColor=FFC131" alt="Tauri 2">
  <img src="https://img.shields.io/badge/Svelte%205-141414?style=flat-square&logo=svelte&logoColor=FF3E00" alt="Svelte 5">
  <img src="https://img.shields.io/badge/sync-%C2%B1100%20%C2%B5s-c43df8?style=flat-square&labelColor=141414" alt="Sync tolerance ±100 µs">
</p>

<p align="center">
  <a href="https://github.com/JzHnGA/crossfeed/releases"><b>⬇️ 下载 Download</b></a> &nbsp;·&nbsp;
  <a href="#-快速上手--quick-start"><b>🚀 快速上手 Quick start</b></a> &nbsp;·&nbsp;
  <a href="docs/how-it-works.md"><b>🔬 工作原理 How it works</b></a> &nbsp;·&nbsp;
  <a href="#-从源码构建--build-from-source"><b>🛠️ 构建 Build</b></a>
</p>

<br>

把一台电脑正在播放的声音，实时送到家里的其他电脑、iPad、iPhone 和音箱上，让它们像一套音响一样**严丝合缝地同时发声**。不需要专门的硬件，也不需要账号或云服务，所有数据都只在你的局域网里加密传输。

Crossfeed takes whatever one computer is playing and plays it on every other
computer, iPad, iPhone and speaker in the house, **sample-aligned**, so they
sound like one system. No special hardware, no account, no cloud: audio stays
on your local network, encrypted.

<p align="center">
  <img src="docs/images/demo.gif" alt="Crossfeed live session: six devices in sync, then switching to room surround" width="100%">
</p>

## ✨ 亮点 · Highlights

<p align="center">
  <img src="docs/images/features.png" alt="微秒级同步 · 系统声音都能送 · 蓝牙/AirPlay/有线 · 麦克风校准 · 空间环绕 · 视频口型同步 · 配对码加密 · 中英双语" width="100%">
</p>

<details>
<summary>文字版 · Text version</summary>

| | 中文 | English |
|---|---|---|
| 🎯 | **微秒级同步**：设备之间的误差通常在几十微秒以内，远低于人耳能察觉的程度 | **Microsecond sync**: devices typically stay within tens of µs of each other, far below what ears can hear |
| 🔊 | **任何声音都能送**：音乐、视频、游戏、网页，系统里播放什么就送什么 | **Any audio**: music, video, games, the browser: whatever the system plays |
| 📶 | **蓝牙、AirPlay、有线音箱都行**：自动拉长共享延迟，照顾最慢的那台设备 | **Bluetooth, AirPlay and wired speakers**: the shared delay grows to cover the slowest device |
| 🎙️ | **麦克风一键校准**：测出每台音箱真实的声学延迟并自动补偿 | **One-tap mic calibration** measures each speaker's real acoustic delay and corrects it |
| 🧭 | **空间环绕**：把设备拖到它们在房间里的实际位置，自动分配声道 | **Room surround**: drag devices to where they really are and each gets the right channel |
| 🎬 | **视频口型同步**（macOS）：播放器会自动把画面推迟同样的时间 | **Lip sync for video** (macOS): players hold the picture back by the same delay |
| 🔐 | **6 位配对码 + 端到端加密**（SPAKE2 + ChaCha20-Poly1305） | **6-digit pairing code + end-to-end encryption** (SPAKE2 + ChaCha20-Poly1305) |
| 🌏 | **中英双语界面**，浅色 / 深色主题 | **Chinese and English UI**, light and dark themes |

</details>

## 📸 截图 · Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/app-session-en.png" alt="Sender view: five receivers in sync"></td>
    <td width="50%"><img src="docs/images/app-room-surround-zh.png" alt="空间环绕：按设备位置分配声道"></td>
  </tr>
  <tr>
    <td align="center"><sub><b>发送端 · Sender</b>：拓扑、每台设备的同步误差与频谱 · topology, per-device sync error and spectrum</sub></td>
    <td align="center"><sub><b>空间环绕 · Room surround</b>：深色主题 + 中文界面 · dark theme, Chinese UI</sub></td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/images/ios-receiver-zh.png" alt="iPhone 接收端：房间、设备、连接"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub><b>iPhone 接收端 · iPhone receiver</b>：房间 / 设备 / 连接 · Room / Devices / Connect</sub></td>
  </tr>
</table>

## 💻 支持的设备 · Supported devices

| 平台 Platform | 发送 Send | 接收 Receive | 备注 Notes |
|---|:---:|:---:|---|
| **macOS** 14.2+ | ✅ | ✅ | 首次发送时需允许录制系统音频 · Asks for audio-capture permission the first time it sends |
| **Windows** 10 / 11 | ✅ | ✅ | 发送需安装免费的 [VB-Cable](https://vb-audio.com/Cable/) · Sending needs the free [VB-Cable](https://vb-audio.com/Cable/) |
| **iPhone / iPad** | — | ✅ | iOS 不允许应用录制其他应用的声音，所以只能接收 · iOS doesn't let apps capture other apps' audio, so it receives only |

每台设备都可以通过**蓝牙、AirPlay 或有线**连接自己的音箱或耳机，一台电脑还可以同时驱动多个输出（例如内置扬声器 + 一个蓝牙音箱），每个输出都作为独立设备参与同步。

Each device can play through its own **Bluetooth, AirPlay or wired**
speakers or headphones, and one computer can drive several outputs at once
(say, its built-in speakers plus a Bluetooth speaker), each kept in sync as a
device of its own.

## 🚀 快速上手 · Quick start

1. **安装** · **Install.** 从 [Releases](https://github.com/JzHnGA/crossfeed/releases) 下载 macOS 的 `.dmg` 或 Windows 的 `-setup.exe`，装在每台电脑上。
   Download the macOS `.dmg` or the Windows `-setup.exe` from
   [Releases](https://github.com/JzHnGA/crossfeed/releases) and install it on every computer.
2. **发送** · **Send.** 在正在放歌的那台电脑上打开 Crossfeed，点 **Live → Send**，屏幕上会出现一个 6 位配对码。
   On the computer playing the music, open Crossfeed and choose
   **Live → Send**. It shows a 6-digit pairing code.
3. **接收** · **Receive.** 在其他设备上点 **Live → Receive**，选中发送端，输入配对码。
   On every other device choose **Live → Receive**, pick the sender and enter the code.
4. **校准（可选）** · **Calibrate (optional).** 用了蓝牙或 AirPlay 音箱？在发送端打开 **Calibration**，用麦克风测一遍，每台设备的延迟会被自动补偿。
   Using Bluetooth or AirPlay speakers? Open **Calibration** on the sender and
   let the microphone measure each device; offsets are set for you.

> **关于未签名的安装包 · Unsigned builds.** 目前的安装包还没有 Apple / Microsoft 代码签名。macOS 上第一次打开请右键点击应用 → **打开**；Windows 上如果出现 SmartScreen 提示，点 **更多信息 → 仍要运行**。
> The installers are not code-signed yet. On macOS, right-click the app and
> choose **Open** the first time; on Windows, click **More info → Run anyway**
> if SmartScreen appears.

iPhone / iPad 目前没有上架 App Store，需要用 Xcode 自己构建安装，见下文。
iPhone and iPad are not on the App Store yet; build and install with Xcode as described below.

## 🔬 它是怎么做到同步的 · How sync works

一句话版本：所有设备先对齐同一个时钟，然后约定"这一段声音在 *T* 时刻从扬声器里出来"，每台设备再不断微调自己的播放速度，准时把它送出去。

The short version: every device agrees on one clock, every packet of audio
says *when* it should leave the speaker, and each device keeps nudging its
playback rate so it hits that moment exactly.

<p align="center">
  <img src="docs/images/how-it-works.png" alt="Capture → shared clock → scheduled playback → correction" width="100%">
</p>

1. **共享时钟 · Shared clock** — 接收端每秒和发送端交换约 40 次时间戳，过滤掉 Wi-Fi 排队造成的延迟，拟合出时钟偏移和漂移。
   Receivers exchange timestamps with the sender ~40×/s, reject Wi-Fi queueing, and fit offset and drift.
2. **带时间戳的音频 · Timestamped audio** — 每 5 ms 一个数据包，带着它在发送端的捕获时间。
   Every 5 ms packet carries its capture time on the sender's clock.
3. **调度器 · Scheduler** — 接收端计算此刻扬声器"应该"在播哪一帧，用带限 sinc 插值微调播放速率去追，不丢样本、不重复样本。
   Each receiver works out which frame *should* be leaving its speaker now and steers its read rate with band-limited sinc interpolation: no dropped or repeated samples.
4. **丢包恢复 · Loss recovery** — Wi-Fi 突发丢包时，接收端精确地请求补发缺失的包；默认 200 ms 的共享延迟足够把它们补回来。
   When Wi-Fi drops a burst of packets, receivers ask for exactly the missing ones; the 200 ms shared delay leaves time to get them back.
5. **延迟补偿 · Latency compensation** — 蓝牙、AirPlay 这类会自带延迟的输出，由自动共享延迟、手动微调（0.1 ms 步进）和麦克风校准一起补偿。
   Bluetooth and AirPlay latency is covered by the automatic shared delay, 0.1 ms manual trim and mic calibration.

完整的技术细节、实测数据和命令行用法见 **[docs/how-it-works.md](docs/how-it-works.md)**。
Full details, measurements and CLI usage: **[docs/how-it-works.md](docs/how-it-works.md)**.

### 实测精度 · Measured accuracy

| 测试 Test | 结果 Result |
|---|---|
| 同一台 Mac 上两个真实接收端（左/右声道）· Two real receivers on one Mac (left / right) | 平均 mean +0.5 µs, sd 1.4 µs |
| 模拟器：有线 + Wi-Fi，1% 丢包 · Simulator: wired + Wi-Fi, 1 % loss | ≤ 30 µs |
| 测试强制要求 · Enforced by tests | 每台设备与共享时间表误差 ≤ **100 µs** · every device within **100 µs** of the shared schedule |

> 作为参考，声音在空气中走 1 米大约需要 2900 µs。
> For scale, sound takes about 2,900 µs to travel one metre through air.

## 🛠️ 从源码构建 · Build from source

需要 · Requires: **Rust 1.80+**, **Node 20+**；macOS / iOS 还需要 **Xcode**。

```sh
git clone https://github.com/JzHnGA/crossfeed.git
cd crossfeed/app
npm install
npx tauri dev            # 桌面端开发模式 · desktop app in dev mode
```

**打包 · Release builds**

```sh
scripts/mac-release.sh   # macOS .dmg（本机构建 · built locally）
```

Windows 安装包见 [docs/windows-cross-build.md](docs/windows-cross-build.md)；代码签名与自动更新见 [docs/signing.md](docs/signing.md)。
Windows installers: [docs/windows-cross-build.md](docs/windows-cross-build.md).
Signing and auto-update: [docs/signing.md](docs/signing.md).

**iPhone / iPad**

```sh
scripts/ios-build.sh     # 模拟器 · simulator
cd app && npx tauri ios build --debug --target aarch64   # 真机，需要在 Xcode 里选择签名团队 · device, needs a signing team in Xcode
```

**命令行与测试 · CLI and tests**

```sh
cargo test -p crossfeed-core                 # 同步引擎 + 模拟器测试 · sync engine + simulator tests
cargo run --release -p crossfeed-cli -- sim  # 跑一次同步模拟 · run the sync simulator
cargo run --release -p crossfeed-cli -- doctor   # 检查本机能否发送 · can this machine send?
```

## 📁 项目结构 · Project layout

```
crates/crossfeed-core   同步引擎（无 I/O）· sync engine (no I/O): clock sync, wire format,
                        jitter buffer, sinc resampler, playback scheduler, simulator
crates/crossfeed-audio  播放与系统音频捕获 · playback and system capture
                        (macOS process tap, Windows WASAPI loopback)
crates/crossfeed-net    协议、mDNS 发现、加密会话 · protocol, mDNS discovery, encrypted sessions
crates/crossfeed-cli    `crossfeed` 命令行 · command-line tool
app/                    Tauri 2 + Svelte 5 界面 · UI (macOS / Windows / iOS)
hal/                    macOS 虚拟输出设备 · virtual output device (AudioServerPlugIn)
docs/                   设计与技术文档 · design and technical notes
```

## 🚧 现状与已知限制 · Status and known limits

Crossfeed 是一个仍在积极开发中的个人项目。
Crossfeed is a personal project under active development.

- 安装包尚未签名 · Installers are not code-signed yet.
- iOS 版需要自行构建 · The iOS app must be built from source.
- Windows 上以独占模式（exclusive mode）打开声卡的应用不会被捕获 · On Windows, apps that open the audio device in exclusive mode are not captured.
- 跨机器 Wi-Fi 下的精度测量仍在进行中 · Cross-machine accuracy over Wi-Fi is still being measured.

欢迎提 [Issue](https://github.com/JzHnGA/crossfeed/issues) 反馈问题或建议。
Bug reports and ideas are welcome in [Issues](https://github.com/JzHnGA/crossfeed/issues).

## 📄 许可证 · License

[MIT](LICENSE) © 2026 JzHnGA
