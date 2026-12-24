<script lang="ts">
  import { globalAudio } from "#lib/stores/globalAudio.svelte";
  import { publicThumbnailUrl } from "#lib/publicBeatmap";
  import { Play, Pause, Volume2, VolumeX, X, Music } from "@lucide/svelte";

  const bid = $derived(
    globalAudio.src?.match(/^\/api\/beatmaps\/(\d+)\//)?.[1],
  );
  const detailHref = $derived(
    globalAudio.sid && bid
      ? `/beatmapsets/${globalAudio.sid}?bid=${bid}`
      : null,
  );
  const cover = $derived(bid ? publicThumbnailUrl(Number(bid)) : null);

  function formatTime(sec: number): string {
    if (!Number.isFinite(sec) || sec < 0) return "0:00";
    const m = Math.floor(sec / 60);
    const s = Math.floor(sec % 60);
    return `${m}:${s.toString().padStart(2, "0")}`;
  }
</script>

{#if globalAudio.visible && globalAudio.src}
  <aside
    aria-label="全局音频播放"
    style:background-image={cover
      ? `linear-gradient(105deg, #19181df5, #19181dbd 48%, #19181d66), url('${cover}')`
      : undefined}
    style:background-size="cover"
    style:background-position="center"
    class="fixed right-4 bottom-4 left-4 z-40 rounded-2xl border border-white/10 bg-[#232229]/95 bg-clip-padding p-3.5 text-zinc-100 shadow-2xl shadow-black/50 backdrop-blur-md [color-scheme:dark] sm:left-auto sm:w-84"
  >
    <div class="flex items-start justify-between gap-2.5">
      <div class="flex min-w-0 items-center gap-2.5">
        <div
          class="relative flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-xl border border-pink-400/30 bg-pink-500/15 text-pink-300"
        >
          <Music class="size-4" />
          {#if cover}
            {#key cover}
              <img
                src={cover}
                alt=""
                class="absolute inset-0 size-full object-cover opacity-0"
                onload={(event) =>
                  ((event.currentTarget as HTMLImageElement).style.opacity = "1")}
              />
            {/key}
          {/if}
          {#if detailHref}
            <a
              href={detailHref}
              aria-label="查看谱面详情"
              class="absolute inset-0 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-pink-400"
            ></a>
          {/if}
        </div>
        <div class="min-w-0">
          <div class="truncate text-xs font-semibold text-zinc-100">
            {#if detailHref}
              <a href={detailHref} class="hover:text-pink-300"
                >{globalAudio.title || "音频播放中"}</a
              >
            {:else}
              {globalAudio.title || "音频播放中"}
            {/if}
          </div>
          {#if globalAudio.subtitle}
            <div class="truncate text-[11px] text-zinc-400">
              {globalAudio.subtitle}
            </div>
          {/if}
        </div>
      </div>
      <button
        type="button"
        onclick={() => globalAudio.close()}
        title="关闭播放器"
        aria-label="关闭播放器"
        class="inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-lg text-zinc-400 transition-colors hover:bg-white/10 hover:text-zinc-100"
      >
        <X class="size-3.5" />
      </button>
    </div>

    <div class="mt-3 flex items-center gap-2.5">
      <button
        type="button"
        onclick={() => globalAudio.toggle()}
        title={globalAudio.playing ? "暂停" : "播放"}
        aria-label={globalAudio.playing ? "暂停" : "播放"}
        class="inline-flex size-9 shrink-0 cursor-pointer items-center justify-center rounded-xl bg-pink-400 text-[#27101e] transition-colors hover:bg-pink-300"
      >
        {#if globalAudio.playing}
          <Pause class="size-4" />
        {:else}
          <Play class="size-4 translate-x-px" />
        {/if}
      </button>

      <div class="flex min-w-0 flex-1 flex-col gap-1.5">
        <div
          class="flex items-center justify-between gap-2 text-[11px] leading-none"
        >
          <span class="font-mono text-zinc-400">
            {formatTime(globalAudio.currentTime)} / {formatTime(
              globalAudio.duration,
            )}
          </span>
          {#if globalAudio.error}
            <span class="truncate text-rose-300">{globalAudio.error}</span>
          {/if}
        </div>
        <input
          type="range"
          min={0}
          max={Math.max(0.1, globalAudio.duration)}
          step={0.1}
          value={globalAudio.currentTime}
          aria-label="播放进度"
          oninput={(e) =>
            globalAudio.seek(
              Number((e.currentTarget as HTMLInputElement).value),
            )}
          class="h-1.5 w-full cursor-pointer accent-pink-400"
        />
      </div>

      <div class="group relative shrink-0">
        <div
          class="pointer-events-none absolute bottom-full left-1/2 z-50 -translate-x-1/2 pb-2 opacity-0 transition-opacity duration-150 group-focus-within:pointer-events-auto group-focus-within:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100"
        >
          <div
            class="flex flex-col items-center gap-1.5 rounded-xl border border-white/10 bg-[#232229] px-2.5 py-2.5 shadow-xl shadow-black/50"
          >
            <span class="font-mono text-[10px] leading-none text-zinc-400">
              {Math.round((globalAudio.muted ? 0 : globalAudio.volume) * 100)}%
            </span>
            <input
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={globalAudio.muted ? 0 : globalAudio.volume}
              oninput={(e) =>
                globalAudio.setVolume(
                  Number((e.currentTarget as HTMLInputElement).value),
                )}
              aria-label="音量"
              class="h-24 w-1.5 cursor-pointer accent-pink-400 [direction:rtl] [writing-mode:vertical-lr]"
            />
          </div>
        </div>

        <button
          type="button"
          onclick={() => globalAudio.setMuted(!globalAudio.muted)}
          title={globalAudio.muted ? "取消静音" : "静音"}
          aria-label={globalAudio.muted ? "取消静音" : "静音"}
          class="inline-flex size-8 cursor-pointer items-center justify-center rounded-lg text-zinc-300 transition-colors hover:bg-white/10 hover:text-pink-300"
        >
          {#if globalAudio.muted || globalAudio.volume === 0}
            <VolumeX class="size-4" />
          {:else}
            <Volume2 class="size-4" />
          {/if}
        </button>
      </div>
    </div>
  </aside>
{/if}
