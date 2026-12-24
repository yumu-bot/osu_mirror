<script lang="ts">
  import ModeIcon from "./ModeIcon.svelte";
  import {
    HIGH_DIFFICULTY_TEXT_COLOR,
    getDifficultyColor,
    isExtremeDifficulty,
    isHighDifficulty,
  } from "#lib/difficultyColor";

  interface Props {
    mode: number;
    stars?: number | null;
    size?: number;
    class?: string;
  }

  let {
    mode,
    stars = null,
    size = 20,
    class: className = "",
  }: Props = $props();

  const color = $derived(getDifficultyColor(stars));
  const high = $derived(isHighDifficulty(stars));
  const extreme = $derived(isExtremeDifficulty(stars));
</script>

{#if extreme}
  <!-- 8★+ 深靛蓝/纯黑在深色背景上采用官网同款黑底金标风格 -->
  <span
    class="inline-flex shrink-0 items-center justify-center rounded-full {className}"
    style:width="{size}px"
    style:height="{size}px"
    style:background-color={color}
    style:color={HIGH_DIFFICULTY_TEXT_COLOR}
    style:box-shadow="inset 0 0 0 1px rgba(255, 217, 102, 0.55)"
  >
    <ModeIcon {mode} size={Math.max(12, Math.round(size * 0.88))} />
  </span>
{:else}
  <span
    class="inline-flex shrink-0 items-center justify-center {className}"
    style:color
    style:filter={high
      ? "drop-shadow(0 0 1.5px rgba(255, 217, 102, 0.55))"
      : undefined}
  >
    <ModeIcon {mode} {size} />
  </span>
{/if}
