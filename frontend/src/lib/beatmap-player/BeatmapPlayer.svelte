<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { BeatmapPlayerController } from './player.svelte';
	import { formatMs } from './utils/time';
	import type { PreviewBackend } from './types';

	export interface BeatmapPlayerProps {
		/** `.osu` 文件链接 */
		osuUrl?: string;
		/** 本地 `.osu` File 对象 */
		osuFile?: File | null;
		/** `.osu` 原始字节 */
		osuBytes?: Uint8Array | null;
		/** 音频资源链接（可选） */
		audioUrl?: string;
		/** 本地音频 File 对象（可选） */
		audioFile?: File | null;
		/** 渲染后端，默认 'auto'（优先 WebGPU，失败自动回退 WebGL2） */
		backend?: PreviewBackend;
		/** 转谱模式（standard / taiko / catch / mania） */
		convert?: string;
		/** 初始 Mod 列表 */
		mods?: string[];
		/** 是否显示光标 */
		showCursor?: boolean;
		/** 是否显示接盘 */
		showCatcher?: boolean;
		/** 是否显示 Mod 面板 */
		showMods?: boolean;
		/** 是否显示谱面元信息 */
		showInfo?: boolean;
		/** 是否启用键盘快捷键（Space / ArrowLeft / ArrowRight） */
		keyboardShortcuts?: boolean;
		/** 外层容器自定义 class */
		class?: string;
	}

	let {
		osuUrl,
		osuFile = null,
		osuBytes = null,
		audioUrl,
		audioFile = null,
		backend = 'auto',
		convert,
		mods,
		showCursor = true,
		showCatcher = true,
		showMods = true,
		showInfo = true,
		keyboardShortcuts = true,
		class: className = ''
	}: BeatmapPlayerProps = $props();

	const player = new BeatmapPlayerController();

	let canvasEl = $state<HTMLCanvasElement | null>(null);
	let canvasKey = $state(0);
	let jumpMsInput = $state('');
	let draftMods = $state<string[]>([]);
	let daParamInput = $state('');
	let modError = $state<string | null>(null);

	let managedAudioObjectUrl: string | null = null;
	let loadTriggerSeq = 0;
	let selectedConvert = $state('');

	const SPEED_MIN = 0.1;
	const SPEED_MAX = 2;
	const SPEED_STEP = 0.05;
	const SPEED_SNAP_POINTS = [0.75, 1, 1.5];
	const SPEED_SNAP_THRESHOLD = 0.04;

	function speedToPercent(speed: number): number {
		return ((speed - SPEED_MIN) / (SPEED_MAX - SPEED_MIN)) * 100;
	}

	function handleSpeedInput(e: Event) {
		const raw = Number((e.currentTarget as HTMLInputElement).value);
		if (!Number.isFinite(raw)) return;
		const snapped = SPEED_SNAP_POINTS.find((p) => Math.abs(raw - p) <= SPEED_SNAP_THRESHOLD);
		const value =
			snapped ??
			Math.min(SPEED_MAX, Math.max(SPEED_MIN, Math.round(raw / SPEED_STEP) * SPEED_STEP));
		player.setUserSpeed(Number(value.toFixed(2)));
	}

	$effect(() => {
		selectedConvert = convert ?? '';
	});

	function revokeManagedAudioUrl() {
		if (managedAudioObjectUrl) {
			URL.revokeObjectURL(managedAudioObjectUrl);
			managedAudioObjectUrl = null;
		}
	}

	async function resetCanvas(): Promise<HTMLCanvasElement | null> {
		canvasKey += 1;
		await tick();
		player.attachCanvas(canvasEl, resetCanvas);
		return canvasEl;
	}

	$effect(() => {
		player.attachCanvas(canvasEl, resetCanvas);
	});

	// 响应外部资源与配置变化，自动加载谱面
	$effect(() => {
		const nextOsuUrl = osuUrl;
		const nextOsuFile = osuFile;
		const nextOsuBytes = osuBytes;
		const nextAudioUrl = audioUrl;
		const nextAudioFile = audioFile;
		const nextBackend = backend;
		const nextConvert = selectedConvert;
		const nextMods = mods ? [...mods] : [];
		const nextShowCursor = showCursor;
		const nextShowCatcher = showCatcher;

		const hasOsuSource = Boolean(nextOsuUrl || nextOsuFile || nextOsuBytes);
		if (!hasOsuSource) {
			return;
		}

		const seq = ++loadTriggerSeq;
		untrack(() => {
			void (async () => {
				try {
					let resolvedOsuBytes: Uint8Array | undefined = nextOsuBytes ?? undefined;
					if (!resolvedOsuBytes && nextOsuFile) {
						resolvedOsuBytes = new Uint8Array(await nextOsuFile.arrayBuffer());
					}
					if (seq !== loadTriggerSeq) return;

					revokeManagedAudioUrl();
					let resolvedAudioUrl = nextAudioUrl;
					if (!resolvedAudioUrl && nextAudioFile) {
						managedAudioObjectUrl = URL.createObjectURL(nextAudioFile);
						resolvedAudioUrl = managedAudioObjectUrl;
					}

					modError = null;
					await resetCanvas();
					if (seq !== loadTriggerSeq) return;

					await player.load({
						osuUrl: resolvedOsuBytes ? undefined : nextOsuUrl,
						osuBytes: resolvedOsuBytes,
						audioUrl: resolvedAudioUrl,
						backend: nextBackend,
						convert: nextConvert || undefined,
						mods: nextMods,
						showCursor: nextShowCursor,
						showCatcher: nextShowCatcher
					});
					if (seq === loadTriggerSeq) {
						draftMods = [...player.activeMods];
						daParamInput = '';
					}
				} catch (err) {
					if (seq === loadTriggerSeq) {
						player.error = err instanceof Error ? err.message : String(err);
						player.status = 'error';
					}
				}
			})();
		});
	});

	onDestroy(() => {
		loadTriggerSeq++;
		revokeManagedAudioUrl();
		player.destroy();
	});

	function handleTimelineInput(e: Event) {
		const value = Number((e.currentTarget as HTMLInputElement).value);
		if (player.isScrubbing) {
			player.updateScrub(value);
		} else {
			player.seekToRelativeMs(value);
		}
	}

	function handleTimelinePointerDown() {
		player.beginScrub();
	}

	function handleTimelinePointerUp(e: Event) {
		const value = Number((e.currentTarget as HTMLInputElement).value);
		player.endScrub(value);
	}

	function handleJumpMs(e: SubmitEvent) {
		e.preventDefault();
		const ms = Number(jumpMsInput.trim());
		if (Number.isFinite(ms)) {
			player.seekToAbsoluteMs(ms);
		}
	}

	function toggleDraftMod(token: string) {
		if (draftMods.includes(token)) {
			draftMods = draftMods.filter((m) => m !== token);
		} else {
			draftMods = [...draftMods, token];
		}
	}

	function commitMods() {
		modError = null;
		const modsToApply = [...draftMods];
		const daTrimmed = daParamInput.trim();
		if (daTrimmed) {
			modsToApply.push(daTrimmed);
		}
		const err = player.applyMods(modsToApply);
		if (err) {
			modError = err;
		}
	}

	function clearMods() {
		draftMods = [];
		daParamInput = '';
		modError = null;
		const err = player.applyMods([]);
		if (err) {
			modError = err;
		}
	}

	function handleKeydown(e: KeyboardEvent) {
		if (!keyboardShortcuts || !isLoaded) return;
		const target = e.target as HTMLElement | null;
		if (
			target &&
			(target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT')
		) {
			return;
		}
		if (e.code === 'Space') {
			e.preventDefault();
			player.togglePlay();
		} else if (e.code === 'ArrowLeft') {
			e.preventDefault();
			player.seekToAbsoluteMs(player.currentMs - 5000);
		} else if (e.code === 'ArrowRight') {
			e.preventDefault();
			player.seekToAbsoluteMs(player.currentMs + 5000);
		}
	}

	const isPlaying = $derived(player.status === 'playing' || player.status === 'buffering');
	const isLoaded = $derived(
		player.status === 'ready' ||
			player.status === 'playing' ||
			player.status === 'paused' ||
			player.status === 'buffering'
	);
</script>

<svelte:window onkeydown={handleKeydown} />

<div class="flex flex-col gap-3 {className}">
	<!-- 画布区域 -->
	<div class="relative aspect-video w-full overflow-hidden rounded-lg border bg-black">
		{#key canvasKey}
			<canvas bind:this={canvasEl} class="block h-full w-full"></canvas>
		{/key}

		{#if player.status === 'idle'}
			<div
				class="pointer-events-none absolute inset-0 flex items-center justify-center text-sm text-neutral-400"
			>
				请传入 .osu 谱面资源以开始预览
			</div>
		{:else if player.status === 'loading'}
			<div
				class="absolute inset-0 flex items-center justify-center bg-black/60 text-sm text-white"
			>
				正在初始化 WASM 并加载谱面...
			</div>
		{:else if player.status === 'buffering'}
			<div
				class="pointer-events-none absolute right-3 top-3 rounded bg-black/70 px-2 py-1 text-xs text-white"
			>
				音频缓冲中...
			</div>
		{:else if player.status === 'error'}
			<div
				class="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-black/80 p-4 text-center text-sm text-red-400"
			>
				<div>{player.error || '加载失败'}</div>
			</div>
		{/if}
	</div>

	{#if player.audioWarning}
		<div
			class="rounded border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-600 dark:text-amber-400"
		>
			音频提示: {player.audioWarning}
		</div>
	{/if}

	<!-- 播放控制与时间轴 -->
	<div class="flex flex-col gap-3 rounded-lg border bg-card p-3">
		<div class="flex items-center gap-2">
			<span class="w-14 font-mono text-xs">{formatMs(player.relativeCurrentMs)}</span>
			<input
				type="range"
				min={0}
				max={Math.max(1, player.durationMs)}
				step={10}
				value={player.relativeCurrentMs}
				disabled={!isLoaded}
				onpointerdown={handleTimelinePointerDown}
				oninput={handleTimelineInput}
				onpointerup={handleTimelinePointerUp}
				class="flex-1"
			/>
			<span class="w-14 text-right font-mono text-xs">{formatMs(player.durationMs)}</span>
		</div>

		<div class="flex flex-wrap items-center justify-between gap-2 text-xs">
			<div class="flex flex-wrap items-center gap-2">
				<button
					type="button"
					disabled={!isLoaded}
					onclick={() => player.togglePlay()}
					class="rounded bg-primary px-3 py-1.5 text-sm text-primary-foreground disabled:opacity-50"
				>
					{isPlaying ? '暂停' : '播放'}
				</button>
				<button
					type="button"
					disabled={!isLoaded}
					onclick={() => player.seekToAbsoluteMs(player.currentMs - 5000)}
					class="rounded border px-2 py-1 disabled:opacity-50"
				>
					-5s
				</button>
				<button
					type="button"
					disabled={!isLoaded}
					onclick={() => player.seekToAbsoluteMs(player.currentMs + 5000)}
					class="rounded border px-2 py-1 disabled:opacity-50"
				>
					+5s
				</button>
				{#if player.previewTimeMs !== null}
					<button
						type="button"
						disabled={!isLoaded}
						onclick={() => player.jumpToPreviewTime()}
						class="rounded border px-2 py-1 disabled:opacity-50"
					>
						跳到 PreviewTime ({formatMs(player.previewTimeMs)})
					</button>
				{/if}
			</div>

			<form class="flex items-center gap-1.5" onsubmit={handleJumpMs}>
				<span class="font-mono text-muted-foreground">
					绝对时间: {Math.round(player.currentMs)} ms
				</span>
				<input
					type="number"
					bind:value={jumpMsInput}
					placeholder="ms"
					class="w-24 rounded border bg-background px-2 py-1"
				/>
				<button
					type="submit"
					disabled={!isLoaded}
					class="rounded border px-2 py-1 disabled:opacity-50"
				>
					跳转
				</button>
			</form>
		</div>

		<!-- 模式切换、倍速、音量、显示开关 -->
		<div class="flex flex-wrap items-center gap-4 border-t pt-3 text-xs">
			<label class="flex items-center gap-1.5">
				<span>模式:</span>
				<select
					bind:value={selectedConvert}
					disabled={player.status === 'idle' || player.status === 'loading'}
					class="rounded border bg-background px-2 py-1 disabled:opacity-50"
				>
					<option value="">原始模式</option>
					<option value="standard">Standard</option>
					<option value="taiko">Taiko</option>
					<option value="catch">Catch</option>
					<option value="mania">Mania</option>
				</select>
			</label>

			<div class="flex items-center gap-2">
				<span class="shrink-0">倍速:</span>
				<div class="relative flex w-44 flex-col pt-0.5 pb-4">
					<input
						type="range"
						min={SPEED_MIN}
						max={SPEED_MAX}
						step={0.01}
						value={player.userSpeed}
						oninput={handleSpeedInput}
						class="relative z-10 h-1.5 w-full cursor-pointer accent-primary"
					/>
					<div class="pointer-events-none absolute inset-x-1.5 top-2.5 h-3">
						{#each SPEED_SNAP_POINTS as point}
							{@const leftPct = speedToPercent(point)}
							{@const isActive = Math.abs(player.userSpeed - point) < 0.001}
							<button
								type="button"
								onclick={() => player.setUserSpeed(point)}
								style="left: {leftPct}%"
								class="pointer-events-auto absolute -translate-x-1/2 flex flex-col items-center gap-0.5 text-[10px] leading-none transition-colors {isActive
									? 'font-semibold text-primary'
									: 'text-muted-foreground hover:text-foreground'}"
								title={`跳转到 ${point}x`}
							>
								<span
									class="h-1.5 w-0.5 rounded-full {isActive ? 'bg-primary' : 'bg-muted-foreground/50'}"
								></span>
								<span>{point}x</span>
							</button>
						{/each}
					</div>
				</div>
				<span class="w-11 shrink-0 font-mono">{player.userSpeed.toFixed(2)}x</span>
				<span class="shrink-0 text-muted-foreground">
					(实际: {player.effectiveSpeed.toFixed(2)}x)
				</span>
			</div>

			<label class="flex items-center gap-1">
				<input
					type="checkbox"
					checked={player.preservesPitch}
					onchange={(e) => player.setPreservesPitch((e.currentTarget as HTMLInputElement).checked)}
				/>
				<span>保持音调</span>
			</label>

			<div class="flex items-center gap-1.5">
				<button
					type="button"
					onclick={() => player.setMuted(!player.muted)}
					class="rounded border px-2 py-0.5"
				>
					{player.muted ? '已静音' : '音量'}
				</button>
				<input
					type="range"
					min={0}
					max={1}
					step={0.01}
					value={player.volume}
					oninput={(e) => player.setVolume(Number((e.currentTarget as HTMLInputElement).value))}
					class="w-24"
				/>
				<span class="w-8 font-mono">{Math.round(player.volume * 100)}%</span>
			</div>

			<label class="flex items-center gap-1">
				<input
					type="checkbox"
					checked={player.showCursor}
					disabled={!isLoaded}
					onchange={(e) => player.setShowCursor((e.currentTarget as HTMLInputElement).checked)}
				/>
				<span>显示光标</span>
			</label>

			<label class="flex items-center gap-1">
				<input
					type="checkbox"
					checked={player.showCatcher}
					disabled={!isLoaded}
					onchange={(e) => player.setShowCatcher((e.currentTarget as HTMLInputElement).checked)}
				/>
				<span>显示接盘</span>
			</label>
		</div>
	</div>

	<!-- Mod 面板 -->
	{#if showMods}
		<div class="flex flex-col gap-2 rounded-lg border bg-card p-3 text-xs">
			<div class="flex flex-wrap items-center justify-between gap-2">
				<span class="font-medium">
					Mod 切换（当前: {player.activeMods.length ? player.activeMods.join(', ') : '无'}）
				</span>
				<div class="flex items-center gap-2">
					<button
						type="button"
						disabled={!isLoaded}
						onclick={commitMods}
						class="rounded bg-primary px-2.5 py-1 text-primary-foreground disabled:opacity-50"
					>
						应用 Mod
					</button>
					<button
						type="button"
						disabled={!isLoaded}
						onclick={clearMods}
						class="rounded border px-2.5 py-1 disabled:opacity-50"
					>
						清空
					</button>
				</div>
			</div>

			{#if player.supportedMods.length > 0}
				<div class="flex flex-wrap gap-1.5">
					{#each player.supportedMods as mod}
						{#if !mod.parameterized}
							<button
								type="button"
								onclick={() => toggleDraftMod(mod.token)}
								class="rounded border px-2 py-1 font-mono {draftMods.includes(mod.token)
									? 'bg-primary text-primary-foreground'
									: 'hover:bg-muted'}"
							>
								{mod.token}
							</button>
						{/if}
					{/each}
				</div>

				{#if player.supportedMods.some((m) => m.parameterized)}
					<div class="flex items-center gap-2 pt-1">
						<span class="text-muted-foreground">参数化 Mod (如 DA):</span>
						<input
							type="text"
							bind:value={daParamInput}
							placeholder="例如 DA(cs=5,ar=9.5)"
							class="w-56 rounded border bg-background px-2 py-1 font-mono"
						/>
					</div>
				{/if}
			{:else}
				<div class="text-muted-foreground">加载谱面后显示当前模式支持的 Mod</div>
			{/if}

			{#if modError}
				<div class="text-red-500">Mod 错误: {modError}</div>
			{/if}
		</div>
	{/if}

	<!-- 谱面元信息 -->
	{#if showInfo && player.beatmapInfo}
		<div class="rounded-lg border bg-card p-3 text-xs">
			<div class="mb-1 font-medium">谱面信息</div>
			<div class="grid gap-1 text-muted-foreground sm:grid-cols-2">
				<div>标题: <span class="text-foreground">{player.beatmapInfo.title ?? '-'}</span></div>
				<div>艺术家: <span class="text-foreground">{player.beatmapInfo.artist ?? '-'}</span></div>
				<div>难度: <span class="text-foreground">{player.beatmapInfo.version ?? '-'}</span></div>
				<div>作图者: <span class="text-foreground">{player.beatmapInfo.creator ?? '-'}</span></div>
				<div>
					时间区间:
					<span class="font-mono text-foreground">
						{Math.round(player.absoluteStartMs)} ms ~ {Math.round(player.absoluteEndMs)} ms
					</span>
				</div>
				<div>
					音频时长:
					<span class="font-mono text-foreground">
						{player.audioDurationMs !== null ? `${Math.round(player.audioDurationMs)} ms` : '-'}
					</span>
				</div>
			</div>
		</div>
	{/if}
</div>
