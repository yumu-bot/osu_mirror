declare module "@spring/osu-preview" {
  export interface PreviewOptions {
    width?: number;
    height?: number;
    backend?: "webgpu" | "webgl2";
    mods?: string[];
    convert?: string;
    autoplayStrategy?: "default" | "human" | "lazy" | "neural";
    showCursor?: boolean;
    showCatcher?: boolean;
  }

  export interface ModInfo {
    token: string;
    parameterized: boolean;
  }

  export interface BeatmapInfo {
    title?: string;
    title_unicode?: string;
    artist?: string;
    artist_unicode?: string;
    creator?: string;
    version?: string;
    mode?: string | number;
    preview_time?: number;
    audio_lead_in?: number;
    [key: string]: unknown;
  }

  export class PreviewSession {
    static create(
      bytes: Uint8Array,
      canvas: HTMLCanvasElement,
      options?: PreviewOptions,
    ): Promise<PreviewSession>;
    renderAt(chartMs: number): boolean;
    neuralSteps?(): number;
    setMods(mods: string[]): void;
    setShowCursor(enabled: boolean): void;
    setShowCatcher(enabled: boolean): void;
    resize(width: number, height: number): void;
    durationMs(): number;
    absoluteStartMs(): number;
    beatmapSpeed(): number;
    width(): number;
    height(): number;
    mode(): string;
    backend(): string;
    free(): void;
  }

  export function beatmapInfo(bytes: Uint8Array): BeatmapInfo;
  export function supportedMods(mode: string): ModInfo[];
  export default function init(
    moduleOrPath?:
      | {
          module_or_path?:
            | string
            | URL
            | Request
            | Response
            | BufferSource
            | WebAssembly.Module;
        }
      | string
      | URL
      | Request
      | Response
      | BufferSource
      | WebAssembly.Module,
  ): Promise<unknown>;
}

declare module "@spring/osu-preview/wasm?url" {
  const url: string;
  export default url;
}
