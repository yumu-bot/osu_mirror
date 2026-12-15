<script lang="ts">
	import { onMount } from 'svelte';
	import { api, formatApiError } from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, formatNumber } from '#lib/format';
	import BeatmapPreviewDialog from '#lib/components/BeatmapPreviewDialog.svelte';
	import * as Card from '#lib/components/ui/card';
	import * as Table from '#lib/components/ui/table';
	import { Button } from '#lib/components/ui/button';
	import { Input } from '#lib/components/ui/input';
	import { Badge } from '#lib/components/ui/badge';
	import { Search, RefreshCw, Eye, ChevronLeft, ChevronRight } from '@lucide/svelte';

	type BeatmapListView = components['schemas']['BeatmapListView'];
	type CatalogPagination = components['schemas']['CatalogPagination'];

	let items = $state<BeatmapListView[]>([]);
	let pagination = $state<CatalogPagination | null>(null);
	let loading = $state(true);
	let error = $state('');

	let q = $state('');
	let mode = $state('');
	let pageNum = $state(1);
	const pageSize = 20;

	let previewOpen = $state(false);
	let current = $state<BeatmapListView | null>(null);

	async function load() {
		loading = true;
		error = '';
		const query: Record<string, unknown> = { page: pageNum, page_size: pageSize };
		if (q.trim()) query.q = q.trim();
		if (mode) query.mode = mode;

		const { data, error: err } = await api.GET('/api/admin/beatmaps', {
			params: { query: query as any }
		});
		loading = false;
		if (err || !data) {
			error = formatApiError(err, '加载谱面列表失败');
			return;
		}
		items = data.items;
		pagination = data.pagination;
	}

	function openPreview(bm: BeatmapListView) {
		current = bm;
		previewOpen = true;
	}

	function handleSearch(e: SubmitEvent) {
		e.preventDefault();
		pageNum = 1;
		load();
	}

    function mapMode(m: number): string {
        switch (m) {
            case 1: return "taiko";
            case 2: return "catch";
            case 3: return "mania";
            default: return "osu";
        }
    }

	onMount(load);
</script>

<div class="space-y-4">
	<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
		<form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
			<div class="relative w-full sm:w-64">
				<Search class="pointer-events-none absolute top-2.5 left-2.5 size-4 text-muted-foreground" />
				<Input placeholder="搜索难度名 / 谱面集标题..." class="pl-8" bind:value={q} />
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
		<Button size="sm" variant="ghost" onclick={load} disabled={loading}>
			<RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
		</Button>
	</div>

	{#if error}
		<div class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive">{error}</div>
	{/if}

	<!-- 移动端卡片列表 -->
	<div class="space-y-2.5 md:hidden">
		{#if loading && items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">加载中...</Card.Content></Card.Root>
		{:else if items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">暂无谱面数据</Card.Content></Card.Root>
		{:else}
			{#each items as bm (bm.id)}
				{@const sid = bm.official_set_id ?? bm.set_id}
				<Card.Root>
					<Card.Content class="space-y-2.5 p-3.5">
						<div class="flex items-start justify-between gap-2">
							<div class="min-w-0">
								<div class="truncate text-sm font-medium">{bm.difficulty}</div>
								<a href="/beatmapsets/{sid}" class="block truncate text-xs text-muted-foreground hover:underline">
									#{sid} {bm.set_title || ''}
								</a>
							</div>
							<span class="shrink-0 font-mono text-xs text-muted-foreground">#{bm.beatmap_id}</span>
						</div>
						<div class="flex items-center justify-between gap-2">
							<div class="flex flex-wrap items-center gap-1">
								<Badge variant="outline" class="text-[10px]">{mapMode(bm.mode)}</Badge>
								{#if bm.background_path}<Badge variant="secondary" class="text-[10px]">背景</Badge>{/if}
								{#if bm.audio_path}<Badge variant="secondary" class="text-[10px]">音频</Badge>{/if}
								{#if bm.video_path}<Badge variant="secondary" class="text-[10px]">视频</Badge>{/if}
								<span class="font-mono text-xs text-muted-foreground">{formatBytes(bm.osu_size)}</span>
							</div>
							<Button size="sm" variant="outline" onclick={() => openPreview(bm)} class="h-7 shrink-0 gap-1 px-2.5 text-xs">
								<Eye class="size-3.5" />
								预览
							</Button>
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
						<Table.Head>模式</Table.Head>
						<Table.Head>资源</Table.Head>
						<Table.Head class="text-right">.osu 大小</Table.Head>
						<Table.Head class="text-right">操作</Table.Head>
					</Table.Row>
				</Table.Header>
				<Table.Body>
					{#if loading && items.length === 0}
						<Table.Row>
							<Table.Cell colspan={6} class="py-8 text-center text-sm text-muted-foreground">
								加载中...
							</Table.Cell>
						</Table.Row>
					{:else if items.length === 0}
						<Table.Row>
							<Table.Cell colspan={6} class="py-8 text-center text-sm text-muted-foreground">
								暂无谱面数据
							</Table.Cell>
						</Table.Row>
					{:else}
						{#each items as bm (bm.id)}
							{@const sid = bm.official_set_id ?? bm.set_id}
							<Table.Row>
								<Table.Cell class="font-mono text-xs">{bm.beatmap_id}</Table.Cell>
								<Table.Cell class="max-w-xs">
									<div class="truncate font-medium">{bm.difficulty}</div>
									<a
										href="/beatmapsets/{sid}"
										class="block truncate text-xs text-muted-foreground hover:underline"
									>
										#{sid} {bm.set_title || ''}
									</a>
								</Table.Cell>
								<Table.Cell><Badge variant="outline">{mapMode(bm.mode)}</Badge></Table.Cell>
								<Table.Cell>
									<div class="flex flex-wrap gap-1">
										{#if bm.background_path}
											<Badge variant="secondary" class="text-[10px]">背景</Badge>
										{/if}
										{#if bm.audio_path}
											<Badge variant="secondary" class="text-[10px]">音频</Badge>
										{/if}
										{#if bm.video_path}
											<Badge variant="secondary" class="text-[10px]">视频</Badge>
										{/if}
									</div>
								</Table.Cell>
								<Table.Cell class="text-right font-mono text-xs">{formatBytes(bm.osu_size)}</Table.Cell>
								<Table.Cell class="text-right">
									<Button size="sm" variant="outline" onclick={() => openPreview(bm)} class="gap-1.5">
										<Eye class="size-3.5" />
										预览与文件
									</Button>
								</Table.Cell>
							</Table.Row>
						{/each}
					{/if}
				</Table.Body>
			</Table.Root>
		</div>
	</Card.Root>

	{#if pagination}
		<div class="flex flex-wrap items-center justify-between gap-2 text-sm text-muted-foreground">
			<span>共 {formatNumber(pagination.total)} 条 · 第 {pagination.page} / {Math.max(1, pagination.total_pages)} 页</span>
			<div class="flex items-center gap-2">
				<Button
					size="sm"
					variant="outline"
					disabled={pageNum <= 1 || loading}
					onclick={() => {
						pageNum -= 1;
						load();
					}}
				>
					<ChevronLeft class="size-4" />
					上一页
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={pageNum >= pagination.total_pages || loading}
					onclick={() => {
						pageNum += 1;
						load();
					}}
				>
					下一页
					<ChevronRight class="size-4" />
				</Button>
			</div>
		</div>
	{/if}
</div>

<BeatmapPreviewDialog bind:open={previewOpen} beatmap={current} />
