<script lang="ts">
	import { onMount } from 'svelte';
	import {
		api,
		formatApiError,
		beatmapBackgroundUrl,
		beatmapAudioUrl,
		beatmapOsuUrl,
		beatmapFileUrl
	} from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, formatNumber, statusVariant } from '#lib/format';
	import * as Card from '#lib/components/ui/card';
	import * as Table from '#lib/components/ui/table';
	import * as Dialog from '#lib/components/ui/dialog';
	import * as Tabs from '#lib/components/ui/tabs';
	import { Button } from '#lib/components/ui/button';
	import { Input } from '#lib/components/ui/input';
	import { Badge } from '#lib/components/ui/badge';
	import {
		Search,
		RefreshCw,
		Eye,
		Download,
		ChevronLeft,
		ChevronRight,
		Image,
		Music,
		Film,
		FileText,
		File
	} from '@lucide/svelte';

	type BeatmapListView = components['schemas']['BeatmapListView'];
	type FileListView = components['schemas']['FileListView'];
	type CatalogPagination = components['schemas']['CatalogPagination'];

	let items = $state<BeatmapListView[]>([]);
	let pagination = $state<CatalogPagination | null>(null);
	let loading = $state(true);
	let error = $state('');

	let q = $state('');
	let mode = $state('');
	let pageNum = $state(1);
	const pageSize = 20;

	// 谱面预览 + 所属谱面集文件卡片弹窗
	let previewOpen = $state(false);
	let current = $state<BeatmapListView | null>(null);
	let osuText = $state('');
	let osuLoading = $state(false);
	let osuError = $state('');
	let setFiles = $state<FileListView[]>([]);
	let setFilesLoading = $state(false);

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

	async function openPreview(bm: BeatmapListView) {
		current = bm;
		previewOpen = true;
		osuText = '';
		osuError = '';
		osuLoading = true;
		setFiles = [];
		setFilesLoading = true;

		// 并行加载 .osu 文本与所属谱面集全部文件
		const osuPromise = fetch(beatmapOsuUrl(bm.beatmap_id))
			.then(async (res) => {
				if (!res.ok) throw new Error(`HTTP ${res.status}`);
				osuText = await res.text();
			})
			.catch((e) => {
				osuError = e instanceof Error ? e.message : '加载 .osu 失败';
			})
			.finally(() => {
				osuLoading = false;
			});

		const filesPromise = api
			.GET('/api/admin/beatmapsets/{id}/files', {
				params: { path: { id: bm.set_id }, query: { page: 1, page_size: 500 } }
			})
			.then(({ data }) => {
				setFiles = data?.items ?? [];
			})
			.finally(() => {
				setFilesLoading = false;
			});

		await Promise.all([osuPromise, filesPromise]);
	}

	function fileIcon(role: string) {
		const r = role.toLowerCase();
		if (r.includes('image') || r.includes('bg') || r.includes('background')) return Image;
		if (r.includes('audio')) return Music;
		if (r.includes('video')) return Film;
		if (r.includes('osu') || r.includes('storyboard')) return FileText;
		return File;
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
				<option value="osu">osu!</option>
				<option value="taiko">taiko</option>
				<option value="fruits">catch</option>
				<option value="mania">mania</option>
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

	<Card.Root>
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
							<Table.Row>
								<Table.Cell class="font-mono text-xs">{bm.beatmap_id}</Table.Cell>
								<Table.Cell class="max-w-xs">
									<div class="truncate font-medium">{bm.difficulty}</div>
									<a
										href="/beatmapsets/{bm.set_id}"
										class="block truncate text-xs text-muted-foreground hover:underline"
									>
										#{bm.set_id} {bm.set_title || ''}
									</a>
								</Table.Cell>
								<Table.Cell><Badge variant="outline">{bm.mode}</Badge></Table.Cell>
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
		<div class="flex items-center justify-between text-sm text-muted-foreground">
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

<!-- 谱面预览与文件卡片弹窗 -->
<Dialog.Root bind:open={previewOpen}>
	<Dialog.Content class="max-h-[90vh] overflow-y-auto sm:max-w-4xl">
		{#if current}
			<Dialog.Header>
				<Dialog.Title>{current.difficulty} (#{current.beatmap_id})</Dialog.Title>
				<Dialog.Description>
					所属谱面集 #{current.set_id} {current.set_title || ''}
				</Dialog.Description>
			</Dialog.Header>

			<Tabs.Root value="preview" class="mt-2">
				<Tabs.List>
					<Tabs.Trigger value="preview">媒体与 .osu 预览</Tabs.Trigger>
					<Tabs.Trigger value="files">谱面集全部文件 ({setFiles.length})</Tabs.Trigger>
				</Tabs.List>

				<Tabs.Content value="preview" class="mt-4 space-y-4">
					{#if current.background_path}
						<div class="space-y-1.5">
							<div class="text-xs font-medium text-muted-foreground">背景图 ({current.background_path})</div>
							<img
								src={beatmapBackgroundUrl(current.beatmap_id)}
								alt={current.difficulty}
								class="max-h-64 w-full rounded-md border object-cover"
							/>
						</div>
					{/if}

					{#if current.audio_path}
						<div class="space-y-1.5">
							<div class="text-xs font-medium text-muted-foreground">音频 ({current.audio_path})</div>
							<audio controls class="w-full" src={beatmapAudioUrl(current.beatmap_id)}></audio>
						</div>
					{/if}

					<div class="space-y-1.5">
						<div class="flex items-center justify-between text-xs font-medium text-muted-foreground">
							<span>.osu 文本内容</span>
							<a
								href={beatmapOsuUrl(current.beatmap_id)}
								target="_blank"
								rel="noreferrer"
								class="hover:underline"
							>
								下载 .osu
							</a>
						</div>
						{#if osuLoading}
							<div class="rounded-md border p-4 text-xs text-muted-foreground">加载中...</div>
						{:else if osuError}
							<div class="rounded-md border border-destructive p-4 text-xs text-destructive">{osuError}</div>
						{:else}
							<pre class="max-h-72 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed">{osuText}</pre>
						{/if}
					</div>
				</Tabs.Content>

				<Tabs.Content value="files" class="mt-4">
					{#if setFilesLoading}
						<div class="py-8 text-center text-sm text-muted-foreground">加载文件列表中...</div>
					{:else if setFiles.length === 0}
						<div class="py-8 text-center text-sm text-muted-foreground">暂无文件</div>
					{:else}
						<div class="grid gap-3 sm:grid-cols-2">
							{#each setFiles as f (f.id)}
								{@const Icon = fileIcon(f.role)}
								<Card.Root class="flex flex-col justify-between">
									<Card.Header class="p-3 pb-2">
										<div class="flex items-start justify-between gap-2">
											<div class="flex min-w-0 items-center gap-2">
												<Icon class="size-4 shrink-0 text-muted-foreground" />
												<span class="truncate text-sm font-medium" title={f.path}>{f.path}</span>
											</div>
											<Badge variant={statusVariant(f.blob_status)} class="shrink-0 text-[10px]">
												{f.role}
											</Badge>
										</div>
									</Card.Header>
									<Card.Content class="flex items-center justify-between p-3 pt-0 text-xs text-muted-foreground">
										<span class="font-mono">{formatBytes(f.size)}</span>
										<Button
											size="sm"
											variant="outline"
											href={beatmapFileUrl(current.beatmap_id, f.path)}
											target="_blank"
											rel="noreferrer"
											class="h-7 gap-1 px-2 text-xs"
										>
											<Download class="size-3" />
											下载
										</Button>
									</Card.Content>
								</Card.Root>
							{/each}
						</div>
					{/if}
				</Tabs.Content>
			</Tabs.Root>
		{/if}
	</Dialog.Content>
</Dialog.Root>
