import { beatmapBackgroundUrl } from "#lib/api/client";

export interface GlobalAudioMeta {
  bid?: number;
  artist?: string;
  sid?: number;
  title: string;
  subtitle?: string;
}

type AudioCommand = ["pause" | "close"] | ["seek" | "setPlaybackRate", number];
type AudioMessage =
  | { type: "hello" }
  | { type: "control"; owner: string; command: AudioCommand }
  | {
      type: "state";
      owner: string;
      state: ReturnType<GlobalAudioStore["snapshot"]>;
    };

const audioKey = "osu-global-audio-v1";
const volumeKey = "osu-global-audio-volume-v1";

class GlobalAudioStore {
  src = $state<string | null>(null);
  sid = $state<number | null>(null);
  bid = $state<number | null>(null);
  artist = $state("");
  title = $state("");
  subtitle = $state("");
  playing = $state(false);
  currentTime = $state(0);
  duration = $state(0);
  volume = $state(0.8);
  muted = $state(false);
  playbackRate = $state(1);
  visible = $state(false);
  error = $state("");

  private el: HTMLAudioElement | null = null;
  private channel?: BroadcastChannel;
  private owner = $state("");
  private local = $state(false);

  snapshot() {
    const {
      src,
      title,
      subtitle,
      playing,
      currentTime,
      duration,
      playbackRate,
      visible,
      error,
    } = this;
    return {
      src,
      sid: this.sid,
      bid: this.bid,
      artist: this.artist,
      title,
      subtitle,
      playing,
      currentTime,
      duration,
      playbackRate,
      visible,
      error,
    };
  }

  broadcast() {
    if (this.local) {
      this.channel?.postMessage({
        type: "state",
        owner: this.owner,
        state: this.snapshot(),
      });
    }
  }

  private claim() {
    // 同时点播时, 所有标签页按相同顺序选出唯一的音源.
    const timestamp = Math.max(
      Date.now(),
      Number(this.owner.split(":")[0]) + 1,
    );
    this.owner = `${timestamp}:${Math.random()}`;
    this.local = true;
  }

  private forward(command: AudioCommand) {
    if (this.local || !this.channel) return false;
    if (!this.owner || !this.playing) {
      if (this.src) this.claim();
      return false;
    }
    this.channel.postMessage({ type: "control", owner: this.owner, command });
    return true;
  }

  connect() {
    const restoreVolume = () => {
      try {
        const saved = localStorage.getItem(volumeKey);
        if (!saved) return;
        const { volume, muted } = JSON.parse(saved);
        if (
          Number.isFinite(volume) &&
          volume >= 0 &&
          volume <= 1 &&
          typeof muted === "boolean"
        ) {
          this.applyVolume(volume, muted);
        }
      } catch {
        /* 存储不可用时保留当前音量 */
      }
    };
    const onStorage = (event: StorageEvent) => {
      if (event.key === volumeKey) restoreVolume();
    };
    const start = () => {
      restoreVolume();
      window.addEventListener("storage", onStorage);
      if (!("BroadcastChannel" in window)) return;
      this.channel = new BroadcastChannel(audioKey);
      this.channel.onmessage = ({ data }: MessageEvent<AudioMessage>) => {
        if (data.type === "hello") {
          this.broadcast();
        } else if (data.type === "control") {
          if (!this.local || data.owner !== this.owner) return;
          const [action, value] = data.command;
          if (action === "pause") this.pause();
          else if (action === "close") this.close();
          else if (typeof value === "number") this[action](value);
        } else if (data.type === "state" && data.owner >= this.owner) {
          this.local = false;
          this.owner = data.owner;
          this.releaseAudio();
          Object.assign(this, data.state);
        }
      };
      this.channel.postMessage({ type: "hello" });
    };
    const stop = () => {
      window.removeEventListener("storage", onStorage);
      this.currentTime = this.getLiveCurrentTime();
      this.playing = false;
      this.broadcast();
      try {
        if (this.visible)
          sessionStorage.setItem(audioKey, JSON.stringify(this.snapshot()));
        else sessionStorage.removeItem(audioKey);
      } catch {
        /* 浏览器可能禁用存储 */
      }
      this.releaseAudio();
      this.channel?.close();
      this.channel = undefined;
      this.local = false;
      this.owner = "";
    };
    try {
      const saved = sessionStorage.getItem(audioKey);
      const navigation = performance.getEntriesByType(
        "navigation",
      )[0] as PerformanceNavigationTiming;
      if (saved && navigation?.type === "reload") {
        Object.assign(this, JSON.parse(saved), { playing: false, error: "" });
        this.owner = `0:${Math.random()}`;
        this.local = true;
      }
    } catch {
      /* 存储不可用时保持初始状态 */
    }
    start();
    const restore = (event: PageTransitionEvent) => {
      if (event.persisted) start();
    };
    window.addEventListener("pagehide", stop);
    window.addEventListener("pageshow", restore);
    return () => {
      window.removeEventListener("pagehide", stop);
      window.removeEventListener("pageshow", restore);
      stop();
    };
  }

  private releaseAudio() {
    if (!this.el) return;
    if (navigator.mediaSession) navigator.mediaSession.metadata = null;
    this.el.pause();
    this.el.removeAttribute("src");
    this.el.load();
    this.el = null;
  }

  private setMetadata(meta?: GlobalAudioMeta) {
    if (meta) {
      this.bid = meta.bid ?? null;
      this.artist = meta.artist ?? "";
      this.sid = meta.sid ?? null;
      this.title = meta.title;
      this.subtitle = meta.subtitle ?? "";
    }
    if (!navigator.mediaSession || typeof MediaMetadata === "undefined") return;
    navigator.mediaSession.metadata = new MediaMetadata({
      title: this.title,
      artist: this.artist,
      artwork: this.bid ? [{ src: beatmapBackgroundUrl(this.bid) }] : [],
    });
  }

  adopt(audio: HTMLAudioElement, meta: GlobalAudioMeta): void {
    this.releaseAudio();
    this.claim();
    this.src = audio.getAttribute("src");
    this.setMetadata(meta);
    this.currentTime = audio.currentTime;
    this.duration = Number.isFinite(audio.duration) ? audio.duration : 0;
    this.playbackRate = audio.playbackRate;
    this.error = "";
    this.visible = true;
    this.playing = true;
    this.getAudio(audio);
  }

  private getAudio(incoming?: HTMLAudioElement): HTMLAudioElement | null {
    if (typeof window === "undefined") return null;
    if (!this.el) {
      const audio = incoming ?? new Audio();
      const listen = (event: string, handler: () => void) => {
        audio.addEventListener(event, () => {
          if (this.el === audio) handler();
        });
      };
      audio.preload = "metadata";
      audio.volume = this.volume;
      audio.muted = this.muted;
      audio.playbackRate = this.playbackRate;

      listen("play", () => {
        this.playing = true;
        this.visible = true;
        this.error = "";
      });
      listen("pause", () => {
        this.playing = false;
      });
      listen("ended", () => {
        this.playing = false;
      });
      listen("timeupdate", () => {
        this.currentTime = audio.currentTime || 0;
      });
      listen("loadedmetadata", () => {
        this.duration = Number.isFinite(audio.duration) ? audio.duration : 0;
      });
      listen("durationchange", () => {
        this.duration = Number.isFinite(audio.duration) ? audio.duration : 0;
      });
      listen("volumechange", () => {
        this.volume = audio.volume;
        this.muted = audio.muted;
      });
      listen("ratechange", () => {
        this.playbackRate = audio.playbackRate;
      });
      listen("error", () => {
        this.playing = false;
        this.error = "音频加载失败";
      });

      this.el = audio;
    }
    return this.el;
  }

  isCurrent(url: string): boolean {
    return this.src === url;
  }

  /** 读取底层 HTMLAudioElement 的实时播放时间（秒），避免 timeupdate 节流导致的滞后 */
  getLiveCurrentTime(): number {
    return this.el ? this.el.currentTime || 0 : this.currentTime;
  }

  load(url: string, meta?: GlobalAudioMeta, startTime?: number): void {
    const audio = this.getAudio();
    if (!audio) return;

    this.error = "";
    if (meta || this.src !== url || !audio.hasAttribute("src")) {
      this.setMetadata(meta ?? (this.src === url ? undefined : { title: "" }));
    }

    if (this.src !== url || !audio.hasAttribute("src")) {
      this.src = url;
      this.currentTime = 0;
      this.duration = 0;
      audio.src = url;
      audio.load();
    }

    if (startTime !== undefined && Number.isFinite(startTime)) {
      try {
        audio.currentTime = Math.max(0, startTime);
        this.currentTime = audio.currentTime;
      } catch {
        // metadata 尚未就绪时忽略
      }
    }
  }

  async play(
    url?: string,
    meta?: GlobalAudioMeta,
    startTime?: number,
  ): Promise<void> {
    const source = url ?? this.src;
    if (!source) return;
    this.claim();
    if (!this.el && source === this.src && startTime === undefined) {
      startTime =
        this.duration && this.currentTime >= this.duration
          ? 0
          : this.currentTime;
    }
    const audio = this.getAudio();
    if (!audio) return;

    this.load(source, meta, startTime);

    this.visible = true;
    try {
      await audio.play();
    } catch (e) {
      if (this.el === audio && (e as DOMException)?.name !== "AbortError") {
        this.error = "无法播放音频";
      }
    }
  }

  pause(): void {
    if (this.forward(["pause"])) return;
    this.el?.pause();
  }

  toggle(url?: string, meta?: GlobalAudioMeta): void {
    if (url && this.src !== url) {
      void this.play(url, meta);
      return;
    }
    if (this.playing) {
      this.pause();
    } else {
      void this.play();
    }
  }

  seek(timeSec: number): void {
    if (!Number.isFinite(timeSec) || this.forward(["seek", timeSec])) return;
    const clamped = Math.max(
      0,
      this.duration > 0 ? Math.min(timeSec, this.duration) : timeSec,
    );
    try {
      if (this.el) this.el.currentTime = clamped;
      this.currentTime = clamped;
    } catch {
      // ignore
    }
  }

  private applyVolume(volume: number, muted: boolean): void {
    this.volume = volume;
    this.muted = muted;
    if (this.el) {
      this.el.volume = volume;
      this.el.muted = muted;
    }
  }

  private saveVolume(volume: number, muted: boolean): void {
    this.applyVolume(volume, muted);
    try {
      localStorage.setItem(volumeKey, JSON.stringify({ volume, muted }));
    } catch {
      /* 浏览器可能禁用存储 */
    }
  }

  setVolume(value: number): void {
    if (!Number.isFinite(value)) return;
    const volume = Math.max(0, Math.min(1, value));
    this.saveVolume(volume, volume === 0 && this.muted);
  }

  setMuted(muted: boolean): void {
    this.saveVolume(this.volume, muted);
  }

  setPlaybackRate(rate: number): void {
    if (this.forward(["setPlaybackRate", rate])) return;
    if (!Number.isFinite(rate) || rate <= 0) return;
    this.playbackRate = rate;
    if (this.el) {
      this.el.playbackRate = rate;
    }
  }

  close(): void {
    if (this.forward(["close"])) return;
    this.releaseAudio();
    this.src = null;
    this.sid = null;
    this.playing = false;
    this.currentTime = 0;
    this.duration = 0;
    this.visible = false;
    this.error = "";
  }
}

export const globalAudio = new GlobalAudioStore();
