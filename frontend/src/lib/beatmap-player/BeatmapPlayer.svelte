<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import {
    globalAudio,
    type GlobalAudioMeta,
  } from "#lib/stores/globalAudio.svelte";
  import {
    Play,
    Pause,
    Volume2,
    VolumeX,
    RotateCcw,
    FastForward,
    Sparkles,
  } from "@lucide/svelte";
  import { BeatmapPlayerController } from "./player.svelte";
  import {
    filterPreviewMods,
    getConflictingMods,
    toggleModWithConflicts,
  } from "./mods";
  import { formatMs } from "./utils/time";
  import type { AutoplayStrategy, PreviewBackend } from "./types";

  export interface BeatmapPlayerProps {
    /** `.osu` 文件链接 */
    osuUrl?: string;
    /** 本地 `.osu` File 对象 */
    osuFile?: File | null;
    /** `.osu` 原始字节 */
    osuBytes?: Uint8Array | null;
    /** 音频资源链接（可选） */
    audioUrl?: string;
    continueAudio?: GlobalAudioMeta;
    autoplay?: boolean;
    /** 本地音频 File 对象（可选） */
    audioFile?: File | null;
    /** 渲染后端，默认 'auto'（优先 WebGPU，失败自动回退 WebGL2） */
    backend?: PreviewBackend;
    /** 转谱模式（standard / taiko / catch / mania） */
    convert?: string;
    /** 初始 Mod 列表 */
    mods?: string[];
    /** 是否显示光标 */
    showCursor?: boolean;
    /** 是否显示接盘 */
    showCatcher?: boolean;
    /** 是否显示 Mod 面板 */
    showMods?: boolean;
    /** 是否显示谱面元信息 */
    showInfo?: boolean;
    /** 是否启用键盘快捷键（Space / ArrowLeft / ArrowRight） */
    keyboardShortcuts?: boolean;
    /** 外层容器自定义 class */
    class?: string;
  }

  let {
    osuUrl,
    osuFile = null,
    osuBytes = null,
    audioUrl,
    continueAudio,
    autoplay = false,
    audioFile = null,
    backend = "auto",
    convert,
    mods,
    showCursor = true,
    showCatcher = true,
    showMods = true,
    showInfo = true,
    keyboardShortcuts = true,
    class: className = "",
  }: BeatmapPlayerProps = $props();

  const player = new BeatmapPlayerController();

  $effect(() => {
    player.setVolume(globalAudio.volume);
    player.setMuted(globalAudio.muted);
  });

  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let canvasKey = $state(0);
  let jumpMsInput = $state<number>();
  let autoplayAttempted = false;
  let draftMods = $state<string[]>([]);
  let daParamInput = $state("");
  let modError = $state<string | null>(null);

  let managedAudioObjectUrl: string | null = null;
  let loadTriggerSeq = 0;
  let selectedConvert = $state("");
  const strategies = ["default", "human", "lazy", "neural"] as const;
  const strategyLabels = {
    default: "默认",
    human: "拟人算法",
    lazy: "最省距离法",
    neural: "模型算法",
  };
  let autoplayStrategy = $state<AutoplayStrategy>("neural");
  let showStrategy = $state(false);
  let lastToggleAt = 0;
  let toggleCount = 0;
  let resume: { time: number; playing: boolean } | null = null;

  function togglePlay() {
    if (!showStrategy && player.mode === "standard") {
      const now = performance.now();
      toggleCount = now - lastToggleAt <= 600 ? toggleCount + 1 : 1;
      lastToggleAt = now;
      if (toggleCount >= 5) showStrategy = true;
    }
    player.togglePlay();
  }

  function changeStrategy(value: string) {
    const next = strategies.find((name) => name === value);
    if (!next || next === autoplayStrategy) return;
    resume = { time: player.currentMs, playing: isPlaying };
    autoplayStrategy = next;
  }

  const SPEED_MIN = 0.1;
  const SPEED_MAX = 2;
  const SPEED_STEP = 0.05;
  const SPEED_SNAP_POINTS = [0.75, 1, 1.5];
  const SPEED_SNAP_THRESHOLD = 0.04;

  function speedToPercent(speed: number): number {
    return ((speed - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)) * 100;
  }

  function handleSpeedInput(e: Event) {
    const raw = Number((e.currentTarget as HTMLInputElement).value);
    if (!Number.isFinite(raw)) return;
    const snapped = SPEED_SNAP_POINTS.find(
      (p) => Math.abs(raw - p) <= SPEED_SNAP_THRESHOLD,
    );
    const value =
      snapped ??
      Math.min(
        SPEED_MAX,
        Math.max(SPEED_MIN, Math.round(raw / SPEED_STEP) * SPEED_STEP),
      );
    player.setUserSpeed(Number(value.toFixed(2)));
  }

  $effect(() => {
    selectedConvert = convert ?? "";
  });

  function revokeManagedAudioUrl() {
    if (managedAudioObjectUrl) {
      URL.revokeObjectURL(managedAudioObjectUrl);
      managedAudioObjectUrl = null;
    }
  }

  async function resetCanvas(): Promise<HTMLCanvasElement | null> {
    canvasKey += 1;
    await tick();
    player.attachCanvas(canvasEl, resetCanvas);
    return canvasEl;
  }

  $effect(() => {
    player.attachCanvas(canvasEl, resetCanvas);
  });

  // 响应外部资源与配置变化，自动加载谱面
  $effect(() => {
    const nextOsuUrl = osuUrl;
    const nextOsuFile = osuFile;
    const nextOsuBytes = osuBytes;
    const nextAudioUrl = audioUrl;
    const nextAudioFile = audioFile;
    const nextBackend = backend;
    const nextConvert = selectedConvert;
    const nextStrategy = autoplayStrategy;
    const restore = resume;
    resume = null;
    const nextMods = mods ? [...mods] : [];
    const nextShowCursor = showCursor;
    const nextShowCatcher = showCatcher;

    const hasOsuSource = Boolean(nextOsuUrl || nextOsuFile || nextOsuBytes);
    if (!hasOsuSource) {
      return;
    }

    const seq = ++loadTriggerSeq;
    untrack(() => {
      void (async () => {
        try {
          let resolvedOsuBytes: Uint8Array | undefined =
            nextOsuBytes ?? undefined;
          if (!resolvedOsuBytes && nextOsuFile) {
            resolvedOsuBytes = new Uint8Array(await nextOsuFile.arrayBuffer());
          }
          if (seq !== loadTriggerSeq) return;

          revokeManagedAudioUrl();
          let resolvedAudioUrl = nextAudioUrl;
          if (!resolvedAudioUrl && nextAudioFile) {
            managedAudioObjectUrl = URL.createObjectURL(nextAudioFile);
            resolvedAudioUrl = managedAudioObjectUrl;
          }

          modError = null;
          await resetCanvas();
          if (seq !== loadTriggerSeq) return;
          if (autoplay) canvasEl?.focus({ preventScroll: true });

          await player.load({
            osuUrl: resolvedOsuBytes ? undefined : nextOsuUrl,
            osuBytes: resolvedOsuBytes,
            audioUrl: resolvedAudioUrl,
            backend: nextBackend,
            convert: nextConvert || undefined,
            autoplayStrategy: nextStrategy,
            mods: restore ? [...player.activeMods] : nextMods,
            showCursor: restore ? player.showCursor : nextShowCursor,
            showCatcher: restore ? player.showCatcher : nextShowCatcher,
          });
          if (seq === loadTriggerSeq) {
            if (restore && player.status === "ready") {
              player.seekToAbsoluteMs(restore.time);
              if (restore.playing) player.play();
              return;
            }
            draftMods = [...player.activeMods];
            daParamInput = "";
            if (autoplay && !autoplayAttempted && player.status === "ready") {
              autoplayAttempted = true;
              canvasEl?.focus({ preventScroll: true });
              player.play();
            }
          }
        } catch (err) {
          if (seq === loadTriggerSeq) {
            player.error = err instanceof Error ? err.message : String(err);
            player.status = "error";
          }
        }
      })();
    });
  });

  onDestroy(() => {
    loadTriggerSeq++;
    if (continueAudio && !managedAudioObjectUrl) {
      const audio = player.detachPlayingAudio();
      if (audio) globalAudio.adopt(audio, continueAudio);
    }
    revokeManagedAudioUrl();
    player.destroy();
  });

  function handleTimelineInput(e: Event) {
    const value = Number((e.currentTarget as HTMLInputElement).value);
    if (player.isScrubbing) {
      player.updateScrub(value);
    } else {
      player.seekToRelativeMs(value);
    }
  }

  function handleTimelinePointerDown() {
    player.beginScrub();
  }

  function handleTimelinePointerUp(e: Event) {
    const value = Number((e.currentTarget as HTMLInputElement).value);
    player.endScrub(value);
  }

  function handleJumpMs(e: SubmitEvent) {
    e.preventDefault();
    const ms = jumpMsInput;
    if (ms != null && Number.isFinite(ms)) {
      player.seekToAbsoluteMs(ms);
    }
  }

  function toggleDraftMod(token: string) {
    draftMods = toggleModWithConflicts(draftMods, token, player.mode);
  }

  function getModButtonTitle(token: string): string | undefined {
    if (draftMods.includes(token)) return undefined;
    const activeConflicts = getConflictingMods(token, player.mode).filter((c) =>
      draftMods.some((m) => m.toUpperCase() === c),
    );
    if (activeConflicts.length > 0) {
      return `与已选的 ${activeConflicts.join(" / ")} 互斥，点击将自动替换`;
    }
    return undefined;
  }

  function commitMods() {
    modError = null;
    const modsToApply = [...draftMods];
    const daTrimmed = daParamInput.trim();
    if (daTrimmed) {
      modsToApply.push(daTrimmed);
    }
    const err = player.applyMods(modsToApply);
    if (err) {
      modError = err;
    }
  }

  function clearMods() {
    draftMods = [];
    daParamInput = "";
    modError = null;
    const err = player.applyMods([]);
    if (err) {
      modError = err;
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (!keyboardShortcuts || !isLoaded) return;
    const target = e.target as HTMLElement | null;
    if (
      target &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.tagName === "SELECT")
    ) {
      return;
    }
    if (e.code === "Space") {
      e.preventDefault();
      if (!e.repeat) togglePlay();
    } else if (e.code === "ArrowLeft") {
      e.preventDefault();
      player.seekToAbsoluteMs(player.currentMs - 5000);
    } else if (e.code === "ArrowRight") {
      e.preventDefault();
      player.seekToAbsoluteMs(player.currentMs + 5000);
    }
  }

  const isPlaying = $derived(
    player.status === "playing" || player.status === "buffering",
  );
  const isLoaded = $derived(
    player.status === "ready" ||
      player.status === "playing" ||
      player.status === "paused" ||
      player.status === "buffering",
  );
  const visibleMods = $derived(filterPreviewMods(player.supportedMods));
  const toggleableMods = $derived(visibleMods.filter((m) => !m.parameterized));
  const hasParameterizedMods = $derived(
    visibleMods.some((m) => m.parameterized),
  );
</script>

<svelte:window onkeydown={handleKeydown} />

<div
  class="flex flex-col gap-3.5 text-zinc-100 [color-scheme:dark] {className}"
>
  <!-- 画布区域 -->
  <div
    class="relative aspect-video w-full overflow-hidden rounded-xl border border-white/10 bg-[#131217]"
  >
    {#key canvasKey}
      <canvas bind:this={canvasEl} tabindex="-1" class="block h-full w-full"></canvas>
    {/key}

    {#if player.status === "idle"}
      <div
        class="pointer-events-none absolute inset-0 flex items-center justify-center px-4 text-center text-sm text-zinc-400"
      >
        请传入 .osu 谱面资源以开始预览
      </div>
    {:else if player.status === "loading"}
      <div
        class="absolute inset-0 flex items-center justify-center bg-[#131217]/80 px-4 text-sm text-zinc-200 backdrop-blur-xs"
      >
        正在加载谱面与预览引擎...
      </div>
    {:else if player.status === "buffering"}
      <div
        class="pointer-events-none absolute top-3 right-3 rounded-lg border border-white/10 bg-[#19181d]/85 px-2.5 py-1 text-xs text-zinc-200 backdrop-blur-xs"
      >
        音频缓冲中...
      </div>
    {:else if player.status === "error"}
      <div
        class="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-[#131217]/90 p-4 text-center text-sm text-rose-300"
      >
        <div>{player.error || "加载失败"}</div>
      </div>
    {/if}
  </div>

  {#if player.audioWarning}
    <div
      class="rounded-xl border border-amber-400/30 bg-amber-500/10 px-3.5 py-2 text-xs text-amber-200"
    >
      音频提示: {player.audioWarning}
    </div>
  {/if}

  <!-- 播放控制与时间轴 -->
  <div
    class="flex flex-col gap-3.5 rounded-xl border border-white/10 bg-[#27262e] p-3.5 sm:p-4"
  >
    <div class="flex items-center gap-2.5">
      <span class="w-12 shrink-0 font-mono text-xs text-zinc-300">
        {formatMs(player.relativeCurrentMs)}
      </span>
      <input
        type="range"
        min={0}
        max={Math.max(1, player.durationMs)}
        step={10}
        value={player.relativeCurrentMs}
        disabled={!isLoaded}
        aria-label="谱面时间轴"
        onpointerdown={handleTimelinePointerDown}
        oninput={handleTimelineInput}
        onpointerup={handleTimelinePointerUp}
        class="h-1.5 min-w-0 flex-1 cursor-pointer accent-pink-400 disabled:cursor-not-allowed disabled:opacity-40"
      />
      <span class="w-12 shrink-0 text-right font-mono text-xs text-zinc-400">
        {formatMs(player.durationMs)}
      </span>
    </div>

    <div
      class="flex flex-col gap-2.5 text-xs sm:flex-row sm:flex-wrap sm:items-center sm:justify-between"
    >
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          disabled={!isLoaded}
          onclick={togglePlay}
          class="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-pink-400 px-3.5 py-2 text-sm font-semibold text-[#27101e] transition-colors hover:bg-pink-300 disabled:cursor-not-allowed disabled:opacity-45"
        >
          {#if isPlaying}
            <Pause class="size-4" />
            <span>暂停</span>
          {:else}
            <Play class="size-4" />
            <span>播放</span>
          {/if}
        </button>
        <button
          type="button"
          disabled={!isLoaded}
          onclick={() => player.seekToAbsoluteMs(player.currentMs - 5000)}
          class="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-white/15 bg-[#292830] px-2.5 py-1.5 text-zinc-200 transition-colors hover:border-pink-400/40 hover:bg-white/10 hover:text-white disabled:cursor-not-allowed disabled:opacity-40"
        >
          <RotateCcw class="size-3.5" />
          <span>-5s</span>
        </button>
        <button
          type="button"
          disabled={!isLoaded}
          onclick={() => player.seekToAbsoluteMs(player.currentMs + 5000)}
          class="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-white/15 bg-[#292830] px-2.5 py-1.5 text-zinc-200 transition-colors hover:border-pink-400/40 hover:bg-white/10 hover:text-white disabled:cursor-not-allowed disabled:opacity-40"
        >
          <FastForward class="size-3.5" />
          <span>+5s</span>
        </button>
        {#if player.previewTimeMs !== null}
          <button
            type="button"
            disabled={!isLoaded}
            onclick={() => player.jumpToPreviewTime()}
            class="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-pink-400/35 bg-pink-500/10 px-2.5 py-1.5 text-pink-200 transition-colors hover:border-pink-400/60 hover:bg-pink-500/20 disabled:cursor-not-allowed disabled:opacity-40"
          >
            <Sparkles class="size-3.5" />
            <span>预览点 ({formatMs(player.previewTimeMs)})</span>
          </button>
        {/if}
      </div>

      <form class="flex flex-wrap items-center gap-2" onsubmit={handleJumpMs}>
        <span class="font-mono text-zinc-400">
          {Math.round(player.currentMs)} ms
        </span>
        <input
          type="number"
          bind:value={jumpMsInput}
          placeholder="毫秒"
          aria-label="跳转到绝对毫秒"
          class="w-24 rounded-lg border border-white/15 bg-[#19181d] px-2.5 py-1.5 font-mono text-zinc-100 placeholder:text-zinc-500 focus:border-pink-400 focus:outline-none"
        />
        <button
          type="submit"
          disabled={!isLoaded}
          class="cursor-pointer rounded-lg border border-white/15 bg-[#292830] px-2.5 py-1.5 text-zinc-200 transition-colors hover:border-pink-400/40 hover:bg-white/10 hover:text-white disabled:cursor-not-allowed disabled:opacity-40"
        >
          跳转
        </button>
      </form>
    </div>

    <!-- 模式切换、倍速、音量、显示开关 -->
    <div
      class="flex flex-wrap items-center gap-x-4 gap-y-3 border-t border-white/10 pt-3 text-xs text-zinc-300"
    >
      <label class="flex items-center gap-1.5">
        <span class="text-zinc-400">模式</span>
        <select
          bind:value={selectedConvert}
          disabled={player.status === "idle" || player.status === "loading"}
          class="rounded-lg border border-white/15 bg-[#19181d] px-2.5 py-1.5 text-zinc-100 focus:border-pink-400 focus:outline-none disabled:opacity-40"
        >
          <option value="">原始模式</option>
          <option value="standard">Standard</option>
          <option value="taiko">Taiko</option>
          <option value="catch">Catch</option>
          <option value="mania">Mania</option>
        </select>
      </label>

      <div class="flex flex-wrap items-center gap-2">
        <span class="shrink-0 text-zinc-400">倍速</span>
        <div class="relative flex w-40 flex-col pt-0.5 pb-4 sm:w-44">
          <input
            type="range"
            min={SPEED_MIN}
            max={SPEED_MAX}
            step={0.01}
            value={player.userSpeed}
            aria-label="播放倍速"
            oninput={handleSpeedInput}
            class="relative z-10 h-1.5 w-full cursor-pointer accent-pink-400"
          />
          <div class="pointer-events-none absolute inset-x-1.5 top-2.5 h-3">
            {#each SPEED_SNAP_POINTS as point}
              {@const leftPct = speedToPercent(point)}
              {@const isActive = Math.abs(player.userSpeed - point) < 0.001}
              <button
                type="button"
                onclick={() => player.setUserSpeed(point)}
                style="left: {leftPct}%"
                class="pointer-events-auto absolute flex -translate-x-1/2 cursor-pointer flex-col items-center gap-0.5 text-[10px] leading-none transition-colors {isActive
                  ? 'font-semibold text-pink-300'
                  : 'text-zinc-400 hover:text-zinc-100'}"
                title={`跳转到 ${point}x`}
              >
                <span
                  class="h-1.5 w-0.5 rounded-full {isActive
                    ? 'bg-pink-400'
                    : 'bg-zinc-500/60'}"
                ></span>
                <span>{point}x</span>
              </button>
            {/each}
          </div>
        </div>
        <span class="w-11 shrink-0 font-mono text-zinc-100"
          >{player.userSpeed.toFixed(2)}x</span
        >
        <span class="shrink-0 text-zinc-400">
          (实际 {player.effectiveSpeed.toFixed(2)}x)
        </span>
      </div>

      <label class="flex cursor-pointer items-center gap-1.5 select-none">
        <input
          type="checkbox"
          checked={player.preservesPitch}
          onchange={(e) =>
            player.setPreservesPitch(
              (e.currentTarget as HTMLInputElement).checked,
            )}
          class="accent-pink-400"
        />
        <span>保持音调</span>
      </label>

      <div class="flex items-center gap-1.5">
        <button
          type="button"
          onclick={() => globalAudio.setMuted(!player.muted)}
          title={player.muted ? "取消静音" : "静音"}
          aria-label={player.muted ? "取消静音" : "静音"}
          class="inline-flex size-7 cursor-pointer items-center justify-center rounded-lg border border-white/15 bg-[#292830] text-zinc-300 transition-colors hover:border-pink-400/40 hover:text-pink-300"
        >
          {#if player.muted || player.volume === 0}
            <VolumeX class="size-3.5" />
          {:else}
            <Volume2 class="size-3.5" />
          {/if}
        </button>
        <input
          type="range"
          min={0}
          max={1}
          step={0.01}
          value={player.volume}
          aria-label="预览音量"
          oninput={(e) =>
            globalAudio.setVolume(
              Number((e.currentTarget as HTMLInputElement).value),
            )}
          class="h-1.5 w-24 cursor-pointer accent-pink-400"
        />
        <span class="w-8 font-mono text-zinc-400"
          >{Math.round(player.volume * 100)}%</span
        >
      </div>

      <label class="flex cursor-pointer items-center gap-1.5 select-none">
        <input
          type="checkbox"
          checked={player.showCursor}
          disabled={!isLoaded}
          onchange={(e) =>
            player.setShowCursor((e.currentTarget as HTMLInputElement).checked)}
          class="accent-pink-400"
        />
        <span>显示光标</span>
      </label>

      {#if showStrategy && player.mode === "standard"}
        <label class="flex items-center gap-1.5">
          <span class="text-zinc-400">光标策略</span>
          <select
            value={autoplayStrategy}
            disabled={!isLoaded}
            onchange={(e) => changeStrategy(e.currentTarget.value)}
            class="rounded-lg border border-white/15 bg-[#19181d] px-2.5 py-1.5 text-zinc-100 focus:border-pink-400 focus:outline-none disabled:opacity-40"
          >
            {#each strategies as strategy}
              <option value={strategy}>{strategyLabels[strategy]}</option>
            {/each}
          </select>
        </label>
      {/if}

      <label class="flex cursor-pointer items-center gap-1.5 select-none">
        <input
          type="checkbox"
          checked={player.showCatcher}
          disabled={!isLoaded}
          onchange={(e) =>
            player.setShowCatcher(
              (e.currentTarget as HTMLInputElement).checked,
            )}
          class="accent-pink-400"
        />
        <span>显示接盘</span>
      </label>
    </div>
  </div>

  <!-- Mod 面板 -->
  {#if showMods}
    <div
      class="flex flex-col gap-2.5 rounded-xl border border-white/10 bg-[#27262e] p-3.5 text-xs sm:p-4"
    >
      <div class="flex flex-wrap items-center justify-between gap-2">
        <span class="font-medium text-zinc-200">
          Mod 切换
          <span class="ml-1.5 font-normal text-zinc-400">
            当前:
            <span
              class={player.activeMods.length
                ? "font-mono text-pink-300"
                : "text-zinc-400"}
            >
              {player.activeMods.length ? player.activeMods.join(", ") : "无"}
            </span>
          </span>
        </span>
        <div class="flex items-center gap-2">
          <button
            type="button"
            disabled={!isLoaded}
            onclick={commitMods}
            class="cursor-pointer rounded-lg bg-pink-400 px-3 py-1.5 font-semibold text-[#27101e] transition-colors hover:bg-pink-300 disabled:cursor-not-allowed disabled:opacity-45"
          >
            应用 Mod
          </button>
          <button
            type="button"
            disabled={!isLoaded}
            onclick={clearMods}
            class="cursor-pointer rounded-lg border border-white/15 bg-[#292830] px-2.5 py-1.5 text-zinc-200 transition-colors hover:border-pink-400/40 hover:bg-white/10 disabled:cursor-not-allowed disabled:opacity-40"
          >
            清空
          </button>
        </div>
      </div>

      {#if visibleMods.length > 0}
        <div class="flex flex-wrap gap-1.5">
          {#each toggleableMods as mod (mod.token)}
            <button
              type="button"
              title={getModButtonTitle(mod.token)}
              onclick={() => toggleDraftMod(mod.token)}
              class="cursor-pointer rounded-lg border px-2.5 py-1 font-mono transition-colors {draftMods.includes(
                mod.token,
              )
                ? 'border-pink-400/70 bg-pink-500/20 font-semibold text-pink-200'
                : 'border-white/10 bg-[#1e1d24] text-zinc-300 hover:border-pink-400/40 hover:text-white'}"
            >
              {mod.token}
            </button>
          {/each}
        </div>

        {#if hasParameterizedMods}
          <div class="flex flex-wrap items-center gap-2 pt-1">
            <span class="text-zinc-400">参数化 Mod (如 DA):</span>
            <input
              type="text"
              bind:value={daParamInput}
              placeholder="例如 DA(cs=5,ar=9.5)"
              class="w-full max-w-60 rounded-lg border border-white/15 bg-[#19181d] px-2.5 py-1.5 font-mono text-zinc-100 placeholder:text-zinc-500 focus:border-pink-400 focus:outline-none"
            />
          </div>
        {/if}
      {:else}
        <div class="text-zinc-400">加载谱面后显示当前模式支持的 Mod</div>
      {/if}

      {#if modError}
        <div
          class="rounded-lg border border-rose-400/35 bg-rose-500/10 px-3 py-1.5 text-rose-300"
        >
          Mod 错误: {modError}
        </div>
      {/if}
    </div>
  {/if}

  <!-- 谱面元信息 -->
  {#if showInfo && player.beatmapInfo}
    <div
      class="rounded-xl border border-white/10 bg-[#27262e] p-3.5 text-xs sm:p-4"
    >
      <div class="mb-2 font-medium text-zinc-200">谱面信息</div>
      <div class="grid gap-1.5 text-zinc-400 sm:grid-cols-2">
        <div class="truncate">
          标题: <span class="text-zinc-100"
            >{player.beatmapInfo.title ?? "-"}</span
          >
        </div>
        <div class="truncate">
          艺术家: <span class="text-zinc-100"
            >{player.beatmapInfo.artist ?? "-"}</span
          >
        </div>
        <div class="truncate">
          难度: <span class="text-zinc-100"
            >{player.beatmapInfo.version ?? "-"}</span
          >
        </div>
        <div class="truncate">
          作图者: <span class="text-zinc-100"
            >{player.beatmapInfo.creator ?? "-"}</span
          >
        </div>
        <div>
          时间区间:
          <span class="font-mono text-zinc-200">
            {Math.round(player.absoluteStartMs)} ms ~ {Math.round(
              player.absoluteEndMs,
            )} ms
          </span>
        </div>
        <div>
          音频时长:
          <span class="font-mono text-zinc-200">
            {player.audioDurationMs !== null
              ? `${Math.round(player.audioDurationMs)} ms`
              : "-"}
          </span>
        </div>
      </div>
    </div>
  {/if}
</div>
