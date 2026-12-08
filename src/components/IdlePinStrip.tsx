import {
  Battery,
  BatteryCharging,
  Bell,
  Cpu,
  Files,
  MemoryStick,
  Mic,
  MicOff,
  Monitor,
  Moon,
  Volume2,
  VolumeX,
} from "lucide-react";
import type { IdleWidgetId, PanelId } from "../types/peek";

export type IdleMetricsMini = {
  cpuPercent: number;
  gpuAvailable: boolean;
  gpuPercent: number;
  ramPercent: number;
  batteryPresent: boolean;
  batteryPercent: number | null;
  batteryCharging: boolean;
};

export type IdleAudioMini = {
  masterAvailable: boolean;
  masterVolume: number;
  masterMuted: boolean;
  micAvailable: boolean;
  micMuted: boolean;
};

export function IdlePinStrip({
  widgets,
  dateLabel,
  metrics,
  audio,
  unreadAlerts,
  dnd,
  shelfCount,
  onOpenPanel,
}: {
  widgets: IdleWidgetId[];
  dateLabel: string;
  metrics: IdleMetricsMini | null;
  audio: IdleAudioMini | null;
  unreadAlerts: number;
  dnd: boolean;
  shelfCount: number;
  onOpenPanel: (panel: PanelId) => void;
}) {
  if (widgets.length === 0) return null;

  const chips: React.ReactNode[] = [];
  for (const id of widgets) {
    if (id === "date") {
      chips.push(
        <span key="date" className="idle-pin-chip is-static" title="Today">
          {dateLabel}
        </span>,
      );
    } else if (id === "cpu") {
      const val = metrics ? `${Math.round(metrics.cpuPercent)}%` : "–";
      chips.push(
        <button
          key="cpu"
          type="button"
          className="idle-pin-chip"
          title={`CPU ${val}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          <Cpu size={11} />
          <span>{val}</span>
        </button>,
      );
    } else if (id === "gpu") {
      const val = metrics
        ? metrics.gpuAvailable
          ? `${Math.round(metrics.gpuPercent)}%`
          : "N/A"
        : "–";
      chips.push(
        <button
          key="gpu"
          type="button"
          className="idle-pin-chip"
          title={`GPU ${val}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          <Monitor size={11} />
          <span>{val}</span>
        </button>,
      );
    } else if (id === "ram") {
      const val = metrics ? `${metrics.ramPercent}%` : "–";
      chips.push(
        <button
          key="ram"
          type="button"
          className="idle-pin-chip"
          title={`RAM ${val}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          <MemoryStick size={11} />
          <span>{val}</span>
        </button>,
      );
    } else if (id === "battery") {
      if (metrics && !metrics.batteryPresent) continue;
      const val =
        metrics && metrics.batteryPercent !== null ? `${metrics.batteryPercent}%` : "–";
      chips.push(
        <button
          key="battery"
          type="button"
          className="idle-pin-chip"
          title={`Battery ${val}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          {metrics?.batteryCharging ? <BatteryCharging size={11} /> : <Battery size={11} />}
          <span>{val}</span>
        </button>,
      );
    } else if (id === "volume") {
      const muted = Boolean(audio?.masterMuted);
      const val = audio?.masterAvailable
        ? muted
          ? "Mute"
          : `${audio.masterVolume}%`
        : "–";
      chips.push(
        <button
          key="volume"
          type="button"
          className={"idle-pin-chip" + (muted ? " is-warn" : "")}
          title={`Volume ${val}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          {muted ? <VolumeX size={11} /> : <Volume2 size={11} />}
          <span>{val}</span>
        </button>,
      );
    } else if (id === "mic") {
      const muted = Boolean(audio?.micMuted);
      chips.push(
        <button
          key="mic"
          type="button"
          className={"idle-pin-chip" + (muted ? " is-warn" : "")}
          title={muted ? "Microphone muted" : "Microphone live"}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("controls");
          }}
        >
          {muted ? <MicOff size={11} /> : <Mic size={11} />}
        </button>,
      );
    } else if (id === "alerts") {
      if (unreadAlerts <= 0) continue;
      chips.push(
        <button
          key="alerts"
          type="button"
          className="idle-pin-chip"
          title={`${unreadAlerts} unread alert${unreadAlerts === 1 ? "" : "s"}`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("notifications");
          }}
        >
          <Bell size={11} />
          <span>{unreadAlerts}</span>
        </button>,
      );
    } else if (id === "dnd") {
      if (!dnd) continue;
      chips.push(
        <button
          key="dnd"
          type="button"
          className="idle-pin-chip"
          title="Do Not Disturb active"
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("notifications");
          }}
        >
          <Moon size={11} />
        </button>,
      );
    } else if (id === "files") {
      if (shelfCount <= 0) continue;
      chips.push(
        <button
          key="files"
          type="button"
          className="idle-pin-chip"
          title={`${shelfCount} file${shelfCount === 1 ? "" : "s"} on shelf`}
          onClick={(e) => {
            e.stopPropagation();
            onOpenPanel("files");
          }}
        >
          <Files size={11} />
          <span>{shelfCount}</span>
        </button>,
      );
    }
  }

  if (chips.length === 0) return null;
  return <span className="idle-pin-strip">{chips}</span>;
}
