import type { BeatmapInfo, ModInfo, PreviewOptions } from "@spring/osu-preview";

export type { BeatmapInfo, ModInfo, PreviewOptions };

export type PreviewBackend = "auto" | "webgpu" | "webgl2";
export type AutoplayStrategy = NonNullable<PreviewOptions["autoplayStrategy"]>;

export type PlayerStatus =
  "idle" | "loading" | "ready" | "playing" | "paused" | "buffering" | "error";

export interface BeatmapPlayerSource {
  osuUrl?: string;
  osuBytes?: Uint8Array;
  audioUrl?: string;
  backend?: PreviewBackend;
  mods?: string[];
  convert?: string;
  autoplayStrategy?: AutoplayStrategy;
  showCursor?: boolean;
  showCatcher?: boolean;
}
