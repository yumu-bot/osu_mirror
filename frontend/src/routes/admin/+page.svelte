<script lang="ts">
  import { onMount } from "svelte";
  import { api, formatApiError } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import {
    formatBytes,
    formatDateTime,
    formatNumber,
    formatPercent,
    statusVariant,
  } from "#lib/format";
  import * as Card from "#lib/components/ui/card";
  import { Badge } from "#lib/components/ui/badge";
  import { Button } from "#lib/components/ui/button";
  import { Progress } from "#lib/components/ui/progress";
  import { Skeleton } from "#lib/components/ui/skeleton";
  import {
    RefreshCw,
    Disc3,
    HardDrive,
    ListTodo,
    Users,
    Activity,
    ShieldAlert,
  } from "@lucide/svelte";

  type Dashboard = components["schemas"]["Dashboard"];
  type ApiStats = components["schemas"]["ApiStats"];
  type CooldownInfo = components["schemas"]["CooldownInfo"];
  type HealthStatus = components["schemas"]["HealthStatus"];

  let loading = $state(true);
  let error = $state("");
  let dashboard = $state<Dashboard | null>(null);
  let apiStats = $state<ApiStats | null>(null);
  let cooldowns = $state<CooldownInfo[]>([]);
  let health = $state<HealthStatus | null>(null);

  async function load() {
    loading = true;
    error = "";
    const [dashRes, apiRes, cdRes, healthRes] = await Promise.all([
      api.GET("/api/admin/dashboard"),
      api.GET("/api/admin/stats/api"),
      api.GET("/api/admin/cooldowns"),
      api.GET("/api/health/ready"),
    ]);
    loading = false;
    if (dashRes.error) {
      error = formatApiError(dashRes.error, "加载总览数据失败");
      return;
    }
    dashboard = dashRes.data ?? null;
    apiStats = apiRes.data ?? null;
    cooldowns = cdRes.data?.items ?? [];
    health = healthRes.data ?? null;
  }

  onMount(load);
</script>

<div class="space-y-6">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div class="flex items-center gap-2 text-sm text-muted-foreground">
      {#if health}
        <Badge variant={statusVariant(health.status)}
          >服务: {health.status}</Badge
        >
        <Badge variant="outline">数据库: {health.database}</Badge>
        <Badge variant="outline">存储: {health.storage}</Badge>
      {/if}
      {#if dashboard?.generated_at}
        <span class="hidden sm:inline"
          >更新于 {formatDateTime(dashboard.generated_at)}</span
        >
      {/if}
    </div>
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

  {#if error}
    <Card.Root class="border-destructive">
      <Card.Content class="py-4 text-sm text-destructive">{error}</Card.Content>
    </Card.Root>
  {:else if loading && !dashboard}
    <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
      {#each [1, 2, 3, 4] as _}
        <Card.Root>
          <Card.Header class="pb-2"><Skeleton class="h-4 w-24" /></Card.Header>
          <Card.Content><Skeleton class="h-8 w-20" /></Card.Content>
        </Card.Root>
      {/each}
    </div>
  {:else if dashboard}
    <!-- 核心指标 -->
    <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-2">
          <Card.Title class="text-sm font-medium text-muted-foreground"
            >谱面集总数</Card.Title
          >
          <Disc3 class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatNumber(dashboard.beatmapsets.total)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            就绪 {formatNumber(dashboard.beatmapsets.ready)} · 等待 {formatNumber(
              dashboard.beatmapsets.pending,
            )} · 禁用 {formatNumber(dashboard.beatmapsets.disabled)}
          </p>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-2">
          <Card.Title class="text-sm font-medium text-muted-foreground"
            >存储占用</Card.Title
          >
          <HardDrive class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatBytes(dashboard.storage.blobs.bytes_present)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            Blob {formatNumber(dashboard.storage.blobs.present)} · 文件 {formatNumber(
              dashboard.storage.references.files,
            )} · 可回收 {formatBytes(
              dashboard.storage.blobs.bytes_unreferenced,
            )}
          </p>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-2">
          <Card.Title class="text-sm font-medium text-muted-foreground"
            >任务队列</Card.Title
          >
          <ListTodo class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatNumber(dashboard.jobs.running + dashboard.jobs.queued)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            运行中 {formatNumber(dashboard.jobs.running)} · 排队 {formatNumber(
              dashboard.jobs.queued,
            )} · 失败 {formatNumber(dashboard.jobs.failed)}
          </p>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-2">
          <Card.Title class="text-sm font-medium text-muted-foreground"
            >下载账号 (24h)</Card.Title
          >
          <Users class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatNumber(dashboard.accounts.remaining_24h)} / {formatNumber(
              dashboard.accounts.daily_capacity,
            )}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            启用 {formatNumber(dashboard.accounts.enabled)}/{formatNumber(
              dashboard.accounts.total,
            )} · 冷却 {formatNumber(dashboard.accounts.cooling_down)}
          </p>
        </Card.Content>
      </Card.Root>
    </div>

    <!-- 额度与状态详情 -->
    <div class="grid gap-4 lg:grid-cols-2">
      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-3">
          <Card.Title class="text-base font-medium"
            >下载与账号额度 (24h)</Card.Title
          >
          <Users class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content class="space-y-3 text-sm">
          <div class="space-y-1.5">
            <div class="flex justify-between text-xs text-muted-foreground">
              <span
                >已用 {formatNumber(dashboard.accounts.used_24h)} / 总容量 {formatNumber(
                  dashboard.accounts.daily_capacity,
                )}</span
              >
              <span
                >{formatPercent(
                  dashboard.accounts.used_24h,
                  dashboard.accounts.daily_capacity,
                )}%</span
              >
            </div>
            <Progress
              value={formatPercent(
                dashboard.accounts.used_24h,
                dashboard.accounts.daily_capacity,
              )}
            />
          </div>
          <div class="grid grid-cols-3 gap-2 pt-2 text-center">
            <div class="rounded-md border p-2">
              <div class="text-xs text-muted-foreground">成功下载</div>
              <div class="mt-0.5 font-semibold">
                {formatNumber(dashboard.downloads.succeeded)}
              </div>
            </div>
            <div class="rounded-md border p-2">
              <div class="text-xs text-muted-foreground">失败</div>
              <div class="mt-0.5 font-semibold">
                {formatNumber(dashboard.downloads.failed)}
              </div>
            </div>
            <div class="rounded-md border p-2">
              <div class="text-xs text-muted-foreground">下载流量</div>
              <div class="mt-0.5 font-semibold">
                {formatBytes(dashboard.downloads.bytes_succeeded)}
              </div>
            </div>
          </div>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-3">
          <Card.Title class="text-base font-medium"
            >上游 API 滑动窗口</Card.Title
          >
          <Activity class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content class="space-y-3 text-sm">
          {#if apiStats}
            <div class="space-y-1.5">
              <div class="flex justify-between text-xs text-muted-foreground">
                <span
                  >已计费 {formatNumber(apiStats.counted)} / 额度 {formatNumber(
                    apiStats.quota,
                  )} (窗口 {apiStats.window_seconds}s)</span
                >
                <span>{formatPercent(apiStats.counted, apiStats.quota)}%</span>
              </div>
              <Progress
                value={formatPercent(apiStats.counted, apiStats.quota)}
              />
            </div>
            <div class="grid grid-cols-3 gap-2 pt-2 text-center">
              <div class="rounded-md border p-2">
                <div class="text-xs text-muted-foreground">剩余额度</div>
                <div class="mt-0.5 font-semibold">
                  {formatNumber(apiStats.remaining)}
                </div>
              </div>
              <div class="rounded-md border p-2">
                <div class="text-xs text-muted-foreground">查询排队</div>
                <div class="mt-0.5 font-semibold">
                  {formatNumber(apiStats.queries.queued)}
                </div>
              </div>
              <div class="rounded-md border p-2">
                <div class="text-xs text-muted-foreground">查询运行中</div>
                <div class="mt-0.5 font-semibold">
                  {formatNumber(apiStats.queries.running)}
                </div>
              </div>
            </div>
          {:else}
            <p class="text-muted-foreground">暂无数据</p>
          {/if}
        </Card.Content>
      </Card.Root>
    </div>

    <!-- 冷却状态 -->
    {#if cooldowns.length > 0}
      <Card.Root>
        <Card.Header class="flex flex-row items-center justify-between pb-3">
          <Card.Title class="text-base font-medium">共享冷却状态</Card.Title>
          <ShieldAlert class="size-4 text-muted-foreground" />
        </Card.Header>
        <Card.Content>
          <div class="grid gap-3 sm:grid-cols-2">
            {#each cooldowns as cd (cd.scope)}
              <div
                class="flex items-center justify-between rounded-md border p-3 text-sm"
              >
                <div class="space-y-0.5">
                  <div class="font-medium uppercase">{cd.scope}</div>
                  <div class="text-xs text-muted-foreground">
                    {cd.reason || "无原因"} · 退避等级 {cd.backoff_level}
                  </div>
                </div>
                <div class="text-right">
                  <Badge variant={cd.active ? "destructive" : "outline"}>
                    {cd.active ? `冷却中 (${cd.remaining_seconds}s)` : "正常"}
                  </Badge>
                  {#if cd.until}
                    <div class="mt-1 text-xs text-muted-foreground">
                      {formatDateTime(cd.until)}
                    </div>
                  {/if}
                </div>
              </div>
            {/each}
          </div>
        </Card.Content>
      </Card.Root>
    {/if}
  {/if}
</div>
