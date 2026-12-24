export function formatMs(ms: number): string {
  if (!Number.isFinite(ms)) return "0:00";
  const sign = ms < 0 ? "-" : "";
  const absSec = Math.floor(Math.abs(ms) / 1000);
  const minutes = Math.floor(absSec / 60);
  const seconds = absSec % 60;
  return `${sign}${minutes}:${seconds.toString().padStart(2, "0")}`;
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}
