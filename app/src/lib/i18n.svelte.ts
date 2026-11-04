// Minimal i18n: English default, Simplified Chinese optional.
// Section labels render bilingually ("// 会话 Session") via `crumb()`.

export type Locale = "en" | "zh";

const en = {
  "nav.session": "Session",
  "nav.diagnostics": "Diagnostics",
  "nav.calibration": "Calibration",
  "nav.pairing": "Pairing",
  "nav.lockedReason": "Needs the network layer (milestone 2)",

  "mode.simulation": "Simulation",
  "mode.simulationNote":
    "Network and capture are not built yet. These numbers are real measurements of the Crossfeed scheduler running against simulated clocks, Wi-Fi and Bluetooth latency.",

  "relay.title": "Relay",
  "relay.source": "Capture source",
  "relay.sourceLocked": "System audio capture arrives in milestone 2",
  "relay.target": "Shared latency",
  "relay.tight": "Tight",
  "relay.stable": "Stable",
  "relay.targetHelp": "Delay from capture to every speaker. Larger survives worse Wi-Fi.",
  "relay.run": "Run simulation",
  "relay.running": "Simulating…",
  "relay.rerun": "Run again",
  "relay.tolerance": "Sync tolerance",
  "relay.worstPair": "Worst pair",
  "relay.seconds": "Simulated",

  "stage.sender": "Sender",
  "stage.empty": "No session yet",
  "stage.emptyHelp": "Run the simulation to place three rooms on a shared clock and measure how far apart they play.",

  "device.title": "Receiver",
  "device.offset": "Manual offset",
  "device.offsetHelp": "Positive plays later. Use it to cancel latency the device does not report (Bluetooth, AV receivers).",
  "device.reset": "Reset",
  "device.later": "later",
  "device.earlier": "earlier",
  "device.error": "Playback error",
  "device.errorHelp": "Measured against the shared schedule. Positive means early.",
  "device.rerunHint": "Offset changed. Run again to measure.",
  "device.output": "Output",
  "device.reportedLatency": "Reported latency",
  "device.link": "Link",
  "device.none": "Select a receiver",

  "state.locked": "In sync",
  "state.drifting": "Near limit",
  "state.out": "Out of sync",
  "state.waitingClock": "Syncing clock",
  "state.waitingStream": "Waiting for audio",
  "state.buffering": "Buffering",
  "state.underrun": "Dropouts",

  "diag.title": "Diagnostics",
  "diag.device": "Device",
  "diag.error": "Error over time",
  "diag.mean": "Mean",
  "diag.max": "Max",
  "diag.drift": "Drift",
  "diag.driftEst": "est.",
  "diag.clockJitter": "Clock jitter",
  "diag.rtt": "Min RTT",
  "diag.buffer": "Buffer",
  "diag.loss": "Missing frames",
  "diag.resyncs": "Re-seeks",
  "diag.empty": "Run the simulation to see each device's emitted audio and sync diagnostics.",
  "diag.spectrum": "Emitted audio · ms",
  "diag.atBurst": "At burst",
  "diag.ideal": "Ideal",
  "diag.idealHelp": "Shared schedule",
  "diag.legendIdeal": "Should play",
  "diag.legendActual": "Did play",
  "diag.warmup": "warm-up",

  "error.notTauri": "Open Crossfeed as an app to run the engine. The browser preview has no engine.",
  "error.generic": "Simulation failed",

  "theme.system": "System theme",
  "theme.dark": "Dark",
  "theme.light": "Light",
};

type Key = keyof typeof en;

const zh: Record<Key, string> = {
  "nav.session": "会话",
  "nav.diagnostics": "诊断",
  "nav.calibration": "校准",
  "nav.pairing": "配对",
  "nav.lockedReason": "需要网络层（里程碑 2）",

  "mode.simulation": "模拟",
  "mode.simulationNote": "网络与采集尚未完成。这里的数值是 Crossfeed 调度器在模拟时钟、Wi-Fi 与蓝牙延迟下的真实测量结果。",

  "relay.title": "中继",
  "relay.source": "采集源",
  "relay.sourceLocked": "系统音频采集将在里程碑 2 提供",
  "relay.target": "共享延迟",
  "relay.tight": "紧凑",
  "relay.stable": "稳定",
  "relay.targetHelp": "从采集到所有扬声器的延迟。数值越大，越能承受较差的 Wi-Fi。",
  "relay.run": "运行模拟",
  "relay.running": "模拟中…",
  "relay.rerun": "重新运行",
  "relay.tolerance": "同步容差",
  "relay.worstPair": "最差设备对",
  "relay.seconds": "模拟时长",

  "stage.sender": "发送端",
  "stage.empty": "尚无会话",
  "stage.emptyHelp": "运行模拟，把三个房间放到同一时钟上，并测量它们的播放偏差。",

  "device.title": "接收端",
  "device.offset": "手动偏移",
  "device.offsetHelp": "正值表示延后播放。用于抵消设备未报告的延迟（蓝牙、功放）。",
  "device.reset": "归零",
  "device.later": "延后",
  "device.earlier": "提前",
  "device.error": "播放误差",
  "device.errorHelp": "相对共享时间表测量。正值表示提前。",
  "device.rerunHint": "偏移已修改，重新运行以测量。",
  "device.output": "输出",
  "device.reportedLatency": "报告延迟",
  "device.link": "链路",
  "device.none": "选择一个接收端",

  "state.locked": "已同步",
  "state.drifting": "接近上限",
  "state.out": "超限",
  "state.waitingClock": "时钟同步中",
  "state.waitingStream": "等待音频",
  "state.buffering": "缓冲中",
  "state.underrun": "断音",

  "diag.title": "诊断",
  "diag.device": "设备",
  "diag.error": "误差曲线",
  "diag.mean": "均值",
  "diag.max": "最大",
  "diag.drift": "漂移",
  "diag.driftEst": "估计",
  "diag.clockJitter": "时钟抖动",
  "diag.rtt": "最小往返",
  "diag.buffer": "缓冲",
  "diag.loss": "丢失帧",
  "diag.resyncs": "重新定位",
  "diag.empty": "运行模拟后，查看每台设备实际输出的音频与同步诊断。",
  "diag.spectrum": "实际输出 · 毫秒",
  "diag.atBurst": "瞬态处",
  "diag.ideal": "理想",
  "diag.idealHelp": "共享时间表",
  "diag.legendIdeal": "应播放",
  "diag.legendActual": "实际播放",
  "diag.warmup": "预热",

  "error.notTauri": "请以应用方式打开 Crossfeed 来运行引擎。浏览器预览不包含引擎。",
  "error.generic": "模拟失败",

  "theme.system": "跟随系统",
  "theme.dark": "深色",
  "theme.light": "浅色",
};

const dictionaries: Record<Locale, Record<Key, string>> = { en, zh };

function initialLocale(): Locale {
  const saved = typeof localStorage !== "undefined" ? localStorage.getItem("crossfeed.locale") : null;
  if (saved === "en" || saved === "zh") return saved;
  return "en";
}

export const i18n = $state({ locale: initialLocale() });

export function setLocale(locale: Locale) {
  i18n.locale = locale;
  localStorage.setItem("crossfeed.locale", locale);
  document.documentElement.lang = locale === "zh" ? "zh-Hans" : "en";
}

export function t(key: Key): string {
  return dictionaries[i18n.locale][key];
}

/** Bilingual section label: Chinese first, English second, per the design guide. */
export function crumb(key: Key): string {
  return i18n.locale === "zh" ? zh[key] : `${zh[key]} ${en[key]}`;
}
