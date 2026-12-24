const U32_MAX = 4_294_967_295;

export const MODE_LABELS = ["osu!", "taiko", "catch", "mania"] as const;

export const PREVIEW_SUPPORTED_MODES = new Set<number>([0, 1, 2, 3]);

export function formatMode(mode: number): string {
  return MODE_LABELS[mode] ?? `模式 ${mode}`;
}

export function isPreviewModeSupported(mode: number): boolean {
  return PREVIEW_SUPPORTED_MODES.has(mode);
}

export function parsePositiveU32(
  value: string | null | undefined,
): number | null {
  if (!value || !/^\d+$/.test(value)) return null;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed > 0 && parsed <= U32_MAX
    ? parsed
    : null;
}

/**
 * 解析详情页 URL hash 中指定的 BID，支持官方格式（如 #osu/67890、#fruits/67890）
 * 以及兼容别名 #catch/67890 与纯数字 #67890。
 */
export function parseBidFromHash(hash: string): number | null {
  const trimmed = hash.trim();
  if (!trimmed) return null;
  const match = /^#(?:(?:osu|taiko|fruits|catch|mania)\/)?(\d+)$/i.exec(
    trimmed,
  );
  return match ? parsePositiveU32(match[1]) : null;
}

export function publicThumbnailUrl(
  beatmapId: number,
  size: "card" | "cover" = "card",
): string {
  return `/api/beatmaps/${beatmapId}/thumbnail?size=${size}`;
}

export function publicAudioUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/audio`;
}

export function publicOsuUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/osu`;
}

export function publicSetDownloadUrl(setId: number, video: boolean): string {
  return `/api/beatmapsets/${setId}/download?video=${video}`;
}

export function publicBeatmapDownloadUrl(
  beatmapId: number,
  video: boolean,
): string {
  return `/api/beatmaps/${beatmapId}/download?video=${video}`;
}
