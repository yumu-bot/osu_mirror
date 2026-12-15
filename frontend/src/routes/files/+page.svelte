<script lang="ts">
	import { onMount } from 'svelte';
	import { api, formatApiError } from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, formatNumber, statusVariant } from '#lib/format';
	import * as Card from '#lib/components/ui/card';
	import * as Table from '#lib/components/ui/table';
	import { Button } from '#lib/components/ui/button';
	import { Input } from '#lib/components/ui/input';
	import { Badge } from '#lib/components/ui/badge';
	import { Search, RefreshCw, ChevronLeft, ChevronRight } from '@lucide/svelte';

	type FileListView = components['schemas']['FileListView'];
	type CatalogPagination = components['schemas']['CatalogPagination'];

	let items = $state<FileListView[]>([]);
	let pagination = $state<CatalogPagination | null>(null);
	let totalSize = $state<number>(0);
	let loading = $state(true);
	let error = $state('');

	let q = $state('');
	let role = $state('');
	let pageNum = $state(1);
	const pageSize = 20;

	async function load() {
		loading = true;
		error = '';
		const query: Record<string, unknown> = { page: pageNum, page_size: pageSize };
		if (q.trim()) query.q = q.trim();
		if (role) query.role = role;

		const { data, error: err } = await api.GET('/api/admin/files', {
			params: { query: query as any }
		});
		loading = false;
		if (err || !data) {
			error = formatApiError(err, '加载文件索引失败');
			return;
		}
		items = data.items;
		pagination = data.pagination;
		totalSize = data.total_size;
	}

	function handleSearch(e: SubmitEvent) {
		e.preventDefault();
		pageNum = 1;
		load();
	}

	onMount(load);
</script>

<div class="space-y-4">
	<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
		<form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
			<div class="relative w-full sm:w-64">
				<Search class="pointer-events-none absolute top-2.5 left-2.5 size-4 text-muted-foreground" />
				<Input placeholder="搜索文件路径 / 谱面集..." class="pl-8" bind:value={q} />
			</div>
			<Input placeholder="按角色过滤 (如 audio/image)" class="w-44" bind:value={role} />
			<Button type="submit" size="sm" variant="secondary">查询</Button>
		</form>
		<div class="flex items-center gap-2 text-xs text-muted-foreground">
			<span>匹配总大小: {formatBytes(totalSize)}</span>
			<Button size="sm" variant="ghost" onclick={load} disabled={loading}>
				<RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
			</Button>
		</div>
	</div>

	{#if error}
		<div class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive">{error}</div>
	{/if}

	<!-- 移动端卡片列表 -->
	<div class="space-y-2.5 md:hidden">
		{#if loading && items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">加载中...</Card.Content></Card.Root>
		{:else if items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">暂无文件记录</Card.Content></Card.Root>
		{:else}
			{#each items as f (f.id)}
				{@const sid = f.official_set_id ?? f.set_id}
				<Card.Root>
					<Card.Content class="space-y-2 p-3.5">
						<div class="break-all font-mono text-xs font-medium">{f.path}</div>
						<a href="/beatmapsets/{sid}" class="block truncate text-xs text-muted-foreground hover:underline">
							#{sid} {f.set_title || ''}
						</a>
						<div class="flex items-center justify-between gap-2">
							<div class="flex items-center gap-1">
								<Badge variant="outline" class="text-[10px]">{f.role}</Badge>
								<Badge variant={statusVariant(f.blob_status)} class="text-[10px]">{f.blob_status}</Badge>
							</div>
							<span class="font-mono text-xs text-muted-foreground">{formatBytes(f.size)}</span>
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
						<Table.Head>路径</Table.Head>
						<Table.Head>所属谱面集</Table.Head>
						<Table.Head>角色</Table.Head>
						<Table.Head>Blob 状态</Table.Head>
						<Table.Head class="text-right">大小</Table.Head>
					</Table.Row>
				</Table.Header>
				<Table.Body>
					{#if loading && items.length === 0}
						<Table.Row>
							<Table.Cell colspan={5} class="py-8 text-center text-sm text-muted-foreground">
								加载中...
							</Table.Cell>
						</Table.Row>
					{:else if items.length === 0}
						<Table.Row>
							<Table.Cell colspan={5} class="py-8 text-center text-sm text-muted-foreground">
								暂无文件记录
							</Table.Cell>
						</Table.Row>
					{:else}
						{#each items as f (f.id)}
							{@const sid = f.official_set_id ?? f.set_id}
							<Table.Row>
								<Table.Cell class="max-w-xs truncate font-mono text-xs" title={f.path}>
									{f.path}
								</Table.Cell>
								<Table.Cell class="max-w-xs truncate text-xs">
									<a href="/beatmapsets/{sid}" class="hover:underline">
										#{sid} {f.set_title || ''}
									</a>
								</Table.Cell>
								<Table.Cell><Badge variant="outline">{f.role}</Badge></Table.Cell>
								<Table.Cell>
									<Badge variant={statusVariant(f.blob_status)}>{f.blob_status}</Badge>
								</Table.Cell>
								<Table.Cell class="text-right font-mono text-xs">{formatBytes(f.size)}</Table.Cell>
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
