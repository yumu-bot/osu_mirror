<script lang="ts">
  interface Props {
    mode: number;
    size?: number;
    class?: string;
  }

  let { mode, size = 18, class: className = "" }: Props = $props();
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  aria-hidden="true"
  class="shrink-0 {className}"
>
  {#if mode === 0}
    <!-- osu!standard -->
    <circle cx="12" cy="12" r="9.4" stroke="currentColor" stroke-width="2.2" />
    <circle cx="12" cy="12" r="4.4" fill="currentColor" />
  {:else if mode === 1}
    <!-- osu!taiko -->
    <circle cx="12" cy="12" r="9.4" stroke="currentColor" stroke-width="2.2" />
    <circle cx="12" cy="12" r="5.3" stroke="currentColor" stroke-width="1.9" />
    <line
      x1="12"
      y1="6.7"
      x2="12"
      y2="17.3"
      stroke="currentColor"
      stroke-width="1.9"
    />
  {:else if mode === 2}
    <!-- osu!catch -->
    <circle cx="12" cy="12" r="9.4" stroke="currentColor" stroke-width="2.2" />
    <circle cx="9.6" cy="9.2" r="2.05" fill="currentColor" />
    <circle cx="9.6" cy="14.8" r="2.05" fill="currentColor" />
    <circle cx="15.1" cy="12" r="2.05" fill="currentColor" />
  {:else if mode === 3}
    <!-- osu!mania -->
    <circle cx="12" cy="12" r="9.4" stroke="currentColor" stroke-width="2.2" />
    <rect x="7.4" y="9" width="2.2" height="6" rx="1.1" fill="currentColor" />
    <rect
      x="10.9"
      y="6.4"
      width="2.2"
      height="11.2"
      rx="1.1"
      fill="currentColor"
    />
    <rect x="14.4" y="9" width="2.2" height="6" rx="1.1" fill="currentColor" />
  {:else}
    <!-- unknown mode -->
    <circle cx="12" cy="12" r="9.4" stroke="currentColor" stroke-width="2.2" />
    <circle cx="12" cy="12" r="2.2" fill="currentColor" />
  {/if}
</svg>
