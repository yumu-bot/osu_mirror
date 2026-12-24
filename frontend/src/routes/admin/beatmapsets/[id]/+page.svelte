<script lang="ts">
  import { onMount } from "svelte";
  import { page } from "$app/state";
  import { goto } from "$app/navigation";
  import {
    api,
    formatApiError,
    beatmapFileUrl,
    beatmapOsuUrl,
    beatmapAudioUrl,
  } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import {
    formatBytes,
    formatDateTime,
    statusVariant,
    formatModeString,
  } from "#lib/format";
  import BeatmapPreviewDialog from "#lib/components/BeatmapPreviewDialog.svelte";
  import DifficultyBadge from "#lib/components/DifficultyBadge.svelte";
  import { BeatmapPlayerDialog } from "#lib/beatmap-player";
  import { sortByModeAndStars } from "#lib/difficultyColor";
  import * as Card from "#lib/components/ui/card";
  import * as Tabs from "#lib/components/ui/tabs";
  import * as Dialog from "#lib/components/ui/dialog";
  import * as Table from "#lib/components/ui/table";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Label } from "#lib/components/ui/label";
  import { Badge } from "#lib/components/ui/badge";
  import { Checkbox } from "#lib/components/ui/checkbox";
  import {
    ArrowLeft,
    RefreshCw,
    RotateCcw,
    Trash2,
    Pencil,
    Download,
    Eye,
    FileText,
    Image,
    Music,
    Film,
    File,
  } from "@lucide/svelte";

  type BeatmapsetDetail = components["schemas"]["BeatmapsetDetail"];
  type BeatmapListView = components["schemas"]["BeatmapListView"];
  type FileListView = components["schemas"]["FileListView"];

  const setId = $derived(Number(page.params.id));

  let detail = $state<BeatmapsetDetail | null>(null);
  let beatmaps = $state<BeatmapListView[]>([]);
  let files = $state<FileListView[]>([]);
  let loading = $state(true);
  let error = $state("");
  let feedback = $state("");
  let actionLoading = $state(false);

  let editOpen = $state(false);
  let editTitle = $state("");
  let editArtist = $state("");
  let editCreator = $state("");
  let editUpdateEnabled = $state(true);

  let previewBeatmap = $state<BeatmapListView | null>(null);
  let previewOpen = $state(false);
  let playerBeatmap = $state<BeatmapListView | null>(null);
  let playerOpen = $state(false);

  const sortedBeatmaps = $derived(
    sortByModeAndStars(beatmaps, (b) => b.beatmap_id),
  );
  const representativeBeatmapId = $derived(
    beatmaps.find((b) => b.beatmap_id > 0)?.beatmap_id ?? null,
  );

  async function load() {
    if (!Number.isInteger(setId) || setId <= 0) {
      error = "无效的谱面集 ID";
      loading = false;
      return;
    }
    loading = true;
    error = "";
    const [detailRes, bmRes, fileRes] = await Promise.all([
      api.GET("/api/admin/beatmapsets/{id}", {
        params: { path: { id: setId } },
      }),
      api.GET("/api/admin/beatmapsets/{id}/beatmaps", {
        params: { path: { id: setId }, query: { page: 1, page_size: 200 } },
      }),
      api.GET("/api/admin/beatmapsets/{id}/files", {
        params: { path: { id: setId }, query: { page: 1, page_size: 500 } },
      }),
    ]);
    loading = false;
    if (detailRes.error || !detailRes.data) {
      error = formatApiError(detailRes.error, "加载谱面集详情失败");
      return;
    }
    detail = detailRes.data;
    beatmaps = bmRes.data?.items ?? [];
    files = fileRes.data?.items ?? [];
  }

  function openEdit() {
    if (!detail) return;
    editTitle = detail.title_override ?? "";
    editArtist = detail.artist_override ?? "";
    editCreator = detail.creator_override ?? "";
    editUpdateEnabled = detail.update_enabled;
    editOpen = true;
  }

  async function saveEdit(e: SubmitEvent) {
    e.preventDefault();
    actionLoading = true;
    const { error: err } = await api.PATCH("/api/admin/beatmapsets/{id}", {
      params: { path: { id: setId } },
      body: {
        title_override: editTitle.trim() || null,
        artist_override: editArtist.trim() || null,
        creator_override: editCreator.trim() || null,
        update_enabled: editUpdateEnabled,
      },
    });
    actionLoading = false;
    if (err) {
      error = formatApiError(err, "更新失败");
      return;
    }
    editOpen = false;
    feedback = "元数据已更新";
    await load();
  }

  async function triggerCheck() {
    actionLoading = true;
    const { data, error: err } = await api.POST(
      "/api/admin/beatmapsets/{id}/check",
      {
        params: { path: { id: setId } },
      },
    );
    actionLoading = false;
    if (err) {
      error = formatApiError(err, "提交更新检查失败");
      return;
    }
    feedback = `已提交更新检查任务 #${data?.job_id ?? ""}`;
  }

  async function triggerRedownload() {
    actionLoading = true;
    const { data, error: err } = await api.POST(
      "/api/admin/beatmapsets/{id}/redownload",
      {
        params: { path: { id: setId } },
      },
    );
    actionLoading = false;
    if (err) {
      error = formatApiError(err, "提交重下任务失败");
      return;
    }
    feedback = `已提交强制重下任务 #${data?.job_id ?? ""}`;
  }

  async function triggerRestore() {
    actionLoading = true;
    const { error: err } = await api.POST(
      "/api/admin/beatmapsets/{id}/restore",
      {
        params: { path: { id: setId } },
      },
    );
    actionLoading = false;
    if (err) {
      error = formatApiError(err, "恢复失败");
      return;
    }
    feedback = "谱面集已恢复";
    await load();
  }

  async function triggerDelete(hard: boolean) {
    const msg = hard
      ? "确认彻底移除该谱面集记录？此操作不可逆，移除后将从「已禁用」消失且允许后续重新缓存。"
      : "确认删除该谱面集？将禁用不再缓存，并立即永久删除实际文件与索引，保留禁用记录以便在「已禁用」中独立查询。";
    if (!confirm(msg)) return;
    actionLoading = true;
    const { error: err } = await api.DELETE("/api/admin/beatmapsets/{id}", {
      params: { path: { id: setId }, query: { hard } },
    });
    actionLoading = false;
    if (err) {
      error = formatApiError(err, "操作失败");
      return;
    }
    if (hard) {
      await goto("/admin/beatmapsets");
    } else {
      feedback = "已永久删除文件与索引并禁用（可在「已禁用」中查询）";
      await load();
    }
  }

  function openBeatmapPreview(bm: BeatmapListView) {
    previewBeatmap = bm;
    previewOpen = true;
  }

  function openBeatmapPlayer(bm: BeatmapListView) {
    playerBeatmap = bm;
    playerOpen = true;
  }

  function fileIcon(role: string) {
    const r = role.toLowerCase();
    if (r.includes("image") || r.includes("bg") || r.includes("background"))
      return Image;
    if (r.includes("audio")) return Music;
    if (r.includes("video")) return Film;
    if (r.includes("osu") || r.includes("storyboard")) return FileText;
    return File;
  }

  onMount(load);
</script>

<div class="space-y-5">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <Button variant="ghost" size="sm" href="/admin/beatmapsets" class="gap-1.5">
      <ArrowLeft class="size-4" />
      返回谱面集列表
    </Button>
    <Button
      variant="outline"
      size="sm"
      onclick={load}
      disabled={loading}
      class="gap-1.5"
    >
      <RefreshCw class="size-3.5 {loading ? 'animate-spin' : ''}" />
      刷新
    </Button>
  </div>

  {#if feedback}
    <div class="rounded-md border bg-muted/50 px-3 py-2 text-sm">
      {feedback}
    </div>
  {/if}
  {#if error}
    <div
      class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive"
    >
      {error}
    </div>
  {/if}

  {#if detail}
    <Card.Root>
      <Card.Header
        class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between"
      >
        <div class="space-y-1">
          <div class="flex flex-wrap items-center gap-2">
            <Card.Title class="text-lg sm:text-xl"
              >{detail.title || "(无标题)"}</Card.Title
            >
            <Badge variant="outline"
              >#{detail.official_set_id ?? detail.id}</Badge
            >
            <Badge variant="outline">{detail.source}</Badge>
            {#if detail.disabled}
              <Badge variant="destructive">已禁用</Badge>
            {:else if detail.ready}
              <Badge variant="default">就绪</Badge>
              {#if detail.incomplete}<Badge variant="outline">不完整</Badge
                >{/if}
              {#if detail.checksum_failed}<Badge variant="outline"
                  >校验未通过</Badge
                >{/if}
              {#if detail.upstream_state === "unavailable"}<Badge
                  variant="outline">上游不可用</Badge
                >{/if}
            {:else}
              <Badge variant="secondary">未就绪</Badge>
            {/if}
          </div>
          <Card.Description>
            {detail.artist || "-"} · 作者 {detail.creator || "-"} · {detail
              .stats.beatmap_count} 谱面 · {detail.stats.file_count} 文件 · {formatBytes(
              detail.stats.total_size,
            )}
          </Card.Description>
        </div>

        <div class="flex flex-wrap gap-2">
          <Button
            size="sm"
            variant="outline"
            onclick={openEdit}
            class="gap-1.5"
          >
            <Pencil class="size-3.5" />
            编辑
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={actionLoading}
            onclick={triggerCheck}
          >
            检查更新
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={actionLoading}
            onclick={triggerRedownload}
          >
            强制重下
          </Button>
          {#if detail.disabled}
            <Button
              size="sm"
              variant="default"
              disabled={actionLoading}
              onclick={triggerRestore}
              class="gap-1.5"
            >
              <RotateCcw class="size-3.5" />
              恢复
            </Button>
          {:else}
            <Button
              size="sm"
              variant="destructive"
              disabled={actionLoading}
              onclick={() => triggerDelete(false)}
              class="gap-1.5"
            >
              <Trash2 class="size-3.5" />
              删除 (禁用并清文件)
            </Button>
          {/if}
          <Button
            size="sm"
            variant="outline"
            disabled={actionLoading}
            onclick={() => triggerDelete(true)}
            class="gap-1.5 text-destructive hover:text-destructive"
          >
            <Trash2 class="size-3.5" />
            彻底移除记录
          </Button>
        </div>
      </Card.Header>
      <Card.Content class="space-y-3">
        {#if detail.disabled}
          <div
            class="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive"
          >
            该谱面集已禁用（不再缓存，实际文件与索引已清除）
            {#if detail.disabled_at}
              · 禁用时间: {formatDateTime(detail.disabled_at)}
            {/if}
            {#if detail.disable_reason}
              · 原因: {detail.disable_reason}
            {/if}
          </div>
        {/if}
        <div class="grid grid-cols-2 gap-3 text-xs lg:grid-cols-4">
          <div class="rounded-md border p-2.5">
            <div class="text-muted-foreground">官方 Set ID</div>
            <div class="mt-0.5 font-mono text-sm">
              {detail.official_set_id ?? "-"}
            </div>
          </div>
          <div class="rounded-md border p-2.5">
            <div class="text-muted-foreground">自动更新</div>
            <div class="mt-0.5 text-sm">
              {detail.update_enabled ? "已启用" : "已关闭"}
            </div>
          </div>
          <div class="rounded-md border p-2.5">
            <div class="text-muted-foreground">上次检查</div>
            <div class="mt-0.5 text-sm">
              {formatDateTime(detail.last_checked_at)}
            </div>
          </div>
          <div class="rounded-md border p-2.5">
            <div class="text-muted-foreground">下次检查</div>
            <div class="mt-0.5 text-sm">
              {formatDateTime(detail.next_check_at)}
            </div>
          </div>
        </div>
      </Card.Content>
    </Card.Root>

    <Tabs.Root value="beatmaps">
      <Tabs.List>
        <Tabs.Trigger value="beatmaps">谱面 ({beatmaps.length})</Tabs.Trigger>
        <Tabs.Trigger value="files">全部文件 ({files.length})</Tabs.Trigger>
      </Tabs.List>

      <Tabs.Content value="beatmaps" class="mt-4">
        <!-- 移动端卡片 -->
        <div class="space-y-2.5 md:hidden">
          {#if beatmaps.length === 0}
            <Card.Root
              ><Card.Content
                class="py-6 text-center text-sm text-muted-foreground"
                >暂无谱面</Card.Content
              ></Card.Root
            >
          {:else}
            {#each sortedBeatmaps as bm (bm.id)}
              <Card.Root>
                <Card.Content
                  class="flex items-center justify-between gap-2 p-3.5"
                >
                  <div class="min-w-0 space-y-1">
                    <div class="truncate text-sm font-medium">
                      {bm.difficulty}
                    </div>
                    <div
                      class="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground"
                    >
                      <span class="font-mono">#{bm.beatmap_id}</span>
                      <span title={formatModeString(bm.mode)}>
                        <DifficultyBadge
                          mode={bm.mode}
                          stars={bm.stars}
                          compact
                        />
                      </span>
                      <span class="font-mono">{formatBytes(bm.osu_size)}</span>
                    </div>
                  </div>
                  <div class="flex shrink-0 items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="outline"
                      onclick={() => openBeatmapPreview(bm)}
                      class="gap-1"
                    >
                      <FileText class="size-3.5" />
                      文件
                    </Button>
                    <Button
                      size="sm"
                      variant="outline"
                      onclick={() => openBeatmapPlayer(bm)}
                      class="gap-1"
                    >
                      <Eye class="size-3.5" />
                      预览
                    </Button>
                  </div>
                </Card.Content>
              </Card.Root>
            {/each}
          {/if}
        </div>

        <!-- PC 表格 -->
        <Card.Root class="hidden md:block">
          <div class="overflow-x-auto">
            <Table.Root>
              <Table.Header>
                <Table.Row>
                  <Table.Head>Beatmap ID</Table.Head>
                  <Table.Head>难度名</Table.Head>
                  <Table.Head>模式 / 星级</Table.Head>
                  <Table.Head>背景 / 音频</Table.Head>
                  <Table.Head class="text-right">.osu 大小</Table.Head>
                  <Table.Head class="text-right">操作</Table.Head>
                </Table.Row>
              </Table.Header>
              <Table.Body>
                {#if beatmaps.length === 0}
                  <Table.Row>
                    <Table.Cell
                      colspan={6}
                      class="py-6 text-center text-sm text-muted-foreground"
                    >
                      暂无谱面
                    </Table.Cell>
                  </Table.Row>
                {:else}
                  {#each sortedBeatmaps as bm (bm.id)}
                    <Table.Row>
                      <Table.Cell class="font-mono text-xs"
                        >{bm.beatmap_id}</Table.Cell
                      >
                      <Table.Cell class="font-medium"
                        >{bm.difficulty}</Table.Cell
                      >
                      <Table.Cell>
                        <span title={formatModeString(bm.mode)}>
                          <DifficultyBadge
                            mode={bm.mode}
                            stars={bm.stars}
                            compact
                          />
                        </span>
                      </Table.Cell>
                      <Table.Cell
                        class="max-w-xs truncate text-xs text-muted-foreground"
                      >
                        {bm.background_path || "-"} / {bm.audio_path || "-"}
                      </Table.Cell>
                      <Table.Cell class="text-right font-mono text-xs"
                        >{formatBytes(bm.osu_size)}</Table.Cell
                      >
                      <Table.Cell class="text-right">
                        <div class="inline-flex items-center gap-1.5">
                          <Button
                            size="sm"
                            variant="outline"
                            onclick={() => openBeatmapPreview(bm)}
                            class="gap-1.5"
                          >
                            <FileText class="size-3.5" />
                            文件
                          </Button>
                          <Button
                            size="sm"
                            variant="outline"
                            onclick={() => openBeatmapPlayer(bm)}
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
      </Tabs.Content>

      <Tabs.Content value="files" class="mt-4">
        {#if files.length === 0}
          <Card.Root>
            <Card.Content class="py-8 text-center text-sm text-muted-foreground"
              >暂无文件</Card.Content
            >
          </Card.Root>
        {:else}
          <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {#each files as f (f.id)}
              {@const Icon = fileIcon(f.role)}
              <Card.Root class="flex flex-col justify-between">
                <Card.Header class="pb-2">
                  <div class="flex items-start justify-between gap-2">
                    <div class="flex min-w-0 items-center gap-2">
                      <Icon class="size-4 shrink-0 text-muted-foreground" />
                      <Card.Title
                        class="truncate text-sm font-medium"
                        title={f.path}
                      >
                        {f.path}
                      </Card.Title>
                    </div>
                    <Badge
                      variant={statusVariant(f.blob_status)}
                      class="shrink-0 text-[10px]"
                    >
                      {f.role}
                    </Badge>
                  </div>
                </Card.Header>
                <Card.Content
                  class="flex items-center justify-between pt-0 text-xs text-muted-foreground"
                >
                  <span class="font-mono">{formatBytes(f.size)}</span>
                  {#if representativeBeatmapId}
                    <Button
                      size="sm"
                      variant="outline"
                      href={beatmapFileUrl(representativeBeatmapId, f.path)}
                      target="_blank"
                      rel="noreferrer"
                      class="h-7 gap-1 px-2 text-xs"
                    >
                      <Download class="size-3" />
                      下载
                    </Button>
                  {:else}
                    <span class="text-xs text-muted-foreground"
                      >无可用谱面 ID</span
                    >
                  {/if}
                </Card.Content>
              </Card.Root>
            {/each}
          </div>
        {/if}
      </Tabs.Content>
    </Tabs.Root>
  {/if}
</div>

<Dialog.Root bind:open={editOpen}>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>编辑谱面集元数据</Dialog.Title>
      <Dialog.Description>留空表示清除覆盖值</Dialog.Description>
    </Dialog.Header>
    <form onsubmit={saveEdit} class="space-y-4">
      <div class="space-y-2">
        <Label for="edit-title">标题覆盖</Label>
        <Input id="edit-title" bind:value={editTitle} />
      </div>
      <div class="space-y-2">
        <Label for="edit-artist">艺术家覆盖</Label>
        <Input id="edit-artist" bind:value={editArtist} />
      </div>
      <div class="space-y-2">
        <Label for="edit-creator">作者覆盖</Label>
        <Input id="edit-creator" bind:value={editCreator} />
      </div>
      <div class="flex items-center gap-2">
        <Checkbox id="edit-update" bind:checked={editUpdateEnabled} />
        <Label for="edit-update">允许自动更新检查</Label>
      </div>
      <Dialog.Footer>
        <Button
          type="button"
          variant="outline"
          onclick={() => (editOpen = false)}>取消</Button
        >
        <Button type="submit" disabled={actionLoading}>保存</Button>
      </Dialog.Footer>
    </form>
  </Dialog.Content>
</Dialog.Root>

<BeatmapPreviewDialog
  bind:open={previewOpen}
  beatmap={previewBeatmap}
  initialFiles={files}
/>

<BeatmapPlayerDialog
  bid={playerBeatmap?.beatmap_id}
  artist={detail?.artist}
  bind:open={playerOpen}
  title={playerBeatmap
    ? `${detail?.title || playerBeatmap.set_title || "谱面预览"} [${playerBeatmap.difficulty}]`
    : "谱面预览"}
  description={playerBeatmap
    ? `Beatmap #${playerBeatmap.beatmap_id}`
    : undefined}
  osuUrl={playerBeatmap ? beatmapOsuUrl(playerBeatmap.beatmap_id) : undefined}
  audioUrl={playerBeatmap?.audio_path
    ? beatmapAudioUrl(playerBeatmap.beatmap_id)
    : undefined}
/>
