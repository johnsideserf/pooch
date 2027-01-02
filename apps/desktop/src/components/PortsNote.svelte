<script lang="ts">
  // The two ports people come in by, for a host. A firewall on this computer
  // may be closed, and only its administrator can see that, so Pooch says
  // what it needs and changes nothing.
  import { app } from '../lib/state.svelte';
  import type { HostPorts } from '../lib/types';

  let { ports }: { ports: HostPorts } = $props();

  const text = $derived(ports.lines.join('\n'));
  /** What was copied; another port makes it old. */
  let copied = $state('');

  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      copied = text;
    } catch {
      app.toast("Couldn't copy the lines. Select them and copy them yourself.", 'error');
    }
  }
</script>

<p class="hint">
  People come in by two ports on this computer: {ports.tcp} (TCP) and {ports.udp} (UDP).
  {#if !ports.lines.length}If they can't connect, a firewall on this computer may keep them out.{/if}
</p>
{#if ports.lines.length}
  <p>
    This computer's firewall, ufw, {ports.ufw ? 'is on' : 'may be on'}. Pooch can't see whether it lets people
    in. If they can't connect, type this in a terminal:
  </p>
  <pre>{text}</pre>
  <button type="button" class="btn" onclick={() => void copy()}>{copied === text ? 'Copied' : 'Copy the lines'}</button>
{/if}

<style>
  p {
    margin: 0 0 8px;
  }

  pre {
    margin: 0 0 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text);
    font-size: 13px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }

  button {
    margin-bottom: 12px;
  }
</style>
