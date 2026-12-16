<script lang="ts">
	import { onMount } from 'svelte';
	import { api, formatApiError } from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, formatDateTime, formatNumber, statusVariant } from '#lib/format';
	import { auth } from '#lib/stores/auth.svelte';
	import * as Card from '#lib/components/ui/card';
	import * as Table from '#lib/components/ui/table';
	import * as Dialog from '#lib/components/ui/dialog';
	import { Button } from '#lib/components/ui/button';
	import { Input } from '#lib/components/ui/input';
	import { Label } from '#lib/components/ui/label';
	import { Badge } from '#lib/components/ui/badge';
	import { Checkbox } from '#lib/components/ui/checkbox';
	import { Search, RefreshCw, Plus, Upload, ChevronLeft, ChevronRight } from '@lucide/svelte';

	type BeatmapsetSummary = components['schemas']['BeatmapsetSummary'];
	type CatalogPagination = components['schemas']['CatalogPagination'];
	type BatchAction = components['schemas']['BatchAction'];

	let items = $state<BeatmapsetSummary[]>([]);
	let pagination = $state<CatalogPagination | null>(null);
	let loading = $state(true);
	let error = $state('');
	let feedback = $state('');

	let keyword = $state('');
	let source = $state('');
	let readyFilter = $state('');
	let disabledFilter = $state('');
	let statusFilter = $state('');
	let pageNum = $state(1);
	let pageSize = $state(20);
	let jumpPageInput = $state('');

	let selectedIds = $state<number[]>([]);
	let batchLoading = $state(false);

	let cacheDialogOpen = $state(false);
	let cacheSetId = $state('');
	let cacheLoading = $state(false);

	let uploadDialogOpen = $state(false);
	let uploadSetId = $state('');
	let uploadFiles = $state<FileList | null>(null);
	let uploadLoading = $state(false);

	function handleUploadFileChange(e: Event) {
		const input = e.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		if (!file || uploadSetId.trim() !== '') return;
		const match = file.name.match(/^(\d+)/);
		if (match) {
			uploadSetId = match[1];
		}
	}

	function routeSetId(item: BeatmapsetSummary): number {
		return item.official_set_id ?? item.id;
	}

	async function load() {
		loading = true;
		error = '';
		const query: Record<string, unknown> = { page: pageNum, page_size: pageSize };
		if (keyword.trim()) query.keyword = keyword.trim();
		if (source) query.source = source;
		if (readyFilter === 'true') query.ready = true;
		if (readyFilter === 'false') query.ready = false;
		if (disabledFilter === 'true') query.disabled = true;
		if (disabledFilter === 'false') query.disabled = false;
		if (statusFilter) query.status = statusFilter;

		const { data, error: err } = await api.GET('/api/admin/beatmapsets', {
			params: { query: query as any }
		});
		loading = false;
		if (err || !data) {
			error = formatApiError(err, '加载谱面集列表失败');
			return;
		}
		items = data.items;
		pagination = data.pagination;
		selectedIds = [];
	}

	function handleJumpPage(e: SubmitEvent) {
		e.preventDefault();
		const maxPage = Math.max(1, pagination?.total_pages ?? 1);
		const target = Number(jumpPageInput.trim());
		if (!Number.isInteger(target) || target < 1 || target > maxPage) {
			error = `请输入 1 到 ${maxPage} 之间的页码`;
			return;
		}
		pageNum = target;
		jumpPageInput = '';
		load();
	}

	async function batchHardDelete() {
		if (selectedIds.length === 0) return;
		if (!confirm(`确认永久彻底删除选中的 ${selectedIds.length} 个谱面集？此操作不可逆！`)) return;
		batchLoading = true;
		error = '';
		feedback = '';
		const results = await Promise.allSettled(
			selectedIds.map((id) =>
				api.DELETE('/api/admin/beatmapsets/{id}', {
					params: { path: { id }, query: { hard: true } }
				})
			)
		);
		batchLoading = false;
		let succeeded = 0;
		let failed = 0;
		for (const r of results) {
			if (r.status === 'fulfilled' && !r.value.error) {
				succeeded += 1;
			} else {
				failed += 1;
			}
		}
		feedback = `批量彻底删除完成：成功 ${succeeded}，失败 ${failed}`;
		await load();
	}

	function handleSearch(e: SubmitEvent) {
		e.preventDefault();
		pageNum = 1;
		load();
	}

	function toggleSelect(id: number, checked: boolean) {
		if (checked) {
			if (!selectedIds.includes(id)) selectedIds = [...selectedIds, id];
		} else {
			selectedIds = selectedIds.filter((x) => x !== id);
		}
	}

	function toggleAll(checked: boolean) {
		selectedIds = checked ? items.map((i) => routeSetId(i)) : [];
	}

	async function runBatch(action: BatchAction, updateEnabled?: boolean) {
		if (selectedIds.length === 0) return;
		batchLoading = true;
		feedback = '';
		const { data, error: err } = await api.POST('/api/admin/beatmapsets/batch', {
			body: {
				action,
				set_ids: selectedIds,
				...(updateEnabled !== undefined ? { update_enabled: updateEnabled } : {})
			}
		});
		batchLoading = false;
		if (err || !data) {
			error = formatApiError(err, '批量操作失败');
			return;
		}
		feedback = `批量操作完成：成功 ${data.succeeded}，失败 ${data.failed}`;
		await load();
	}

	async function handleCacheSubmit(e: SubmitEvent) {
		e.preventDefault();
		const id = Number(cacheSetId.trim());
		if (!Number.isInteger(id) || id <= 0) {
			error = '请输入有效的官方 Beatmapset ID';
			return;
		}
		cacheLoading = true;
		error = '';
		const { data, error: err } = await api.POST('/api/admin/beatmapsets/{id}/cache', {
			params: { path: { id } }
		});
		cacheLoading = false;
		if (err) {
			error = formatApiError(err, '提交缓存任务失败');
			return;
		}
		cacheDialogOpen = false;
		cacheSetId = '';
		feedback = `已提交缓存任务 #${data?.job_id ?? ''}`;
		await load();
	}

	async function handleUploadSubmit(e: SubmitEvent) {
		e.preventDefault();
		const setId = Number(uploadSetId.trim());
		if (!Number.isInteger(setId) || setId <= 0) {
			error = '请输入有效的 Beatmapset ID';
			return;
		}
		const file = uploadFiles?.[0];
		if (!file) {
			error = '请选择一个 .osz 文件';
			return;
		}
		uploadLoading = true;
		error = '';
		try {
			const res = await fetch(`/api/admin/uploads?set_id=${encodeURIComponent(setId)}`, {
				method: 'POST',
				headers: {
					Authorization: `Bearer ${auth.token}`,
					'Content-Type': 'application/octet-stream'
				},
				body: file
			});
			const body = await res.json().catch(() => ({}));
			if (!res.ok) {
				error = formatApiError(body, `上传失败 (${res.status})`);
			} else {
				uploadDialogOpen = false;
				uploadSetId = '';
				uploadFiles = null;
				feedback = `上传成功，导入任务 #${body.job_id ?? ''}，谱面集 #${body.set_id ?? setId}`;
				await load();
			}
		} catch (e) {
			error = e instanceof Error ? e.message : '上传请求失败';
		} finally {
			uploadLoading = false;
		}
	}

	onMount(load);
</script>

<div class="space-y-4">
	<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
		<form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
			<div class="relative w-full sm:w-56">
				<Search class="pointer-events-none absolute top-2.5 left-2.5 size-4 text-muted-foreground" />
				<Input placeholder="搜索标题 / 艺术家 / 作者..." class="pl-8" bind:value={keyword} />
			</div>
			<select
				class="h-9 rounded-md border bg-background px-2.5 text-sm"
				bind:value={source}
				onchange={() => {
					pageNum = 1;
					load();
				}}
			>
				<option value="">全部来源</option>
				<option value="official">官方</option>
				<option value="upload">上传</option>
			</select>
			<select
				class="h-9 rounded-md border bg-background px-2.5 text-sm"
				bind:value={readyFilter}
				onchange={() => {
					pageNum = 1;
					load();
				}}
			>
				<option value="">全部就绪状态</option>
				<option value="true">就绪</option>
				<option value="false">未就绪</option>
			</select>
			<select
				class="h-9 rounded-md border bg-background px-2.5 text-sm"
				bind:value={statusFilter}
				onchange={() => {
					pageNum = 1;
					load();
				}}
			>
				<option value="">全部谱面状态</option>
				<option value="ranked">Ranked</option>
				<option value="approved">Approved</option>
				<option value="qualified">Qualified</option>
				<option value="loved">Loved</option>
				<option value="pending">Pending</option>
				<option value="wip">WIP</option>
				<option value="graveyard">Graveyard</option>
			</select>
			<select
				class="h-9 rounded-md border bg-background px-2.5 text-sm"
				bind:value={disabledFilter}
				onchange={() => {
					pageNum = 1;
					load();
				}}
			>
				<option value="">全部启用状态</option>
				<option value="false">正常</option>
				<option value="true">已禁用</option>
			</select>
			<Button type="submit" size="sm" variant="secondary">查询</Button>
		</form>

		<div class="flex flex-wrap items-center gap-2">
			<Button size="sm" variant="outline" onclick={() => (cacheDialogOpen = true)} class="gap-1.5">
				<Plus class="size-3.5" />
				主动缓存
			</Button>
			<Button size="sm" variant="outline" onclick={() => (uploadDialogOpen = true)} class="gap-1.5">
				<Upload class="size-3.5" />
				上传 .osz
			</Button>
			<Button size="sm" variant="ghost" onclick={load} disabled={loading}>
				<RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
			</Button>
		</div>
	</div>

	{#if feedback}
		<div class="rounded-md border bg-muted/50 px-3 py-2 text-sm">{feedback}</div>
	{/if}
	{#if error}
		<div class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive">{error}</div>
	{/if}

	{#if selectedIds.length > 0}
		<div class="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 px-3 py-2 text-sm">
			<span class="font-medium">已选 {selectedIds.length} 项</span>
			<Button size="sm" variant="outline" disabled={batchLoading} onclick={() => runBatch('cache')}>
				批量缓存
			</Button>
			<Button size="sm" variant="outline" disabled={batchLoading} onclick={() => runBatch('restore')}>
				批量恢复
			</Button>
			<Button size="sm" variant="outline" disabled={batchLoading} onclick={() => runBatch('disable')}>
				批量禁用
			</Button>
			<Button size="sm" variant="destructive" disabled={batchLoading} onclick={batchHardDelete}>
				批量彻底删除
			</Button>
		</div>
	{/if}

	<!-- 移动端卡片列表 -->
	<div class="space-y-2.5 md:hidden">
		{#if loading && items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">加载中...</Card.Content></Card.Root>
		{:else if items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">暂无谱面集数据</Card.Content></Card.Root>
		{:else}
			{#each items as item (item.id)}
				{@const sid = routeSetId(item)}
				<Card.Root>
					<Card.Content class="space-y-2.5 p-3.5">
						<div class="flex items-start justify-between gap-2">
							<div class="flex min-w-0 items-start gap-2.5">
								<Checkbox
									class="mt-0.5"
									checked={selectedIds.includes(sid)}
									onCheckedChange={(v) => toggleSelect(sid, Boolean(v))}
								/>
								<div class="min-w-0">
									<a href="/beatmapsets/{sid}" class="block truncate text-sm font-medium hover:underline">
										{item.title || '(无标题)'}
									</a>
									<div class="truncate text-xs text-muted-foreground">
										{item.artist || '-'} · {item.creator || '-'}
									</div>
								</div>
							</div>
							<a href="/beatmapsets/{sid}" class="shrink-0 font-mono text-xs text-muted-foreground hover:underline">
								#{sid}
							</a>
						</div>
						<div class="flex flex-wrap items-center gap-1">
							<Badge variant="outline" class="text-[10px]">{item.source}</Badge>
							{#if item.disabled}
								<Badge variant="destructive" class="text-[10px]">已禁用</Badge>
							{:else if item.ready}
								<Badge variant="default" class="text-[10px]">就绪</Badge>
								{#if item.incomplete}<Badge variant="outline" class="text-[10px]">不完整</Badge>{/if}
								{#if item.checksum_failed}<Badge variant="outline" class="text-[10px]">校验未通过</Badge>{/if}
							{:else}
								<Badge variant="secondary" class="text-[10px]">未就绪</Badge>
							{/if}
							{#if item.status}
								<Badge variant={statusVariant(item.status)} class="text-[10px]">{item.status}</Badge>
							{/if}
						</div>
						<div class="flex items-center justify-between text-xs text-muted-foreground">
							<span>{item.stats.beatmap_count} 谱面 · {item.stats.file_count} 文件</span>
							<span class="font-mono">{formatBytes(item.stats.total_size)}</span>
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
						<Table.Head class="w-10">
							<Checkbox
								checked={items.length > 0 && selectedIds.length === items.length}
								onCheckedChange={(v) => toggleAll(Boolean(v))}
							/>
						</Table.Head>
						<Table.Head>Set ID</Table.Head>
						<Table.Head>谱面集</Table.Head>
						<Table.Head>来源 / 状态</Table.Head>
						<Table.Head class="text-right">谱面 / 文件</Table.Head>
						<Table.Head class="text-right">占用空间</Table.Head>
						<Table.Head>更新时间</Table.Head>
					</Table.Row>
				</Table.Header>
				<Table.Body>
					{#if loading && items.length === 0}
						<Table.Row>
							<Table.Cell colspan={7} class="py-8 text-center text-sm text-muted-foreground">
								加载中...
							</Table.Cell>
						</Table.Row>
					{:else if items.length === 0}
						<Table.Row>
							<Table.Cell colspan={7} class="py-8 text-center text-sm text-muted-foreground">
								暂无谱面集数据
							</Table.Cell>
						</Table.Row>
					{:else}
						{#each items as item (item.id)}
							{@const sid = routeSetId(item)}
							<Table.Row>
								<Table.Cell>
									<Checkbox
										checked={selectedIds.includes(sid)}
										onCheckedChange={(v) => toggleSelect(sid, Boolean(v))}
									/>
								</Table.Cell>
								<Table.Cell class="font-mono text-xs">
									<a href="/beatmapsets/{sid}" class="underline-offset-4 hover:underline">
										#{sid}
									</a>
								</Table.Cell>
								<Table.Cell class="max-w-xs">
									<a href="/beatmapsets/{sid}" class="block font-medium hover:underline">
										<div class="truncate">{item.title || '(无标题)'}</div>
									</a>
									<div class="truncate text-xs text-muted-foreground">
										{item.artist || '-'} · {item.creator || '-'}
									</div>
								</Table.Cell>
								<Table.Cell>
									<div class="flex flex-wrap gap-1">
										<Badge variant="outline">{item.source}</Badge>
										{#if item.disabled}
											<Badge variant="destructive">已禁用</Badge>
										{:else if item.ready}
											<Badge variant="default">就绪</Badge>
											{#if item.incomplete}<Badge variant="outline">不完整</Badge>{/if}
											{#if item.checksum_failed}<Badge variant="outline">校验未通过</Badge>{/if}
										{:else}
											<Badge variant="secondary">未就绪</Badge>
										{/if}
										{#if item.status}
											<Badge variant={statusVariant(item.status)}>{item.status}</Badge>
										{/if}
									</div>
								</Table.Cell>
								<Table.Cell class="text-right text-xs">
									{item.stats.beatmap_count} 谱面 / {item.stats.file_count} 文件
								</Table.Cell>
								<Table.Cell class="text-right font-mono text-xs">
									{formatBytes(item.stats.total_size)}
								</Table.Cell>
								<Table.Cell class="text-xs text-muted-foreground">
									{formatDateTime(item.updated_at)}
								</Table.Cell>
							</Table.Row>
						{/each}
					{/if}
				</Table.Body>
			</Table.Root>
		</div>
	</Card.Root>

	{#if pagination}
		<div class="flex flex-col gap-3 text-sm text-muted-foreground sm:flex-row sm:items-center sm:justify-between">
			<div class="flex flex-wrap items-center gap-2">
				<span>共 {formatNumber(pagination.total)} 条 · 第 {pagination.page} / {Math.max(1, pagination.total_pages)} 页</span>
				<select
					class="h-8 rounded-md border bg-background px-2 text-xs text-foreground"
					bind:value={pageSize}
					onchange={() => {
						pageNum = 1;
						load();
					}}
				>
					<option value={10}>10 条/页</option>
					<option value={20}>20 条/页</option>
					<option value={50}>50 条/页</option>
					<option value={100}>100 条/页</option>
				</select>
			</div>

			<div class="flex flex-wrap items-center gap-2">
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
				<form onsubmit={handleJumpPage} class="flex items-center gap-1.5">
					<Input
						type="number"
						min={1}
						max={Math.max(1, pagination.total_pages)}
						placeholder="页码"
						class="h-8 w-16 px-2 text-xs"
						bind:value={jumpPageInput}
					/>
					<Button type="submit" size="sm" variant="secondary" class="h-8 px-2.5 text-xs" disabled={loading}>
						跳转
					</Button>
				</form>
			</div>
		</div>
	{/if}
</div>

<Dialog.Root bind:open={cacheDialogOpen}>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>主动缓存谱面集</Dialog.Title>
			<Dialog.Description>输入官方 osu! Beatmapset ID 以提交下载缓存任务</Dialog.Description>
		</Dialog.Header>
		<form onsubmit={handleCacheSubmit} class="space-y-4">
			<div class="space-y-2">
				<Label for="cache-set-id">Beatmapset ID</Label>
				<Input id="cache-set-id" type="number" placeholder="例如 123456" bind:value={cacheSetId} />
			</div>
			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={() => (cacheDialogOpen = false)}>取消</Button>
				<Button type="submit" disabled={cacheLoading}>{cacheLoading ? '提交中...' : '提交'}</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>

<Dialog.Root bind:open={uploadDialogOpen}>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>上传 .osz 谱面集</Dialog.Title>
			<Dialog.Description>选择本地 .osz 压缩包并提交后台导入任务</Dialog.Description>
		</Dialog.Header>
		<form onsubmit={handleUploadSubmit} class="space-y-4">
			<div class="space-y-2">
				<Label for="osz-file">.osz 文件</Label>
				<Input id="osz-file" type="file" accept=".osz" bind:files={uploadFiles} onchange={handleUploadFileChange} />
			</div>
			<div class="space-y-2">
				<Label for="upload-set-id">Beatmapset ID</Label>
				<Input
					id="upload-set-id"
					type="number"
					placeholder="选择文件后自动提取，也可手动填写"
					bind:value={uploadSetId}
				/>
			</div>
			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={() => (uploadDialogOpen = false)}>取消</Button>
				<Button type="submit" disabled={uploadLoading}>{uploadLoading ? '上传中...' : '开始上传'}</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
