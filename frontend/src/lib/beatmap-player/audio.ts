import { clamp } from "./utils/time";

export interface AudioCallbacks {
  onDurationChange?: (durationMs: number | null) => void;
  onWaiting?: () => void;
  onPlaying?: () => void;
  onEnded?: () => void;
  onError?: (message: string) => void;
}

const MIN_PLAYBACK_RATE = 0.25;
const MAX_PLAYBACK_RATE = 4.0;

/**
 * 封装 HTMLAudioElement，统一对外使用毫秒。
 */
export class PlayerAudio {
  private el: HTMLAudioElement;
  private callbacks: AudioCallbacks;
  private hasSource = false;
  private listeners: Array<[keyof HTMLMediaElementEventMap, EventListener]> =
    [];

  constructor(callbacks: AudioCallbacks = {}) {
    this.callbacks = callbacks;
    this.el = document.createElement("audio");
    this.el.preload = "metadata";
    this.el.crossOrigin = "anonymous";
    this.bindEvents();
  }

  private bindEvents(): void {
    const add = (
      event: keyof HTMLMediaElementEventMap,
      handler: EventListener,
    ) => {
      this.el.addEventListener(event, handler);
      this.listeners.push([event, handler]);
    };

    add("loadedmetadata", () => {
      this.callbacks.onDurationChange?.(this.durationMs);
    });
    add("durationchange", () => {
      this.callbacks.onDurationChange?.(this.durationMs);
    });
    add("waiting", () => {
      if (this.hasSource) this.callbacks.onWaiting?.();
    });
    add("playing", () => {
      if (this.hasSource) this.callbacks.onPlaying?.();
    });
    add("ended", () => {
      if (this.hasSource) this.callbacks.onEnded?.();
    });
    add("error", () => {
      if (!this.hasSource) return;
      const code = this.el.error?.code;
      const detail =
        code === MediaError.MEDIA_ERR_ABORTED
          ? "音频加载被中止"
          : code === MediaError.MEDIA_ERR_NETWORK
            ? "音频网络加载失败"
            : code === MediaError.MEDIA_ERR_DECODE
              ? "音频解码失败"
              : code === MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED
                ? "音频格式不支持或资源不可用"
                : "音频加载出错";
      this.callbacks.onError?.(detail);
    });
  }

  load(url: string | null): void {
    this.el.pause();
    if (url) {
      this.hasSource = true;
      this.el.src = url;
      this.el.load();
    } else {
      this.hasSource = false;
      this.el.removeAttribute("src");
      this.el.load();
    }
  }

  get loaded(): boolean {
    return this.hasSource && !this.el.error;
  }

  get advancing(): boolean {
    return !this.el.paused && !this.el.seeking &&
      this.el.readyState >= HTMLMediaElement.HAVE_FUTURE_DATA;
  }

  get paused(): boolean {
    return this.el.paused;
  }

  get ended(): boolean {
    return this.el.ended;
  }

  get currentMs(): number {
    const t = this.el.currentTime;
    return Number.isFinite(t) ? t * 1000 : 0;
  }

  get durationMs(): number | null {
    const d = this.el.duration;
    return Number.isFinite(d) && d > 0 ? d * 1000 : null;
  }

  seekMs(ms: number): void {
    if (!this.hasSource) return;
    const maxMs = this.durationMs ?? Math.max(0, ms);
    const targetSec = clamp(ms, 0, maxMs) / 1000;
    try {
      this.el.currentTime = targetSec;
    } catch {
      // 媒体尚未就绪时忽略
    }
  }

  async play(): Promise<void> {
    if (!this.hasSource) return;
    await this.el.play();
  }

  pause(): void {
    this.el.pause();
  }

  setVolume(volume: number): void {
    this.el.volume = clamp(volume, 0, 1);
  }

  setMuted(muted: boolean): void {
    this.el.muted = muted;
  }

  setPlaybackRate(rate: number): number {
    const clamped = clamp(rate, MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
    try {
      this.el.playbackRate = clamped;
      return this.el.playbackRate;
    } catch {
      return this.el.playbackRate;
    }
  }

  setPreservesPitch(enabled: boolean): void {
    const el = this.el as HTMLAudioElement & {
      preservesPitch?: boolean;
      webkitPreservesPitch?: boolean;
    };
    if ("preservesPitch" in el) el.preservesPitch = enabled;
    if ("webkitPreservesPitch" in el) el.webkitPreservesPitch = enabled;
  }

  detach(): HTMLAudioElement {
    this.hasSource = false;
    for (const [event, handler] of this.listeners) {
      this.el.removeEventListener(event, handler);
    }
    this.listeners = [];
    return this.el;
  }

  destroy(): void {
    this.detach();
    this.el.pause();
    this.el.removeAttribute("src");
    this.el.load();
  }
}
