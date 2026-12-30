<script lang="ts">
  // A picture in the composer, before it's sent. Its preview (made by the
  // Rust side) is drawn onto a canvas, so the content policy needs no
  // blob: or data: pictures.
  import { fit } from '../lib/files';
  import Icon from './Icon.svelte';

  let { bytes, label }: { bytes: Uint8Array<ArrayBuffer>; label: string } = $props();

  const MAX_W = 168;
  const MAX_H = 112;
  let failed = $state(false);

  function draw(canvas: HTMLCanvasElement) {
    let gone = false;
    void (async () => {
      try {
        const bitmap = await createImageBitmap(new Blob([bytes]));
        if (!gone) {
          const [w, h] = fit([bitmap.width, bitmap.height], MAX_W, MAX_H);
          // Sharp on high-density screens too.
          const k = Math.min(window.devicePixelRatio || 1, 2, bitmap.width / w);
          canvas.width = Math.round(w * k);
          canvas.height = Math.round(h * k);
          canvas.getContext('2d')?.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
        }
        bitmap.close();
      } catch {
        failed = true;
      }
    })();
    return () => {
      gone = true;
    };
  }
</script>

{#if failed}
  <Icon name="picture" size={40} />
{:else}
  <div role="img" aria-label={label}><canvas width="1" height="1" {@attach draw}></canvas></div>
{/if}

<style>
  canvas {
    display: block;
    max-width: 168px;
    max-height: 112px;
    border-radius: 4px;
  }
</style>
