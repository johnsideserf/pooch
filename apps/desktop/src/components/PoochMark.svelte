<script lang="ts">
  // The pup, for empty states only. Decorative, so it has an empty alt.
  import poochMark from '../assets/pooch-mark.svg';

  let { size }: { size: number } = $props();
</script>

<img class="pooch-mark" src={poochMark} alt="" width={size} height={size} />

<style>
  .pooch-mark {
    display: block;
    flex: none;
  }
</style>
