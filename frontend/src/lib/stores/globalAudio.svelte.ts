export interface GlobalAudioMeta {
	title: string;
	subtitle?: string;
}

class GlobalAudioStore {
	src = $state<string | null>(null);
	title = $state('');
	subtitle = $state('');
	playing = $state(false);
	currentTime = $state(0);
	duration = $state(0);
	volume = $state(0.8);
	muted = $state(false);
	playbackRate = $state(1);
	visible = $state(false);
	error = $state('');

	private el: HTMLAudioElement | null = null;

	private getAudio(): HTMLAudioElement | null {
		if (typeof window === 'undefined') return null;
		if (!this.el) {
			const audio = new Audio();
			audio.preload = 'metadata';
			audio.volume = this.volume;
			audio.muted = this.muted;
			audio.playbackRate = this.playbackRate;

			audio.addEventListener('play', () => {
				this.playing = true;
				this.visible = true;
				this.error = '';
			});
			audio.addEventListener('pause', () => {
				this.playing = false;
			});
			audio.addEventListener('ended', () => {
				this.playing = false;
			});
			audio.addEventListener('timeupdate', () => {
				this.currentTime = audio.currentTime || 0;
			});
			audio.addEventListener('loadedmetadata', () => {
				this.duration = Number.isFinite(audio.duration) ? audio.duration : 0;
			});
			audio.addEventListener('durationchange', () => {
				this.duration = Number.isFinite(audio.duration) ? audio.duration : 0;
			});
			audio.addEventListener('volumechange', () => {
				this.volume = audio.volume;
				this.muted = audio.muted;
			});
			audio.addEventListener('ratechange', () => {
				this.playbackRate = audio.playbackRate;
			});
			audio.addEventListener('error', () => {
				this.playing = false;
				this.error = '音频加载失败';
			});

			this.el = audio;
		}
		return this.el;
	}

	isCurrent(url: string): boolean {
		return this.src === url;
	}

	/** 读取底层 HTMLAudioElement 的实时播放时间（秒），避免 timeupdate 节流导致的滞后 */
	getLiveCurrentTime(): number {
		return this.el ? this.el.currentTime || 0 : this.currentTime;
	}

	load(url: string, meta?: GlobalAudioMeta, startTime?: number): void {
		const audio = this.getAudio();
		if (!audio) return;

		this.error = '';
		if (meta) {
			this.title = meta.title;
			this.subtitle = meta.subtitle ?? '';
		}

		if (this.src !== url) {
			this.src = url;
			this.currentTime = 0;
			this.duration = 0;
			audio.src = url;
			audio.load();
		}

		if (startTime !== undefined && Number.isFinite(startTime)) {
			try {
				audio.currentTime = Math.max(0, startTime);
				this.currentTime = audio.currentTime;
			} catch {
				// metadata 尚未就绪时忽略
			}
		}
	}

	async play(url?: string, meta?: GlobalAudioMeta, startTime?: number): Promise<void> {
		const audio = this.getAudio();
		if (!audio) return;

		if (url) {
			this.load(url, meta, startTime);
		} else if (startTime !== undefined && Number.isFinite(startTime)) {
			this.seek(startTime);
		}

		this.visible = true;
		try {
			await audio.play();
		} catch (e) {
			if ((e as DOMException)?.name !== 'AbortError') {
				this.error = '无法播放音频';
			}
		}
	}

	pause(): void {
		this.el?.pause();
	}

	toggle(url?: string, meta?: GlobalAudioMeta): void {
		if (url && this.src !== url) {
			void this.play(url, meta);
			return;
		}
		if (this.playing) {
			this.pause();
		} else {
			void this.play();
		}
	}

	seek(timeSec: number): void {
		const audio = this.el;
		if (!audio || !Number.isFinite(timeSec)) return;
		const clamped = Math.max(0, this.duration > 0 ? Math.min(timeSec, this.duration) : timeSec);
		try {
			audio.currentTime = clamped;
			this.currentTime = clamped;
		} catch {
			// ignore
		}
	}

	setVolume(value: number): void {
		const clamped = Math.max(0, Math.min(1, value));
		this.volume = clamped;
		if (this.el) {
			this.el.volume = clamped;
			if (clamped > 0 && this.el.muted) {
				this.el.muted = false;
			}
		}
	}

	setMuted(muted: boolean): void {
		this.muted = muted;
		if (this.el) {
			this.el.muted = muted;
		}
	}

	setPlaybackRate(rate: number): void {
		if (!Number.isFinite(rate) || rate <= 0) return;
		this.playbackRate = rate;
		if (this.el) {
			this.el.playbackRate = rate;
		}
	}

	close(): void {
		if (this.el) {
			this.el.pause();
			this.el.removeAttribute('src');
			this.el.load();
		}
		this.src = null;
		this.playing = false;
		this.currentTime = 0;
		this.duration = 0;
		this.visible = false;
		this.error = '';
	}
}

export const globalAudio = new GlobalAudioStore();
