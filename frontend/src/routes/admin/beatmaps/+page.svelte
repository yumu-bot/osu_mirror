<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import {
    api,
    formatApiError,
    beatmapOsuUrl,
    beatmapAudioUrl,
  } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import { formatBytes, formatModeString } from "#lib/format";
  import { auth } from "#lib/stores/auth.svelte";
  import { loadPageState, savePageState } from "#lib/stores/pageState";
  import BeatmapPreviewDialog from "#lib/components/BeatmapPreviewDialog.svelte";
  import DifficultyBadge from "#lib/components/DifficultyBadge.svelte";
  import { BeatmapPlayerDialog } from "#lib/beatmap-player";
  import PaginationBar from "#lib/components/PaginationBar.svelte";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Badge } from "#lib/components/ui/badge";
  import { Search, RefreshCw, Eye, FileText, FileArchive } from "@lucide/svelte";

  type BeatmapListView = components["schemas"]["BeatmapListView"];
  type CatalogPagination = components["schemas"]["CatalogPagination"];

  let items = $state<BeatmapListView[]>([]);
  let pagination = $state<CatalogPagination | null>(null);
  let loading = $state(true);
  let error = $state("");

  const STATE_KEY = "beatmaps";
  const saved = loadPageState(STATE_KEY, {
    q: "",
    mode: "",
    pageNum: 1,
    pageSize: 20,
  });

  let q = $state(saved.q);
  let mode = $state(saved.mode);
  let pageNum = $state(saved.pageNum);
  let pageSize = $state(saved.pageSize);
  let exporting = $state<AbortController | null>(null);
  let exportBytes = $state(0);
  let exportResult = $state("");
  const exportScope = $derived(
    mode === "" ? "all" : mode === "0" ? "std" : formatModeString(Number(mode)),
  );

  function persistState() {
    savePageState(STATE_KEY, { q, mode, pageNum, pageSize });
  }

  let previewOpen = $state(false);
  let current = $state<BeatmapListView | null>(null);
  let playerOpen = $state(false);
  let playerBeatmap = $state<BeatmapListView | null>(null);

  async function load() {
    persistState();
    loading = true;
    error = "";
    const { data, error: err } = await api.GET("/api/admin/beatmaps", {
      params: {
        query: {
          page: pageNum,
          page_size: pageSize,
          keyword: q.trim() || undefined,
          mode: mode === "" ? undefined : Number(mode),
        },
      },
    });
    loading = false;
    if (err || !data) {
      error = formatApiError(err, "加载谱面列表失败");
      return;
    }
    items = data.items;
    pagination = data.pagination;
  }

  function openPreview(bm: BeatmapListView) {
    current = bm;
    previewOpen = true;
  }

  function openPlayer(bm: BeatmapListView) {
    playerBeatmap = bm;
    playerOpen = true;
  }

  function handleSearch(e: SubmitEvent) {
    e.preventDefault();
    pageNum = 1;
    load();
  }

  async function exportOsu() {
    if (exporting) return;
    const browser = window as Window & {
      showSaveFilePicker?: (options: {
        suggestedName: string;
      }) => Promise<FileSystemFileHandle>;
    };
    if (!browser.showSaveFilePicker) {
      error = "流式保存需要桌面版 Chrome 或 Edge, 请通过 HTTPS 或 localhost 访问";
      return;
    }

    const controller = new AbortController();
    const { signal } = controller;
    const query = mode === "" ? "" : `?mode=${encodeURIComponent(mode)}`;
    exporting = controller;
    exportBytes = 0;
    exportResult = "";
    error = "";
    try {
      const handle = await browser.showSaveFilePicker({
        suggestedName: `beatmaps-${exportScope}.zip`,
      });
      const response = await fetch(`/api/admin/beatmaps/osu.zip${query}`, {
        headers: { Authorization: `Bearer ${auth.token}` },
        signal,
      });
      if (response.status === 401) auth.logout();
      if (
        !response.ok ||
        !response.body ||
        !response.headers.get("content-type")?.startsWith("application/zip")
      ) {
        if (response.status === 404) error = "当前模式没有可导出的谱面";
        else if (response.status === 409) error = "已有导出在进行, 请稍后重试";
        else error = `导出失败 (${response.status})`;
        return;
      }
      const progress = new TransformStream<Uint8Array, Uint8Array>({
        transform(chunk, stream) {
          exportBytes += chunk.byteLength;
          stream.enqueue(chunk);
        },
      });
      const file = await handle.createWritable();
      await response.body.pipeThrough(progress).pipeTo(file, { signal });
      exportResult = `已保存 ${handle.name} (${formatBytes(exportBytes)})`;
    } catch (e) {
      if (
        !signal.aborted &&
        !(e instanceof DOMException && e.name === "AbortError")
      ) {
        error = e instanceof Error ? `导出失败: ${e.message}` : "导出失败";
      }
    } finally {
      controller.abort();
      exporting = null;
    }
  }

  onMount(load);
  onDestroy(() => exporting?.abort());
</script>

<div class="space-y-4">
  <div
    class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
  >
    <form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
      <div class="relative w-full sm:w-64">
        <Search
          class="pointer-events-none absolute top-2.5 left-2.5 size-4 text-muted-foreground"
        />
        <Input
          placeholder="搜索难度名 / 谱面集标题..."
          class="pl-8"
          bind:value={q}
        />
      </div>
      <select
        class="h-9 rounded-md border bg-background px-2.5 text-sm"
        bind:value={mode}
        onchange={() => {
          pageNum = 1;
          load();
        }}
      >
        <option value="">全部模式</option>
        <option value="0">osu!</option>
        <option value="1">taiko</option>
        <option value="2">catch</option>
        <option value="3">mania</option>
      </select>
      <Button type="submit" size="sm" variant="secondary">查询</Button>
    </form>
    <div class="flex shrink-0 items-center gap-2">
      {#if exporting}
        <span class="text-sm text-muted-foreground">{formatBytes(exportBytes)}</span>
        <Button size="sm" variant="outline" onclick={() => exporting?.abort()}>
          取消导出
        </Button>
      {:else}
        <Button
          size="sm"
          variant="outline"
          title="按模式导出全部可用谱面, 不受搜索和分页影响"
          onclick={exportOsu}
        >
          <FileArchive class="size-4" />
          导出 {mode === "" ? "全部" : exportScope} .osu
        </Button>
      {/if}
      <Button size="sm" variant="ghost" onclick={load} disabled={loading}>
        <RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
      </Button>
    </div>
  </div>

  {#if exportResult}
    <p role="status" class="text-sm text-muted-foreground">{exportResult}</p>
  {/if}

  {#if error}
    <div
      class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive"
    >
      {error}
    </div>
  {/if}

  <!-- 移动端卡片列表 -->
  <div class="space-y-2.5 md:hidden">
    {#if loading && items.length === 0}
      <Card.Root
        ><Card.Content class="py-8 text-center text-sm text-muted-foreground"
          >加载中...</Card.Content
        ></Card.Root
      >
    {:else if items.length === 0}
      <Card.Root
        ><Card.Content class="py-8 text-center text-sm text-muted-foreground"
          >暂无谱面数据</Card.Content
        ></Card.Root
      >
    {:else}
      {#each items as bm (bm.id)}
        {@const sid = bm.official_set_id ?? bm.set_id}
        <Card.Root>
          <Card.Content class="space-y-2.5 p-3.5">
            <div class="flex items-start justify-between gap-2">
              <div class="min-w-0">
                <div class="truncate text-sm font-medium">{bm.difficulty}</div>
                <a
                  href="/admin/beatmapsets/{sid}"
                  class="block truncate text-xs text-muted-foreground hover:underline"
                >
                  #{sid}
                  {bm.set_title || ""}
                </a>
              </div>
              <span class="shrink-0 font-mono text-xs text-muted-foreground"
                >#{bm.beatmap_id}</span
              >
            </div>
            <div class="flex items-center justify-between gap-2">
              <div class="flex flex-wrap items-center gap-1">
                <span title={formatModeString(bm.mode)}>
                  <DifficultyBadge mode={bm.mode} stars={bm.stars} compact />
                </span>
                {#if bm.background_path}<Badge
                    variant="secondary"
                    class="text-[10px]">背景</Badge
                  >{/if}
                {#if bm.audio_path}<Badge
                    variant="secondary"
                    class="text-[10px]">音频</Badge
                  >{/if}
                {#if bm.video_path}<Badge
                    variant="secondary"
                    class="text-[10px]">视频</Badge
                  >{/if}
                <span class="font-mono text-xs text-muted-foreground"
                  >{formatBytes(bm.osu_size)}</span
                >
              </div>
              <div class="flex shrink-0 items-center gap-1.5">
                <Button
                  size="sm"
                  variant="outline"
                  onclick={() => openPreview(bm)}
                  class="h-7 gap-1 px-2.5 text-xs"
                >
                  <FileText class="size-3.5" />
                  文件
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  onclick={() => openPlayer(bm)}
                  class="h-7 gap-1 px-2.5 text-xs"
                >
                  <Eye class="size-3.5" />
                  预览
                </Button>
              </div>
            </div>
          </Card.Content>
        </Card.Root>
      {/each}
    {/if}
  </div>

  <!-- PC 端表格 -->
  <Card.Root class="hidden md:block">
    <div class="overflow-x-auto">
      <Table.Root>
        <Table.Header>
          <Table.Row>
            <Table.Head>Beatmap ID</Table.Head>
            <Table.Head>难度 / 所属谱面集</Table.Head>
            <Table.Head>模式 / 星级</Table.Head>
            <Table.Head>资源</Table.Head>
            <Table.Head class="text-right">.osu 大小</Table.Head>
            <Table.Head class="text-right">操作</Table.Head>
          </Table.Row>
        </Table.Header>
        <Table.Body>
          {#if loading && items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={6}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                加载中...
              </Table.Cell>
            </Table.Row>
          {:else if items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={6}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                暂无谱面数据
              </Table.Cell>
            </Table.Row>
          {:else}
            {#each items as bm (bm.id)}
              {@const sid = bm.official_set_id ?? bm.set_id}
              <Table.Row>
                <Table.Cell class="font-mono text-xs"
                  >{bm.beatmap_id}</Table.Cell
                >
                <Table.Cell class="max-w-xs">
                  <div class="truncate font-medium">{bm.difficulty}</div>
                  <a
                    href="/admin/beatmapsets/{sid}"
                    class="block truncate text-xs text-muted-foreground hover:underline"
                  >
                    #{sid}
                    {bm.set_title || ""}
                  </a>
                </Table.Cell>
                <Table.Cell>
                  <span title={formatModeString(bm.mode)}>
                    <DifficultyBadge mode={bm.mode} stars={bm.stars} compact />
                  </span>
                </Table.Cell>
                <Table.Cell>
                  <div class="flex flex-wrap gap-1">
                    {#if bm.background_path}
                      <Badge variant="secondary" class="text-[10px]">背景</Badge
                      >
                    {/if}
                    {#if bm.audio_path}
                      <Badge variant="secondary" class="text-[10px]">音频</Badge
                      >
                    {/if}
                    {#if bm.video_path}
                      <Badge variant="secondary" class="text-[10px]">视频</Badge
                      >
                    {/if}
                  </div>
                </Table.Cell>
                <Table.Cell class="text-right font-mono text-xs"
                  >{formatBytes(bm.osu_size)}</Table.Cell
                >
                <Table.Cell class="text-right">
                  <div class="inline-flex items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="outline"
                      onclick={() => openPreview(bm)}
                      class="gap-1.5"
                    >
                      <FileText class="size-3.5" />
                      文件
                    </Button>
                    <Button
                      size="sm"
                      variant="outline"
                      onclick={() => openPlayer(bm)}
                      class="gap-1.5"
                    >
                      <Eye class="size-3.5" />
                      预览
                    </Button>
                  </div>
                </Table.Cell>
              </Table.Row>
            {/each}
          {/if}
        </Table.Body>
      </Table.Root>
    </div>
  </Card.Root>

  {#if pagination}
    <PaginationBar
      {pagination}
      {pageNum}
      {pageSize}
      {loading}
      onPageChange={(p) => {
        pageNum = p;
        load();
      }}
      onPageSizeChange={(s) => {
        pageSize = s;
        pageNum = 1;
        load();
      }}
      onError={(msg) => (error = msg)}
    />
  {/if}
</div>

<BeatmapPreviewDialog bind:open={previewOpen} beatmap={current} />

<BeatmapPlayerDialog
  bid={playerBeatmap?.beatmap_id}
  bind:open={playerOpen}
  title={playerBeatmap
    ? `${playerBeatmap.set_title || "谱面预览"} [${playerBeatmap.difficulty}]`
    : "谱面预览"}
  description={playerBeatmap
    ? `Beatmap #${playerBeatmap.beatmap_id}`
    : undefined}
  osuUrl={playerBeatmap ? beatmapOsuUrl(playerBeatmap.beatmap_id) : undefined}
  audioUrl={playerBeatmap?.audio_path
    ? beatmapAudioUrl(playerBeatmap.beatmap_id)
    : undefined}
/>
