<script lang="ts">
  import ModeIcon from "./ModeIcon.svelte";
  import {
    formatStars,
    getDifficultyColor,
    getDifficultyTextColor,
    isHighDifficulty,
  } from "#lib/difficultyColor";

  interface Props {
    mode: number;
    stars?: number | null;
    showModeIcon?: boolean;
    showStarSymbol?: boolean;
    compact?: boolean;
    class?: string;
  }

  let {
    mode,
    stars = null,
    showModeIcon = true,
    showStarSymbol = true,
    compact = false,
    class: className = "",
  }: Props = $props();

  const bg = $derived(getDifficultyColor(stars));
  const fg = $derived(getDifficultyTextColor(stars));
  const high = $derived(isHighDifficulty(stars));
  const label = $derived(formatStars(stars));
</script>

<span
  class="inline-flex shrink-0 items-center gap-1 rounded-full font-mono font-semibold tabular-nums {compact
    ? 'px-1.5 py-0.5 text-[11px] leading-none'
    : 'px-2 py-0.5 text-xs leading-tight'} {className}"
  style:background-color={bg}
  style:color={fg}
  style:box-shadow={high
    ? "inset 0 0 0 1px rgba(255, 217, 102, 0.5)"
    : "inset 0 0 0 1px rgba(0, 0, 0, 0.14)"}
>
  {#if showModeIcon}
    <ModeIcon {mode} size={compact ? 12 : 13} />
  {/if}
  <span
    >{#if showStarSymbol}★{/if}{label}</span
  >
</span>
