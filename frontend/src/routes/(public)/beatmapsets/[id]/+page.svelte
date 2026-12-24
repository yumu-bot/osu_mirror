<script lang="ts">
  import { afterNavigate, goto, snapshot } from "$app/navigation";
  import { navigating, page } from "$app/state";
  import { tick, untrack } from "svelte";
  import { BeatmapPlayerDialog } from "#lib/beatmap-player";
  import { beatmapBackgroundUrl } from "#lib/api/client";
  import DifficultyBadge from "#lib/components/DifficultyBadge.svelte";
  import DifficultyIcon from "#lib/components/DifficultyIcon.svelte";
  import ModeIcon from "#lib/components/ModeIcon.svelte";
  import { formatStars, sortByModeAndStars } from "#lib/difficultyColor";
  import {
    formatMode,
    isPreviewModeSupported,
    parseBidFromHash,
    parsePositiveU32,
    publicAudioUrl,
    publicOsuUrl,
    publicSetDownloadUrl,
    publicThumbnailUrl,
  } from "#lib/publicBeatmap";
  import { globalAudio } from "#lib/stores/globalAudio.svelte";
  import type { components } from "#lib/api/schema";
  import {
    AlertCircle,
    ArrowLeft,
    Copy,
    Download,
    Eye,
    Image as ImageIcon,
    Music,
    Pause,
    Play,
    X,
  } from "@lucide/svelte";

  type BeatmapInfo = components["schemas"]["BeatmapInfo"];
  type BeatmapsetInfo = components["schemas"]["BeatmapsetInfo"];

  const sidParam = $derived(page.params.id ?? "");
  const sid = $derived(parsePositiveU32(sidParam));
  const video = $derived(page.url.searchParams.get("video") !== "false");
  const queryBidRaw = $derived(page.url.searchParams.get("bid"));

  let hashValue = $state("");
  let copyStatus = $state<{
    label: string;
    id: number;
    message: string;
  } | null>(null);
  let copyTimer: ReturnType<typeof setTimeout>;

  async function copyId(label: string, id: number) {
    try {
      await navigator.clipboard.writeText(String(id));
      copyStatus = { label, id, message: "已复制" };
    } catch {
      copyStatus = { label, id, message: "复制失败" };
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => {
      copyStatus = null;
    }, 1500);
  }

  let detail = $state<BeatmapsetInfo | null>(null);
  let loading = $state(true);
  let errorMessage = $state("");
  let selectedMode = $state<number | null>(null);
  let coverFailedBid = $state<number | null>(null);
  let playerOpen = $state(false);
  let backgroundDialog: HTMLDialogElement;
  let backgroundSrc = $state("");
  let backgroundStatus = $state<"loading" | "ready" | "failed">("loading");
  let previewBeatmap = $state<BeatmapInfo | null>(null);
  let fromList = $state(false);
  const traversing = $derived(navigating.type === "popstate");

  afterNavigate(({ from, type }) => {
    if (type === "popstate" || from?.url.pathname === page.url.pathname) return;
    fromList =
      from?.url.pathname === "/" || from?.url.pathname === "/beatmapsets";
  });

  snapshot({
    capture: () =>
      $state.snapshot({
        detail,
        selectedMode,
        coverFailedBid,
        fromList,
        y: window.scrollY,
      }),
    restore: (saved) => {
      ({ detail, selectedMode, coverFailedBid, fromList } = saved);
      loading = !detail;
      errorMessage = "";
      void tick().then(() => window.scrollTo(0, saved.y));
    },
  });

  // 同步浏览器 hash（含直接访问 #osu/67890 与手动修改 hash）
  $effect(() => {
    const routeHash = page.url.hash;
    if (typeof window === "undefined") {
      hashValue = routeHash;
      return;
    }
    hashValue = window.location.hash || routeHash;
    const onHashChange = () => {
      hashValue = window.location.hash;
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  });

  const requestedBid = $derived.by(() => {
    if (queryBidRaw !== null) return parsePositiveU32(queryBidRaw);
    return parseBidFromHash(hashValue);
  });

  const requestedBidInvalid = $derived(
    queryBidRaw !== null && parsePositiveU32(queryBidRaw) === null,
  );

  const sortedBeatmaps = $derived.by(() => {
    if (!detail) return [];
    return sortByModeAndStars(detail.beatmaps, (bm) => bm.beatmap_id);
  });

  const groupedHeaderBeatmaps = $derived.by(() => {
    const groups: { mode: number; beatmaps: BeatmapInfo[] }[] = [];
    for (const bm of sortedBeatmaps) {
      const last = groups[groups.length - 1];
      if (last && last.mode === bm.mode) {
        last.beatmaps.push(bm);
      } else {
        groups.push({ mode: bm.mode, beatmaps: [bm] });
      }
    }
    return groups;
  });

  const availableModes = $derived.by(() => {
    const unique = new Set<number>();
    for (const bm of sortedBeatmaps) {
      unique.add(bm.mode);
    }
    return Array.from(unique).sort((a, b) => a - b);
  });

  const matchedBeatmap = $derived.by(() => {
    if (requestedBid === null) return null;
    return sortedBeatmaps.find((bm) => bm.beatmap_id === requestedBid) ?? null;
  });

  const filteredBeatmaps = $derived.by(() => {
    if (selectedMode === null) return sortedBeatmaps;
    return sortedBeatmaps.filter((bm) => bm.mode === selectedMode);
  });

  const activeBeatmap = $derived<BeatmapInfo | null>(
    matchedBeatmap ?? filteredBeatmaps[0] ?? sortedBeatmaps[0] ?? null,
  );

  const missingRequestedBid = $derived(
    Boolean(
      detail &&
      (requestedBidInvalid || (requestedBid !== null && !matchedBeatmap)),
    ),
  );

  const coverBid = $derived(
    activeBeatmap?.beatmap_id ?? sortedBeatmaps[0]?.beatmap_id ?? null,
  );
  const activeAudioUrl = $derived(
    activeBeatmap ? publicAudioUrl(activeBeatmap.beatmap_id) : null,
  );
  const isPlayingActiveAudio = $derived(
    Boolean(
      activeAudioUrl &&
      globalAudio.isCurrent(activeAudioUrl) &&
      globalAudio.playing,
    ),
  );
  const activePreviewSupported = $derived(
    activeBeatmap ? isPreviewModeSupported(activeBeatmap.mode) : false,
  );

  // 当 URL 定位的 BID 属于其他模式时，自动切到该模式以便展示
  $effect(() => {
    if (
      matchedBeatmap &&
      selectedMode !== null &&
      selectedMode !== matchedBeatmap.mode
    ) {
      selectedMode = matchedBeatmap.mode;
    }
  });

  $effect(() => {
    const targetSid = sid;
    if (traversing || untrack(() => detail?.id) === targetSid) return;
    selectedMode = null;
    coverFailedBid = null;
    playerOpen = false;
    previewBeatmap = null;

    if (targetSid === null) {
      detail = null;
      loading = false;
      errorMessage = "谱面集 ID 无效";
      return;
    }

    const controller = new AbortController();
    loading = true;
    errorMessage = "";
    detail = null;

    void (async () => {
      try {
        const response = await fetch(`/api/beatmapsets/${targetSid}`, {
          signal: controller.signal,
          credentials: "omit",
        });
        if (controller.signal.aborted) return;
        if (!response.ok) {
          if (response.status === 429)
            errorMessage = "请求过于频繁，请稍后重试";
          else if (response.status === 404)
            errorMessage = "该谱面集本地未缓存或暂不可用";
          else if (response.status === 400) errorMessage = "谱面集 ID 无效";
          else errorMessage = "服务暂不可用，请稍后重试";
          return;
        }
        const data = (await response.json()) as BeatmapsetInfo;
        if (controller.signal.aborted) return;
        detail = data;
      } catch {
        if (!controller.signal.aborted) {
          errorMessage = "查询失败，请检查网络后重试";
        }
      } finally {
        if (!controller.signal.aborted) {
          loading = false;
        }
      }
    })();

    return () => controller.abort();
  });

  function buildDetailHref(beatmapId?: number, includeVideo = video): string {
    if (sid === null) return "/beatmapsets";
    const params = new URLSearchParams();
    if (beatmapId !== undefined) params.set("bid", String(beatmapId));
    if (!includeVideo) params.set("video", "false");
    return params.size
      ? `/beatmapsets/${sid}?${params}`
      : `/beatmapsets/${sid}`;
  }

  function selectBeatmap(bm: BeatmapInfo) {
    void goto(buildDetailHref(bm.beatmap_id), {
      replace: true,
      reset: false,
    });
  }

  function switchMode(mode: number | null) {
    selectedMode = mode;
    const list =
      mode === null
        ? sortedBeatmaps
        : sortedBeatmaps.filter((bm) => bm.mode === mode);
    if (
      list.length > 0 &&
      (!activeBeatmap || (mode !== null && activeBeatmap.mode !== mode))
    ) {
      selectBeatmap(list[0]);
    }
  }

  function toggleVideo(checked: boolean) {
    void goto(buildDetailHref(activeBeatmap?.beatmap_id, checked), {
      replace: true,
      reset: false,
    });
  }

  function toggleAudio(bm: BeatmapInfo) {
    if (!detail) return;
    globalAudio.toggle(publicAudioUrl(bm.beatmap_id), {
      bid: bm.beatmap_id,
      artist: detail.artist,
      sid: detail.id,
      title: detail.title,
      subtitle: `${detail.artist} · [${bm.difficulty}]`,
    });
  }

  function openPreview(bm: BeatmapInfo) {
    if (!isPreviewModeSupported(bm.mode)) return;
    previewBeatmap = bm;
    playerOpen = true;
  }

  function countByMode(mode: number): number {
    return sortedBeatmaps.filter((bm) => bm.mode === mode).length;
  }

  function formatDuration(seconds: number | null | undefined): string | null {
    if (seconds == null || !Number.isFinite(seconds) || seconds < 0)
      return null;
    const total = Math.round(seconds);
    const mins = Math.floor(total / 60);
    const secs = total % 60;
    return `${mins}:${String(secs).padStart(2, "0")}`;
  }

  function formatStat(value: number | null | undefined): string | null {
    if (value == null || !Number.isFinite(value)) return null;
    return Number.isInteger(value)
      ? String(value)
      : value.toFixed(1).replace(/\.0$/, "");
  }

  function formatBeatmapTooltip(bm: BeatmapInfo): string {
    const starText =
      bm.stars != null && Number.isFinite(bm.stars)
        ? `${formatStars(bm.stars)}★`
        : "星级待计算";
    return `[${bm.difficulty}] · ${formatMode(bm.mode)} · ${starText}`;
  }
</script>

<dialog
  bind:this={backgroundDialog}
  onclose={() => (backgroundSrc = "")}
  aria-label="谱面背景图"
  class="m-auto w-fit max-w-[94vw] rounded-2xl border border-white/10 bg-[#232229] text-zinc-100 shadow-2xl backdrop:bg-black/80"
>
  <div class="flex items-center justify-between gap-6 p-3">
    <h2 class="ml-1 font-medium">背景图</h2>
    {#if backgroundStatus === "ready"}
      <a class="primary ml-auto text-sm" href={backgroundSrc} download>
        <Download size={17} />下载原图
      </a>
    {/if}
    <button
      class="cursor-pointer rounded-lg p-2 hover:bg-white/10"
      aria-label="关闭"
      onclick={() => backgroundDialog.close()}
    >
      <X size={18} />
    </button>
  </div>
  {#if backgroundSrc}
    {#if backgroundStatus !== "ready"}
      <p role="status" class="p-10 text-center text-sm text-zinc-300">
        {backgroundStatus === "failed"
          ? "背景图加载失败, 请稍后重试"
          : "正在加载原图..."}
      </p>
    {/if}
    <img
      src={backgroundSrc}
      alt="谱面背景图"
      class="mx-auto max-h-[78dvh] object-contain"
      class:hidden={backgroundStatus !== "ready"}
      onload={() => (backgroundStatus = "ready")}
      onerror={() => (backgroundStatus = "failed")}
    />
  {/if}
</dialog>

<svelte:head>
  <title
    >{detail
      ? `${detail.title} - osu! 谱面站`
      : "谱面集详情 - osu! 谱面站"}</title
  >
</svelte:head>

<div class="space-y-6">
  <div class="flex items-center justify-between gap-3">
    <a
      href={video ? "/beatmapsets" : "/beatmapsets?video=false"}
      onclick={(event) => {
        if (
          !fromList ||
          event.ctrlKey ||
          event.metaKey ||
          event.shiftKey ||
          event.altKey
        )
          return;
        event.preventDefault();
        history.back();
      }}
      class="inline-flex items-center gap-1.5 rounded-xl border border-white/10 bg-[#232229] px-3.5 py-2 text-sm text-zinc-300 transition-colors hover:border-pink-400/40 hover:text-pink-200"
    >
      <ArrowLeft class="size-4" />
      <span>返回谱面列表</span>
    </a>
    {#if detail}
      <span class="font-mono text-xs text-zinc-400">SID #{detail.id}</span>
    {/if}
  </div>

  {#if loading}
    <div
      role="status"
      class="rounded-2xl border border-white/10 bg-[#27262e] p-8 text-center text-sm text-zinc-300"
    >
      正在加载谱面集详情...
    </div>
  {:else if errorMessage}
    <div
      role="alert"
      class="flex flex-col items-start gap-3 rounded-2xl border border-pink-400/30 bg-[#27262e] p-6 text-sm text-zinc-200"
    >
      <div class="flex items-center gap-2 text-pink-300">
        <AlertCircle class="size-4 shrink-0" />
        <span>{errorMessage}</span>
      </div>
      <a href="/beatmapsets" class="text-xs text-pink-300 hover:underline"
        >去浏览本地已有谱面</a
      >
    </div>
  {:else if detail}
    <article
      class="overflow-hidden rounded-2xl border border-white/10 bg-[#27262e]"
    >
      <!-- 封面头图区域 -->
      <div
        class="relative flex min-h-[260px] flex-col justify-end overflow-hidden bg-[#34323d] sm:min-h-[300px]"
      >
        {#if coverBid !== null && coverFailedBid !== coverBid}
          {#key coverBid}
            <img
              src={publicThumbnailUrl(coverBid, "cover")}
              alt={detail.title}
              class="absolute inset-0 h-full w-full object-cover"
              onerror={() => {
                coverFailedBid = coverBid;
              }}
            />
          {/key}
        {:else}
          <div class="absolute inset-0 grid place-items-center text-zinc-500">
            <Music size={52} />
          </div>
        {/if}

        <div
          class="absolute inset-0 bg-gradient-to-t from-[#1e1d24] via-[#1e1d24]/80 to-black/30"
        ></div>

        <div
          class="relative z-10 flex flex-col gap-4 px-5 pt-7 pb-5 sm:px-7 sm:pb-7"
        >
          <!-- 借鉴 osu! 官网顶部的彩色 Mode 图标难度选择器 -->
          {#if groupedHeaderBeatmaps.length > 0}
            <div class="flex flex-col gap-2.5">
              <div
                class="inline-flex w-fit max-w-full flex-wrap items-center gap-1 rounded-xl border border-white/15 bg-black/50 px-2.5 py-1.5 backdrop-blur-sm"
                role="tablist"
                aria-label="选择谱面难度"
              >
                {#each groupedHeaderBeatmaps as group, groupIndex (group.mode)}
                  {#if groupIndex > 0}
                    <span class="mx-1 h-4 w-px bg-white/20" aria-hidden="true"
                    ></span>
                  {/if}
                  <div class="inline-flex flex-wrap items-center gap-1">
                    {#each group.beatmaps as bm (bm.beatmap_id)}
                      {@const isSelected =
                        activeBeatmap?.beatmap_id === bm.beatmap_id}
                      <button
                        type="button"
                        role="tab"
                        aria-selected={isSelected}
                        title={formatBeatmapTooltip(bm)}
                        aria-label={formatBeatmapTooltip(bm)}
                        onclick={() => selectBeatmap(bm)}
                        class="inline-flex cursor-pointer items-center justify-center rounded-full p-1 transition-all {isSelected
                          ? 'scale-110 bg-white/15 ring-2 ring-pink-400/90'
                          : 'opacity-80 hover:scale-110 hover:bg-white/10 hover:opacity-100'}"
                      >
                        <DifficultyIcon
                          mode={bm.mode}
                          stars={bm.stars}
                          size={22}
                        />
                      </button>
                    {/each}
                  </div>
                {/each}
              </div>

              {#if activeBeatmap}
                {@const durationText = formatDuration(
                  activeBeatmap.total_length,
                )}
                {@const bpmText = formatStat(activeBeatmap.bpm)}
                {@const csText = formatStat(activeBeatmap.cs)}
                {@const arText = formatStat(activeBeatmap.ar)}
                {@const odText = formatStat(activeBeatmap.od)}
                {@const hpText = formatStat(activeBeatmap.hp)}
                <div
                  class="flex flex-wrap items-center gap-2 text-xs text-zinc-200"
                >
                  <DifficultyBadge
                    mode={activeBeatmap.mode}
                    stars={activeBeatmap.stars}
                  />
                  <span class="font-medium text-white"
                    >{activeBeatmap.difficulty}</span
                  >
                  {#if durationText}
                    <span
                      class="rounded-md border border-white/10 bg-black/40 px-2 py-0.5 font-mono text-zinc-300"
                    >
                      {durationText}
                    </span>
                  {/if}
                  {#if bpmText}
                    <span
                      class="rounded-md border border-white/10 bg-black/40 px-2 py-0.5 font-mono text-zinc-300"
                    >
                      BPM {bpmText}
                    </span>
                  {/if}
                  {#if csText || arText || odText || hpText}
                    <span
                      class="rounded-md border border-white/10 bg-black/40 px-2 py-0.5 font-mono text-zinc-300"
                    >
                      {[
                        csText ? `CS ${csText}` : null,
                        arText ? `AR ${arText}` : null,
                        odText ? `OD ${odText}` : null,
                        hpText ? `HP ${hpText}` : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  {/if}
                </div>
              {/if}
            </div>
          {/if}

          <div class="min-w-0 space-y-2">
            <div class="flex flex-wrap items-center gap-2 text-xs">
              {#snippet idBadge(label: string, id: number)}
                {@const showFeedback =
                  copyStatus?.label === label && copyStatus.id === id}
                <button
                  type="button"
                  aria-label={`复制 ${label} ${id}`}
                  aria-describedby={showFeedback ? `copy-${label}` : undefined}
                  onclick={() => copyId(label, id)}
                  class="relative inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-white/15 bg-black/35 px-2 py-0.5 font-mono backdrop-blur-xs transition-colors hover:border-pink-300/60 hover:bg-black/60 {label ===
                  'SID'
                    ? 'text-zinc-200'
                    : 'text-pink-200'}"
                >
                  {label}
                  {id}
                  <Copy class="size-3" />
                  {#if showFeedback}
                    <span
                      id="copy-{label}"
                      role="tooltip"
                      class="pointer-events-none absolute bottom-full left-1/2 mb-2 -translate-x-1/2 rounded-md border border-white/15 bg-[#292830] px-2 py-1 font-sans whitespace-nowrap text-pink-200 shadow-lg after:absolute after:top-full after:left-1/2 after:size-2 after:-translate-1/2 after:rotate-45 after:border-r after:border-b after:border-white/15 after:bg-[#292830]"
                    >
                      {copyStatus?.message}
                    </span>
                  {/if}
                </button>
              {/snippet}
              {@render idBadge("SID", detail.id)}
              {#if activeBeatmap}
                {@render idBadge("BID", activeBeatmap.beatmap_id)}
              {/if}
            </div>

            <h1
              class="text-2xl font-bold tracking-tight text-white drop-shadow sm:text-3xl"
            >
              {detail.title}
            </h1>
            <p
              class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-sm text-zinc-200"
            >
              <span>{detail.artist}</span>
              <span class="text-zinc-500">·</span>
              <span>
                谱师:
                <a
                  href={`https://osu.ppy.sh/u/${encodeURIComponent(detail.creator)}`}
                  target="_blank"
                  rel="noopener noreferrer"
                  class="text-pink-200 underline-offset-4 hover:text-pink-100 hover:underline"
                >
                  {detail.creator}
                </a>
              </span>
              <span class="text-zinc-500">·</span>
              <span class="text-zinc-300">{sortedBeatmaps.length} 个难度</span>
            </p>
          </div>

          <div
            class="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center"
          >
            <a
              class="primary w-full sm:w-auto"
              download
              href={publicSetDownloadUrl(detail.id, detail.has_video && video)}
            >
              <Download size={18} />
              <span>下载</span>
            </a>

            {#if activeBeatmap}
              <button
                type="button"
                onclick={() => toggleAudio(activeBeatmap)}
                class="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-xl border px-4 py-2.5 text-sm font-medium transition-colors sm:w-auto {isPlayingActiveAudio
                  ? 'border-pink-400/70 bg-pink-500/20 text-pink-200 hover:bg-pink-500/30'
                  : 'border-white/15 bg-[#292830]/90 text-zinc-100 hover:border-pink-400/50 hover:bg-[#32313b]'}"
              >
                {#if isPlayingActiveAudio}
                  <Pause size={17} />
                  <span>暂停播放</span>
                {:else}
                  <Play size={17} />
                  <span>播放音频</span>
                {/if}
              </button>

              <button
                type="button"
                onclick={() => {
                  if (!activeBeatmap) return;
                  backgroundStatus = "loading";
                  backgroundSrc = beatmapBackgroundUrl(
                    activeBeatmap.beatmap_id,
                  );
                  backgroundDialog.showModal();
                }}
                class="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-xl border border-white/15 bg-[#292830]/90 px-4 py-2.5 text-sm font-medium text-zinc-100 transition-colors hover:border-pink-400/50 hover:bg-[#32313b] sm:w-auto"
              >
                <ImageIcon size={17} />背景图
              </button>

              <button
                type="button"
                disabled={!activePreviewSupported}
                onclick={() => openPreview(activeBeatmap)}
                class="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-xl border border-white/15 bg-[#292830]/90 px-4 py-2.5 text-sm font-medium text-zinc-100 transition-colors hover:border-pink-400/50 hover:bg-[#32313b] disabled:cursor-not-allowed disabled:opacity-45 sm:w-auto"
              >
                <Eye size={17} />
                <span>在线预览</span>
              </button>
            {/if}

            {#if detail.has_video}
              <label
                class="inline-flex cursor-pointer items-center gap-2 rounded-xl border border-white/10 bg-black/30 px-3.5 py-2.5 text-xs text-zinc-200 select-none sm:ml-auto"
              >
                <input
                  type="checkbox"
                  checked={video}
                  onchange={(e) =>
                    toggleVideo((e.currentTarget as HTMLInputElement).checked)}
                  class="accent-pink-400"
                />
                <span>包含视频</span>
              </label>
            {/if}
          </div>
        </div>
      </div>

      <!-- 详情主体：提示信息、模式切换与难度列表 -->
      <div class="space-y-5 p-5 sm:p-7">
        {#if missingRequestedBid}
          <div
            role="status"
            class="flex items-center gap-2 rounded-xl border border-pink-400/35 bg-pink-500/10 px-4 py-3 text-sm text-pink-200"
          >
            <AlertCircle class="size-4 shrink-0 text-pink-300" />
            <span>
              此谱面集未找到指定 BID ({queryBidRaw ??
                hashValue})，已自动选中默认难度
            </span>
          </div>
        {/if}

        {#if activeBeatmap && !activePreviewSupported}
          <div
            role="status"
            class="flex items-center gap-2 rounded-xl border border-amber-400/35 bg-amber-500/10 px-4 py-3 text-sm text-amber-200"
          >
            <AlertCircle class="size-4 shrink-0 text-amber-300" />
            <span>
              当前难度模式（{formatMode(
                activeBeatmap.mode,
              )}）暂不支持在线预览，仍可正常下载完整 .osz
            </span>
          </div>
        {/if}

        <!-- 模式切换栏 -->
        <div class="flex flex-wrap items-center justify-between gap-3">
          <h2 class="text-sm font-semibold text-zinc-200">
            难度列表 ({filteredBeatmaps.length})
          </h2>

          {#if availableModes.length > 1}
            <div class="flex flex-wrap gap-1.5 text-xs">
              <button
                type="button"
                onclick={() => switchMode(null)}
                class="cursor-pointer rounded-lg border px-3 py-1.5 font-medium transition-colors {selectedMode ===
                null
                  ? 'border-pink-400/60 bg-pink-500/20 text-pink-200'
                  : 'border-white/10 bg-[#1e1d24] text-zinc-300 hover:border-pink-400/40 hover:text-zinc-100'}"
              >
                全部 ({sortedBeatmaps.length})
              </button>
              {#each availableModes as mode (mode)}
                <button
                  type="button"
                  onclick={() => switchMode(mode)}
                  class="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border px-3 py-1.5 font-medium transition-colors {selectedMode ===
                  mode
                    ? 'border-pink-400/60 bg-pink-500/20 text-pink-200'
                    : 'border-white/10 bg-[#1e1d24] text-zinc-300 hover:border-pink-400/40 hover:text-zinc-100'}"
                >
                  <ModeIcon {mode} size={14} />
                  <span>{formatMode(mode)} ({countByMode(mode)})</span>
                </button>
              {/each}
            </div>
          {/if}
        </div>

        <!-- 难度卡片网格 -->
        {#if filteredBeatmaps.length === 0}
          <p
            class="rounded-xl border border-white/10 bg-[#1e1d24] p-6 text-center text-sm text-zinc-400"
          >
            当前模式下暂无可用难度
          </p>
        {:else}
          <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {#each filteredBeatmaps as bm (bm.beatmap_id)}
              {@const isSelected = activeBeatmap?.beatmap_id === bm.beatmap_id}
              {@const durationText = formatDuration(bm.total_length)}
              {@const bpmText = formatStat(bm.bpm)}
              <button
                type="button"
                onclick={() => selectBeatmap(bm)}
                class="flex min-w-0 cursor-pointer flex-col gap-2.5 rounded-xl border p-4 text-left transition-colors {isSelected
                  ? 'border-pink-400/70 bg-pink-500/15'
                  : 'border-white/10 bg-[#1e1d24] hover:border-pink-400/40 hover:bg-[#23222b]'}"
              >
                <div class="flex min-w-0 items-center gap-2">
                  <DifficultyIcon mode={bm.mode} stars={bm.stars} size={20} />
                  <span
                    class="min-w-0 flex-1 truncate font-medium {isSelected
                      ? 'text-pink-100'
                      : 'text-zinc-100'}"
                    title={bm.difficulty}
                  >
                    {bm.difficulty}
                  </span>
                  <DifficultyBadge
                    mode={bm.mode}
                    stars={bm.stars}
                    showModeIcon={false}
                    compact
                  />
                </div>
                <div
                  class="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 text-xs {isSelected
                    ? 'text-pink-200/85'
                    : 'text-zinc-400'}"
                >
                  <span class="font-mono">BID {bm.beatmap_id}</span>
                  {#if durationText || bpmText}
                    <span class="font-mono">
                      {[durationText, bpmText ? `${bpmText} BPM` : null]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  {/if}
                </div>
              </button>
            {/each}
          </div>
        {/if}
      </div>
    </article>
  {/if}
</div>

<BeatmapPlayerDialog
  bid={previewBeatmap?.beatmap_id}
  artist={detail?.artist}
  bind:open={playerOpen}
  title={detail && previewBeatmap
    ? `${detail.title} [${previewBeatmap.difficulty}]`
    : "谱面预览"}
  description={detail && previewBeatmap
    ? `${detail.artist} · 谱师: ${detail.creator} · ${formatMode(previewBeatmap.mode)} · BID #${previewBeatmap.beatmap_id}`
    : undefined}
  osuUrl={previewBeatmap ? publicOsuUrl(previewBeatmap.beatmap_id) : undefined}
  audioUrl={previewBeatmap
    ? publicAudioUrl(previewBeatmap.beatmap_id)
    : undefined}
/>
