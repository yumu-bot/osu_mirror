export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || Number.isNaN(bytes)) return "-";
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(
    Math.floor(Math.log(Math.abs(bytes)) / Math.log(1024)),
    units.length - 1,
  );
  const value = bytes / Math.pow(1024, i);
  return `${value >= 100 || i === 0 ? value.toFixed(0) : value.toFixed(2)} ${units[i]}`;
}

export function formatDateTime(value: string | null | undefined): string {
  if (!value) return "-";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  });
}

export function formatNumber(value: number | null | undefined): string {
  if (value == null || Number.isNaN(value)) return "-";
  return value.toLocaleString("zh-CN");
}

export function formatPercent(used: number, total: number): number {
  if (!total || total <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((used / total) * 100)));
}

const STATUS_ALL = new Set([
  "ready",
  "succeeded",
  "ok",
  "active",
  "enabled",
  "ranked",
  "loved",
  "approved",
]);
const STATUS_F = new Set([
  "failed",
  "error",
  "disabled",
  "deleted",
  "expired",
  "cooldown",
  "cancelled",
]);
const STATUS_R = new Set([
  "running",
  "queued",
  "pending",
  "downloading",
  "staging",
]);

export function statusVariant(
  status: string | null | undefined,
): "default" | "secondary" | "destructive" | "outline" {
  const s = (status || "").toLowerCase();
  if (STATUS_ALL.has(s)) {
    return "default";
  }
  if (STATUS_F.has(s)) {
    return "destructive";
  }
  if (STATUS_R.has(s)) {
    return "secondary";
  }
  return "outline";
}

const MODE_LIST = ["osu", "taiko", "catch", "mania"] as const;

export type ModeString = (typeof MODE_LIST)[number] | "unknown";

export function formatModeString(m: number): ModeString {
  return MODE_LIST[m] ?? "unknown";
}
