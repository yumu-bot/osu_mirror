import { PlayerAudio } from "./audio";
import { PlayerRenderer } from "./renderer";
import { loadPreviewWasm } from "./wasm";
import { clamp } from "./utils/time";
import type {
  BeatmapInfo,
  BeatmapPlayerSource,
  ModInfo,
  PlayerStatus,
  PreviewBackend,
} from "./types";

function toErrorMessage(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message) return err.message;
  return fallback;
}

/**
 * 单个谱面预览播放器实例的响应式状态与控制逻辑（Svelte 5 Runes）。
 */
export class BeatmapPlayerController {
  status = $state<PlayerStatus>("idle");
  error = $state<string | null>(null);
  audioWarning = $state<string | null>(null);

  // 谱面与渲染信息
  beatmapInfo = $state<BeatmapInfo | null>(null);
  mode = $state<string>("");
  backend = $state<string>("");
  supportedMods = $state<ModInfo[]>([]);
  activeMods = $state<string[]>([]);

  // 时间轴（毫秒，绝对时间）
  absoluteStartMs = $state(0);
  durationMs = $state(0);
  currentMs = $state(0);
  audioDurationMs = $state<number | null>(null);
  beatmapSpeed = $state(1);

  // 播放控制
  userSpeed = $state(1);
  preservesPitch = $state(true);
  volume = $state(0.7);
  muted = $state(false);
  showCursor = $state(true);
  showCatcher = $state(true);
  isScrubbing = $state(false);

  // 派生属性
  get absoluteEndMs(): number {
    return this.absoluteStartMs + this.durationMs;
  }

  get relativeCurrentMs(): number {
    return clamp(
      this.currentMs - this.absoluteStartMs,
      0,
      Math.max(0, this.durationMs),
    );
  }

  get effectiveSpeed(): number {
    return this.userSpeed * this.beatmapSpeed;
  }

  get previewTimeMs(): number | null {
    const raw = this.beatmapInfo?.preview_time;
    return typeof raw === "number" && Number.isFinite(raw) && raw >= 0
      ? raw
      : null;
  }

  private audio: PlayerAudio | null = null;
  private renderer = new PlayerRenderer();
  private canvas: HTMLCanvasElement | null = null;
  private resetCanvasFn: (() => Promise<HTMLCanvasElement | null>) | null =
    null;
  private abortController: AbortController | null = null;
  private loadSeq = 0;

  private rafId: number | null = null;
  private lastWallMs: number | null = null;
  private pendingRenderMs: number | null = null;
  private wasPlayingBeforeScrub = false;
  private scrubTargetMs: number | null = null;
  private wantPlay = false;

  attachCanvas(
    canvas: HTMLCanvasElement | null,
    resetCanvas?: () => Promise<HTMLCanvasElement | null>,
  ): void {
    this.canvas = canvas;
    if (resetCanvas) {
      this.resetCanvasFn = resetCanvas;
    }
  }

  private ensureAudio(): PlayerAudio {
    if (!this.audio) {
      this.audio = new PlayerAudio({
        onDurationChange: (durationMs) => {
          this.audioDurationMs = durationMs;
        },
        onWaiting: () => {
          if (this.wantPlay && !this.isScrubbing) {
            this.status = "buffering";
          }
        },
        onPlaying: () => {
          this.audioWarning = null;
          if (this.wantPlay && !this.isScrubbing) {
            this.status = "playing";
          }
        },
        onEnded: () => {
          // 音频自然结束后，如果谱面还有尾声，由虚拟时钟继续推进到 absoluteEndMs
          if (this.wantPlay && this.currentMs < this.absoluteEndMs) {
            this.lastWallMs = performance.now();
          } else {
            this.wantPlay = false;
            this.status = "paused";
          }
        },
        onSeeked: (ms) => {
          if (!this.isScrubbing && this.inAudioRange(ms)) {
            this.currentMs = ms;
            this.requestSingleRender(ms);
          }
        },
        onError: (msg) => {
          this.audioWarning = msg;
          if (this.status === "buffering") {
            this.status = this.wantPlay ? "playing" : "paused";
          }
        },
      });
      this.audio.setVolume(this.volume);
      this.audio.setMuted(this.muted);
      this.audio.setPreservesPitch(this.preservesPitch);
    }
    return this.audio;
  }

  private inAudioRange(ms: number): boolean {
    if (!this.audio?.loaded) return false;
    if (ms < 0) return false;
    if (this.audioDurationMs !== null && ms >= this.audioDurationMs)
      return false;
    return true;
  }

  private syncAudioRate(): void {
    this.audio?.setPlaybackRate(this.effectiveSpeed);
  }

  async load(source: BeatmapPlayerSource): Promise<void> {
    if (!this.canvas) {
      this.error = "Canvas 尚未挂载";
      this.status = "error";
      return;
    }

    const seq = ++this.loadSeq;
    this.stopLoop();
    this.abortController?.abort();
    this.abortController = new AbortController();
    const signal = this.abortController.signal;

    this.wantPlay = false;
    this.isScrubbing = false;
    this.error = null;
    this.audioWarning = null;
    this.status = "loading";
    this.renderer.destroy();

    const audio = this.ensureAudio();
    audio.load(source.audioUrl ?? null);
    this.audioDurationMs = null;

    try {
      const [wasm, osuBytes] = await Promise.all([
        loadPreviewWasm(),
        source.osuBytes
          ? Promise.resolve(source.osuBytes)
          : this.fetchOsuBytes(source.osuUrl, signal),
      ]);

      if (seq !== this.loadSeq) return;

      let info: BeatmapInfo | null = null;
      try {
        info = wasm.beatmapInfo(osuBytes);
      } catch {
        info = null;
      }

      const showCursor = source.showCursor ?? this.showCursor;
      const showCatcher = source.showCatcher ?? this.showCatcher;
      const mods = source.mods ?? this.activeMods;
      const requestedBackend: PreviewBackend = source.backend ?? "auto";

      const metrics = await this.initRendererWithFallback(
        osuBytes,
        requestedBackend,
        {
          mods,
          convert: source.convert,
          showCursor,
          showCatcher,
        },
        seq,
      );

      if (!metrics || seq !== this.loadSeq) {
        this.renderer.destroy();
        return;
      }

      this.beatmapInfo = info;
      this.mode = metrics.mode;
      this.backend = metrics.backend;
      this.absoluteStartMs = metrics.absoluteStartMs;
      this.durationMs = metrics.durationMs;
      this.beatmapSpeed = metrics.beatmapSpeed;
      this.activeMods = [...mods];
      this.showCursor = showCursor;
      this.showCatcher = showCatcher;
      this.currentMs = metrics.absoluteStartMs;

      try {
        this.supportedMods = wasm.supportedMods(metrics.mode);
      } catch {
        this.supportedMods = [];
      }

      this.syncAudioRate();
      this.status = "ready";
      this.requestSingleRender(this.currentMs);
    } catch (err) {
      if (seq !== this.loadSeq) return;
      if (signal.aborted) return;
      this.error = toErrorMessage(err, "加载谱面预览失败");
      this.status = "error";
    }
  }

  private async initRendererWithFallback(
    osuBytes: Uint8Array,
    requestedBackend: PreviewBackend,
    baseOptions: {
      mods: string[];
      convert?: string;
      showCursor: boolean;
      showCatcher: boolean;
    },
    seq: number,
  ) {
    const onResize = () => {
      this.requestSingleRender(this.currentMs);
    };

    const tryInit = async (backend: "webgpu" | "webgl2") => {
      if (!this.canvas) {
        throw new Error("Canvas 尚未挂载");
      }
      return this.renderer.init(
        osuBytes,
        this.canvas,
        { ...baseOptions, backend },
        onResize,
      );
    };

    if (requestedBackend !== "auto") {
      return tryInit(requestedBackend);
    }

    const hasWebGpuApi = typeof navigator !== "undefined" && "gpu" in navigator;
    if (!hasWebGpuApi) {
      return tryInit("webgl2");
    }

    try {
      return await tryInit("webgpu");
    } catch (webgpuErr) {
      if (seq !== this.loadSeq) return null;
      console.warn("WebGPU 初始化失败，自动回退到 WebGL2:", webgpuErr);
      if (this.resetCanvasFn) {
        this.canvas = await this.resetCanvasFn();
      }
      if (seq !== this.loadSeq) return null;
      try {
        return await tryInit("webgl2");
      } catch (webglErr) {
        throw new Error(
          `WebGPU 与 WebGL2 均初始化失败（WebGPU: ${toErrorMessage(webgpuErr, "未知错误")}；WebGL2: ${toErrorMessage(webglErr, "未知错误")}）`,
        );
      }
    }
  }

  private async fetchOsuBytes(
    url: string | undefined,
    signal: AbortSignal,
  ): Promise<Uint8Array> {
    if (!url) {
      throw new Error("未提供 .osu 地址或文件");
    }
    const res = await fetch(url, { signal, credentials: "omit" });
    if (!res.ok) {
      throw new Error(`获取 .osu 失败（HTTP ${res.status}）`);
    }
    return new Uint8Array(await res.arrayBuffer());
  }

  async play(): Promise<void> {
    if (!this.renderer.active) return;
    if (this.currentMs >= this.absoluteEndMs) {
      this.currentMs = this.absoluteStartMs;
    }
    this.wantPlay = true;
    this.audioWarning = null;
    this.lastWallMs = performance.now();
    this.syncAudioRate();

    if (this.inAudioRange(this.currentMs) && this.audio) {
      this.audio.seekMs(this.currentMs);
      try {
        await this.audio.play();
        if (this.wantPlay) {
          this.status = "playing";
        }
      } catch (err) {
        this.wantPlay = false;
        this.status = "paused";
        this.audioWarning = toErrorMessage(
          err,
          "浏览器拒绝自动播放，请再次点击播放",
        );
        return;
      }
    } else {
      this.status = "playing";
    }

    this.startLoop();
  }

  pause(): void {
    this.wantPlay = false;
    this.audio?.pause();
    this.lastWallMs = null;
    if (this.renderer.active) {
      this.status = "paused";
      this.requestSingleRender(this.currentMs);
    }
  }

  togglePlay(): void {
    if (
      this.wantPlay ||
      this.status === "playing" ||
      this.status === "buffering"
    ) {
      this.pause();
    } else {
      void this.play();
    }
  }

  seekToAbsoluteMs(targetMs: number): void {
    if (!this.renderer.active) return;
    const clamped = clamp(targetMs, this.absoluteStartMs, this.absoluteEndMs);
    this.currentMs = clamped;
    this.lastWallMs = performance.now();

    if (this.audio?.loaded) {
      if (this.inAudioRange(clamped)) {
        this.audio.seekMs(clamped);
        if (this.wantPlay && this.audio.paused) {
          void this.audio.play().catch((err) => {
            this.audioWarning = toErrorMessage(err, "音频恢复播放失败");
          });
        }
      } else {
        this.audio.pause();
      }
    }

    this.requestSingleRender(clamped);
  }

  seekToRelativeMs(relativeMs: number): void {
    this.seekToAbsoluteMs(this.absoluteStartMs + relativeMs);
  }

  jumpToPreviewTime(): void {
    if (this.previewTimeMs !== null) {
      this.seekToAbsoluteMs(this.previewTimeMs);
    }
  }

  beginScrub(): void {
    if (!this.renderer.active || this.isScrubbing) return;
    this.wasPlayingBeforeScrub =
      this.wantPlay || this.status === "playing" || this.status === "buffering";
    this.isScrubbing = true;
    this.wantPlay = false;
    this.audio?.pause();
    this.status = "paused";
  }

  updateScrub(relativeMs: number): void {
    if (!this.renderer.active) return;
    const target = clamp(
      this.absoluteStartMs + relativeMs,
      this.absoluteStartMs,
      this.absoluteEndMs,
    );
    this.currentMs = target;
    this.scrubTargetMs = target;
    this.startLoop();
  }

  endScrub(relativeMs?: number): void {
    if (!this.isScrubbing) return;
    const target =
      relativeMs !== undefined
        ? clamp(
            this.absoluteStartMs + relativeMs,
            this.absoluteStartMs,
            this.absoluteEndMs,
          )
        : (this.scrubTargetMs ?? this.currentMs);

    this.isScrubbing = false;
    this.scrubTargetMs = null;
    this.currentMs = target;

    if (this.audio?.loaded && this.inAudioRange(target)) {
      this.audio.seekMs(target);
    }

    this.requestSingleRender(target);

    if (this.wasPlayingBeforeScrub) {
      void this.play();
    }
  }

  setUserSpeed(rate: number): void {
    this.userSpeed = clamp(rate, 0.25, 2.0);
    this.syncAudioRate();
  }

  setPreservesPitch(enabled: boolean): void {
    this.preservesPitch = enabled;
    this.audio?.setPreservesPitch(enabled);
  }

  setVolume(volume: number): void {
    this.volume = clamp(volume, 0, 1);
    this.audio?.setVolume(this.volume);
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    this.audio?.setMuted(muted);
  }

  setShowCursor(enabled: boolean): void {
    this.showCursor = enabled;
    this.renderer.setShowCursor(enabled);
    this.requestSingleRender(this.currentMs);
  }

  setShowCatcher(enabled: boolean): void {
    this.showCatcher = enabled;
    this.renderer.setShowCatcher(enabled);
    this.requestSingleRender(this.currentMs);
  }

  applyMods(mods: string[]): string | null {
    if (!this.renderer.active) return "预览尚未加载";
    try {
      const metrics = this.renderer.setMods(mods);
      this.activeMods = [...mods];
      this.absoluteStartMs = metrics.absoluteStartMs;
      this.durationMs = metrics.durationMs;
      this.beatmapSpeed = metrics.beatmapSpeed;
      this.currentMs = clamp(
        this.currentMs,
        this.absoluteStartMs,
        this.absoluteEndMs,
      );
      this.syncAudioRate();
      this.requestSingleRender(this.currentMs);
      return null;
    } catch (err) {
      return toErrorMessage(err, "应用 Mod 失败");
    }
  }

  private requestSingleRender(ms: number): void {
    this.pendingRenderMs = ms;
    this.startLoop();
  }

  private startLoop(): void {
    if (this.rafId !== null) return;
    this.rafId = requestAnimationFrame(this.tick);
  }

  private stopLoop(): void {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.lastWallMs = null;
    this.pendingRenderMs = null;
  }

  private tick = (now: number): void => {
    this.rafId = null;
    if (!this.renderer.active) return;

    // 1. 拖动中：合并同一帧内的多次移动，仅绘制最新目标
    if (this.isScrubbing) {
      if (this.scrubTargetMs !== null) {
        const target = this.scrubTargetMs;
        if (this.safeRender(target)) {
          if (this.scrubTargetMs === target) {
            this.scrubTargetMs = null;
          }
        } else {
          this.startLoop();
        }
      }
      return;
    }

    // 2. 播放中：在音频区间内跟随 HTMLAudioElement，区间外使用虚拟时钟
    if (this.wantPlay) {
      const dt =
        this.lastWallMs !== null ? Math.max(0, now - this.lastWallMs) : 0;
      this.lastWallMs = now;

      if (this.inAudioRange(this.currentMs) && this.audio) {
        if (this.audio.paused && !this.audio.ended) {
          this.audio.seekMs(this.currentMs);
          void this.audio.play().catch((err) => {
            this.audioWarning = toErrorMessage(err, "音频播放失败");
          });
        }
        if (!this.audio.paused) {
          this.currentMs = this.audio.currentMs;
        }
      } else {
        // 负时间前奏、歌尾或无音频模式
        const prev = this.currentMs;
        const next = prev + dt * this.effectiveSpeed;
        if (prev < 0 && next >= 0 && this.audio?.loaded) {
          this.currentMs = 0;
          this.audio.seekMs(0);
          void this.audio.play().catch((err) => {
            this.audioWarning = toErrorMessage(err, "进入音频区间时播放失败");
          });
        } else {
          this.currentMs = Math.min(next, this.absoluteEndMs);
        }
      }

      if (this.currentMs >= this.absoluteEndMs) {
        this.currentMs = this.absoluteEndMs;
        this.safeRender(this.currentMs);
        this.pause();
        return;
      }

      this.safeRender(this.currentMs);
      if (this.wantPlay) {
        this.startLoop();
      }
      return;
    }

    // 3. 暂停 / 就绪时的单帧重绘（GPU 忙碌时自动在下一帧重试）
    if (this.pendingRenderMs !== null) {
      const target = this.pendingRenderMs;
      if (this.safeRender(target)) {
        if (this.pendingRenderMs === target) {
          this.pendingRenderMs = null;
        }
      } else {
        this.startLoop();
      }
    }
  };

  private safeRender(ms: number): boolean {
    try {
      return this.renderer.renderAt(ms);
    } catch (err) {
      this.wantPlay = false;
      this.audio?.pause();
      this.stopLoop();
      this.error = toErrorMessage(err, "渲染帧失败");
      this.status = "error";
      return true;
    }
  }

  detachPlayingAudio(): HTMLAudioElement | null {
    if (!this.audio?.loaded || this.audio.paused || this.audio.ended)
      return null;
    const audio = this.audio.detach();
    this.audio = null;
    return audio;
  }

  destroy(): void {
    this.loadSeq++;
    this.stopLoop();
    this.abortController?.abort();
    this.abortController = null;
    this.renderer.destroy();
    this.audio?.destroy();
    this.audio = null;
    this.canvas = null;
  }
}
