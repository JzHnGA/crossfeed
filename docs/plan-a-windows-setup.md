# Windows 双蓝牙音响接收端 setup(方案 A)

> 交给 Windows 上的 AI 执行的一次性配置任务。按步骤顺序执行,每步有预期输出和失败分支。完成后按文末格式回报结果。

## 目标

在这台 Windows 电脑上同时运行两个 Crossfeed CLI 接收进程,把音频分别输出到两台蓝牙音响(**iBT90** 和 **iBT29**),实现"一台电脑 + 多个蓝牙音响"同步播放的验证。

## 已知环境(不要重复探测)

- CLI 路径:`C:\Users\jack1\OneDrive\Documents\GitHub\crossfeed\scripts\crossfeed.exe`
- 发送端地址(Tailscale):`100.79.156.73:47800`(Windows 与发送端不在同一局域网,必须显式指定 `--sender`)
- 当前配对码:`109519`。**注意:如果发送端重启过会话,码会变**;连接失败且确认网络通时,向用户索取最新码
- 两台目标音箱在系统里的名字:`耳机 (iHome iBT90)`、`耳机 (iHome iBT29)`(`--output` 用 `iBT90` / `iBT29` 即可,包含匹配)
- 之前 `crossfeed doctor` 的 `Default playback = CABLE Input` 检查 FAIL **可以忽略**(那只影响发送端角色,本机只做接收)

## 步骤

### 1. 确认两个蓝牙音响都已连接

设置 → 蓝牙和设备:`耳机 (iHome iBT90)` 和 `耳机 (iHome iBT29)` 都必须显示已连接(仅配对不行)。未连接的先连接。

### 2. 放行防火墙(每个 Windows 会话只需一次)

用**管理员** PowerShell 执行;若报"规则已存在"则跳过:

```powershell
New-NetFirewallRule -DisplayName "crossfeed" -Direction Inbound -Action Allow -Program "C:\Users\jack1\OneDrive\Documents\GitHub\crossfeed\scripts\crossfeed.exe"
```

### 3. 验证 Tailscale 连通

```powershell
tailscale ping 100.79.156.73
```

预期:`pong from … via … in xxms`(几毫秒到几十毫秒)。

- 失败 → Tailscale 未登录/不在同一网络:检查托盘 Tailscale 状态,解决后重试。此步不通不要继续。

### 4. 启动接收端 1(iBT90)

新开一个 PowerShell 窗口(之后**保持运行**):

```powershell
cd C:\Users\jack1\OneDrive\Documents\GitHub\crossfeed\scripts
.\crossfeed.exe receive --sender 100.79.156.73:47800 --code 109519 --output "iBT90" --name "iBT90"
```

预期输出(成功后每秒一行):

```
receiving from 100.79.156.73 · session xxxxxxxx · output 耳机 (iHome iBT90) @ 48000 Hz
[    1s] waiting clock …
[    3s] locked  err +xx.x µs  drift …
```

- `no answer from sender` → 见"故障分支 A"
- 报输出设备错误 → 见"故障分支 B"

### 5. 启动接收端 2(iBT29)

**再开第二个** PowerShell 窗口:

```powershell
cd C:\Users\jack1\OneDrive\Documents\GitHub\crossfeed\scripts
.\crossfeed.exe receive --sender 100.79.156.73:47800 --code 109519 --output "iBT29" --name "iBT29"
```

同样应保持 `receiving from`。两台都在跑 = 方案 A 的核心验证点(Windows 蓝牙栈是否允许两条 A2DP 流共存)。

### 6. 验证结果(需要人在两台设备旁听,或用户自己确认)

- 两个窗口都显示 `locked`,且状态行的 `err`(同步误差)在 ±100 µs 量级
- 两台音响**同时有声**且听感同步(让用户在两个音箱之间走动听)
- 若有可闻的不同步:在发送端的 app 界面里对相应设备调偏移(蓝牙设备先点「试试 −150ms」)

## 故障分支

### A. `no answer from sender at 100.79.156.73:47800`

网络层或发送端问题,按顺序:

1. 第 3 步的 `tailscale ping` 是否通过?不通先解决 Tailscale(两端同账号在线、`tailscale status` 可见对方)
2. 向用户确认:发送端会话是否正在运行、配对码是否仍为 109519(发送端重启会话会换码)
3. 以上都正常 → 在**发送端 Mac** 上执行(需要用户在 Mac 上操作,把结果带回来):

   ```bash
   sudo tcpdump -i any udp port 47800 -n
   ```

   保持抓包,Windows 侧重跑步骤 4:
   - 一个包都看不到 → Tailscale ACL 问题(去 admin 控制台确认放行 UDP)
   - 能看到包但没回复 → Mac 防火墙/安全软件拦了 crossfeed 的入站

### B. 第二个音箱无声或报设备打不开

Windows 蓝牙栈不允许两条 A2DP 流并存(预期内的大多数情况)。验证:

1. 确认 `设置 → 蓝牙和设备` 里两台都显示已连接
2. 关掉窗口 1 的进程,单独跑窗口 2 的命令 → 如果单独能响,就是双流限制
3. 结论:**方案 A 在此机器不可行**,回报后终止任务(替代方案:每台音响配一台旧手机做接收端)

### C. 能连上但声音断续

蓝牙带宽/干扰:两台音箱拉开距离、断开其他蓝牙外设后重试;仍断续属于物理限制,如实回报。

## 收尾与回报格式

完成后向用户回报(不要夸大,如实写):

```
方案 A 验证结果:
- 双 A2DP 共存:可行 / 不可行(证据:…)
- 两台接收端状态:locked / 其他(附最后一行状态输出)
- 听感同步:同步 / 有相位差(约 …ms,来自发送端 app 的读数)
- 遇到的坑与解决:…
```

若方案 A 不可行,回报中附上"建议改用旧手机/iOS receiver 方案"的结论。
