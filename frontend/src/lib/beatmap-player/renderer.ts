import type { PreviewOptions, PreviewSession } from "@spring/osu-preview";
import { loadPreviewWasm } from "./wasm";

export interface RendererMetrics {
  absoluteStartMs: number;
  durationMs: number;
  beatmapSpeed: number;
  mode: string;
  backend: string;
  width: number;
  height: number;
}

/**
 * 管理 WASM PreviewSession、Canvas 尺寸同步与单帧渲染。
 */
export class PlayerRenderer {
  private session: PreviewSession | null = null;
  private canvas: HTMLCanvasElement | null = null;
  private resizeObserver: ResizeObserver | null = null;
  private onResizeCallback: (() => void) | null = null;

  async init(
    bytes: Uint8Array,
    canvas: HTMLCanvasElement,
    options: PreviewOptions,
    onResize?: () => void,
  ): Promise<RendererMetrics> {
    this.destroy();
    const wasm = await loadPreviewWasm();
    const { width, height } = this.computeCanvasSize(canvas);
    canvas.width = width;
    canvas.height = height;

    const session = await wasm.PreviewSession.create(bytes, canvas, {
      ...options,
      width,
      height,
    });

    if (options.autoplayStrategy === "neural" && session.mode() === "standard" && options.showCursor) {
      const steps = session.neuralSteps?.();
      if (steps === 0) {
        session.free();
        throw new Error("当前谱面未生成模型轨迹, 请检查谱面或切换光标策略");
      }
      if (steps === undefined) {
        console.warn("当前 WASM 无法确认模型推理, 请更新 WASM Lite 并刷新页面");
      }
    }
    this.session = session;
    this.canvas = canvas;
    this.onResizeCallback = onResize ?? null;
    this.observeResize(canvas);

    return this.getMetrics();
  }

  private computeCanvasSize(canvas: HTMLCanvasElement): {
    width: number;
    height: number;
  } {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const rect = canvas.getBoundingClientRect();
    const cssWidth = rect.width || canvas.clientWidth || 960;
    const cssHeight = rect.height || canvas.clientHeight || 540;
    return {
      width: Math.max(1, Math.round(cssWidth * dpr)),
      height: Math.max(1, Math.round(cssHeight * dpr)),
    };
  }

  private observeResize(canvas: HTMLCanvasElement): void {
    if (typeof ResizeObserver === "undefined") return;
    this.resizeObserver = new ResizeObserver(() => {
      if (!this.session || !this.canvas) return;
      const { width, height } = this.computeCanvasSize(this.canvas);
      if (width === this.session.width() && height === this.session.height())
        return;
      this.canvas.width = width;
      this.canvas.height = height;
      try {
        this.session.resize(width, height);
        this.onResizeCallback?.();
      } catch (err) {
        console.error("Canvas resize 失败:", err);
      }
    });
    this.resizeObserver.observe(canvas);
  }

  get active(): boolean {
    return this.session !== null;
  }

  getMetrics(): RendererMetrics {
    if (!this.session) {
      throw new Error("渲染会话尚未初始化");
    }
    return {
      absoluteStartMs: this.session.absoluteStartMs(),
      durationMs: this.session.durationMs(),
      beatmapSpeed: this.session.beatmapSpeed(),
      mode: this.session.mode(),
      backend: this.session.backend(),
      width: this.session.width(),
      height: this.session.height(),
    };
  }

  renderAt(chartMs: number): boolean {
    if (!this.session) return false;
    return this.session.renderAt(chartMs);
  }

  setMods(mods: string[]): RendererMetrics {
    if (!this.session) {
      throw new Error("渲染会话尚未初始化");
    }
    this.session.setMods(mods);
    return this.getMetrics();
  }

  setShowCursor(enabled: boolean): void {
    this.session?.setShowCursor(enabled);
  }

  setShowCatcher(enabled: boolean): void {
    this.session?.setShowCatcher(enabled);
  }

  destroy(): void {
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.onResizeCallback = null;
    if (this.session) {
      try {
        this.session.free();
      } catch {
        // 忽略重复释放
      }
      this.session = null;
    }
    this.canvas = null;
  }
}
