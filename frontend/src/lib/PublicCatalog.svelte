<script lang="ts">
	import { snapshot } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import { tick, untrack } from 'svelte';
	import { BeatmapPlayerDialog } from '#lib/beatmap-player';
	import {
		MODE_LABELS,
		formatMode,
		isPreviewModeSupported,
		parsePositiveU32,
		publicAudioUrl,
		publicBeatmapDownloadUrl,
		publicOsuUrl,
		publicSetDownloadUrl,
		publicThumbnailUrl
	} from '#lib/publicBeatmap';
	import { globalAudio } from '#lib/stores/globalAudio.svelte';
	import type { components } from '#lib/api/schema';
	import { Download, Eye, Music, Pause, Play } from '@lucide/svelte';

	type BeatmapsetInfo = components['schemas']['BeatmapsetInfo'];
	type Card = Pick<BeatmapsetInfo, 'title' | 'artist' | 'creator'> & {
		sid: number;
		bid: number;
		mode: number;
		difficulty: string;
		difficulty_count: number;
		has_background: boolean;
		has_video: boolean;
	};
	interface SearchResponse {
		items: Card[];
		has_more: boolean;
	}

	const params = $derived(page.url.searchParams);
	const bid = $derived(params.get('bid'));
	const video = $derived(params.get('video') !== 'false');
	const current = $derived(Math.max(1, Number(params.get('page') ?? 1) || 1));

	let items = $state<Card[]>([]);
	let more = $state(false);
	let message = $state('');
	let missing = $state(false);
	let failedThumbBids = $state<Record<number, boolean>>({});
	let cardVideo = $state<Record<number, boolean>>({});
	let playerOpen = $state(false);
	let previewCard = $state<Card | null>(null);

	function isCardVideoEnabled(sid: number): boolean {
		return cardVideo[sid] ?? video;
	}

	function setCardVideo(sid: number, checked: boolean) {
		cardVideo = { ...cardVideo, [sid]: checked };
	}

	function link(changes: Record<string, string>) {
		const next = new URLSearchParams(params.toString());
		for (const [key, value] of Object.entries(changes)) {
			if (value) next.set(key, value);
			else next.delete(key);
		}
		return `/beatmapsets?${next}`;
	}

	function detailHref(item: Card): string {
		const next = new URLSearchParams();
		next.set('bid', String(item.bid));
		if (!isCardVideoEnabled(item.sid)) next.set('video', 'false');
		return `/beatmapsets/${item.sid}?${next}`;
	}

	function toggleCardAudio(item: Card) {
		globalAudio.toggle(publicAudioUrl(item.bid), {
			bid: item.bid,
			artist: item.artist,
			sid: item.sid,
			title: item.title,
			subtitle: `${item.artist} · [${item.difficulty}]`
		});
	}

	function openCardPreview(item: Card) {
		if (!isPreviewModeSupported(item.mode)) return;
		previewCard = item;
		playerOpen = true;
	}

	const endpoint = $derived.by(() => {
		const query = new URLSearchParams();
		for (const key of bid !== null ? ['bid'] : ['q', 'mode', 'page']) {
			const value = params.get(key);
			if (value !== null) query.set(key, value);
		}
		return `/api/beatmapsets?${query}`;
	});

	let loadedUrl = $state('');
	const traversing = $derived(navigating.type === 'popstate');
	snapshot({
		capture: () => $state.snapshot({ loadedUrl, items, more, message, missing, cardVideo, failedThumbBids, y: window.scrollY }),
		restore: (saved) => {
			({ loadedUrl, items, more, message, missing, cardVideo, failedThumbBids } = saved);
			void tick().then(() => window.scrollTo(0, saved.y));
		}
	});

	async function load(url: string, signal: AbortSignal) {
		loadedUrl = '';
		message = '正在查询...';
		missing = false;
		more = false;
		items = [];
		failedThumbBids = {};
		try {
			const response = await fetch(url, { signal, credentials: 'omit' });
			if (signal.aborted) return;
			if (!response.ok) {
				if (response.status === 429) message = '请求过于频繁，请稍后重试';
				else if (response.status === 404) message = '本地未缓存或暂不可用';
				else if (response.status === 400) message = 'ID 或搜索参数无效';
				else message = '服务暂不可用';
				return;
			}
			const data = (await response.json()) as SearchResponse;
			if (signal.aborted) return;
			message = '';
			loadedUrl = url;
			items = data.items;
			more = data.has_more;
			if (!data.items.length) {
				missing = bid !== null;
				message = missing ? '该 BID 本地未缓存或暂不可用' : '没有匹配的本地谱面集';
			}
		} catch {
			if (!signal.aborted) message = '查询失败，请检查网络后重试';
		}
	}

	$effect(() => {
		if (traversing || endpoint === untrack(() => loadedUrl)) return;
		const controller = new AbortController();
		if (bid !== null && parsePositiveU32(bid) === null) {
			loadedUrl = '';
			message = 'ID 无效';
			missing = false;
			items = [];
			more = false;
		} else {
			void load(endpoint, controller.signal);
		}
		return () => controller.abort();
	});
</script>

<svelte:head><title>本地谱面搜索 - osu! 谱面站</title></svelte:head>

{#if bid === null}
	<div class="mb-5 flex flex-wrap items-center justify-between gap-3">
		<h1 class="text-xl font-semibold">{params.get('q') ? '搜索结果' : '本地更新'}</h1>
		<div class="flex flex-wrap gap-1.5 text-sm">
			{#each ['全部', ...MODE_LABELS] as mode, index}
				{@const value = index ? String(index - 1) : ''}
				{@const active = (params.get('mode') ?? '') === value}
				<a
					class="rounded-xl border px-3 py-1.5 transition-colors {active
						? 'border-pink-400/60 bg-pink-500/20 font-medium text-pink-200'
						: 'border-white/10 bg-[#232229] text-zinc-300 hover:border-pink-400/40 hover:text-zinc-100'}"
					href={link({ mode: value, page: '' })}>{mode}</a
				>
			{/each}
		</div>
	</div>
{/if}

{#if message}
	<div class="space-y-2 rounded-2xl border border-white/10 bg-[#27262e] p-6">
		<p role="status" class="text-sm text-zinc-200">{message}</p>
		{#if missing && bid !== null}
			<a
				class="inline-block text-sm text-pink-300 hover:underline"
				href="/beatmapsets/{bid}{video ? '' : '?video=false'}"
			>
				改按 SID 查询
			</a>
		{/if}
	</div>
{:else}
	<div class="grid gap-5 sm:grid-cols-2 lg:grid-cols-3">
		{#each items as item (item.sid)}
			{@const audioUrl = publicAudioUrl(item.bid)}
			{@const isPlaying = globalAudio.isCurrent(audioUrl) && globalAudio.playing}
			{@const canPreview = isPreviewModeSupported(item.mode)}
			{@const includeVideo = item.has_video && isCardVideoEnabled(item.sid)}
			<article
				class="flex flex-col overflow-hidden rounded-2xl border border-white/10 bg-[#27262e] transition-colors hover:border-white/20"
			>
				<div class="relative grid aspect-video place-items-center overflow-hidden bg-[#34323d] text-zinc-500">
					<a href={detailHref(item)} class="absolute inset-0 grid place-items-center" aria-label={`查看 ${item.title} 详情`}>
						<Music size={36} />
						{#if item.has_background && !failedThumbBids[item.bid]}
							{#key item.bid}
								<img
									src={publicThumbnailUrl(item.bid, 'card')}
									loading="lazy"
									alt=""
									class="absolute inset-0 h-full w-full object-cover"
									onerror={() => {
										failedThumbBids = { ...failedThumbBids, [item.bid]: true };
									}}
								/>
							{/key}
						{/if}
					</a>

					<div class="pointer-events-none absolute top-3 left-3 flex gap-2 text-xs font-medium text-zinc-100">
						<span class="rounded-md border border-white/15 bg-black/60 px-2 py-0.5 font-mono backdrop-blur-sm">SID {item.sid}</span>
						<span class="rounded-md border border-white/15 bg-black/60 px-2 py-0.5 backdrop-blur-sm">谱面 {item.difficulty_count}</span>
					</div>

					<button
						type="button"
						onclick={() => toggleCardAudio(item)}
						title={isPlaying ? '暂停播放' : '播放音频'}
						aria-label={isPlaying ? `暂停播放 ${item.title}` : `播放 ${item.title}`}
						class="absolute right-3 bottom-3 z-10 inline-flex size-10 cursor-pointer items-center justify-center rounded-full border shadow-lg backdrop-blur-sm transition-colors {isPlaying
							? 'border-pink-300 bg-pink-400 text-[#27101e] hover:bg-pink-300'
							: 'border-white/20 bg-[#19181d]/80 text-zinc-100 hover:border-pink-400/70 hover:bg-pink-400 hover:text-[#27101e]'}"
					>
						{#if isPlaying}
							<Pause class="size-4" />
						{:else}
							<Play class="size-4 translate-x-px" />
						{/if}
					</button>
				</div>

				<div class="flex flex-1 flex-col justify-between gap-3 p-5">
					<div class="min-w-0 space-y-1.5">
						<a
							href={detailHref(item)}
							class="block truncate text-lg font-semibold text-zinc-100 transition-colors hover:text-pink-300"
							title={item.title}
						>
							{item.title}
						</a>
						<p class="truncate text-sm text-zinc-200" title={item.artist}>{item.artist}</p>
						<p class="truncate text-xs text-zinc-400" title={`${item.creator} / ${formatMode(item.mode)} / ${item.difficulty}`}>
							{item.creator} / {formatMode(item.mode)} / {item.difficulty}
						</p>
					</div>

					<div class="flex flex-wrap items-center gap-2 pt-1 text-sm">
						<a
							class="primary flex-1 text-sm sm:flex-none"
							download
							href={bid
								? publicBeatmapDownloadUrl(item.bid, includeVideo)
								: publicSetDownloadUrl(item.sid, includeVideo)}
						>
							<Download size={16} />
							<span>下载</span>
						</a>

						{#if canPreview}
							<button
								type="button"
								onclick={() => openCardPreview(item)}
								title="在线预览"
								class="inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-xl border border-white/15 bg-[#292830] px-3 py-2.5 text-xs font-medium text-zinc-200 transition-colors hover:border-pink-400/50 hover:text-pink-200"
							>
								<Eye class="size-3.5" />
								<span>预览</span>
							</button>
						{/if}

						{#if item.has_video}
							<label
								class="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-1.5 py-1 text-xs text-zinc-300 select-none hover:text-zinc-100"
							>
								<input
									type="checkbox"
									checked={includeVideo}
									onchange={(e) => setCardVideo(item.sid, (e.currentTarget as HTMLInputElement).checked)}
									class="accent-pink-400"
								/>
								<span>包含视频</span>
							</label>
						{/if}

						<a
							class="ml-auto rounded-lg px-2 py-1.5 text-xs font-medium text-zinc-300 transition-colors hover:text-pink-300"
							href={detailHref(item)}
						>
							查看详情
						</a>
					</div>
				</div>
			</article>
		{/each}
	</div>
{/if}

{#if !bid && (current > 1 || more)}
	<nav class="mt-8 flex justify-center gap-4 text-sm">
		{#if current > 1}
			<a
				href={link({ page: String(current - 1) })}
				class="rounded-xl border border-white/10 bg-[#232229] px-4 py-2 text-pink-300 transition-colors hover:border-pink-400/50"
			>
				上一页
			</a>
		{/if}
		{#if more}
			<a
				href={link({ page: String(current + 1) })}
				class="rounded-xl border border-white/10 bg-[#232229] px-4 py-2 text-pink-300 transition-colors hover:border-pink-400/50"
			>
				下一页
			</a>
		{/if}
	</nav>
{/if}

<BeatmapPlayerDialog
	bid={previewCard?.bid}
	artist={previewCard?.artist}
	bind:open={playerOpen}
	title={previewCard ? `${previewCard.title} [${previewCard.difficulty}]` : '谱面预览'}
	description={previewCard
		? `${previewCard.artist} · 谱师: ${previewCard.creator} · ${formatMode(previewCard.mode)} · BID #${previewCard.bid}`
		: undefined}
	osuUrl={previewCard ? publicOsuUrl(previewCard.bid) : undefined}
	audioUrl={previewCard ? publicAudioUrl(previewCard.bid) : undefined}
/>
