<script lang="ts" module>
  // Line icons drawn for Pooch (24×24, stroke only). Decorative: the
  // button or link around each one carries the label.
  const PATHS = {
    hash: 'M10 3 8 21M16 3l-2 18M4 8.5h17M3 15.5h17',
    lock: 'M6 11h12v10H6zM8.5 11V7.5a3.5 3.5 0 0 1 7 0V11',
    at: 'M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0zm0 0v1.5a2.5 2.5 0 0 0 5 0V12a9 9 0 1 0-3.6 7.2',
    plus: 'M12 5v14M5 12h14',
    smile: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM8.5 14.5a4.2 4.2 0 0 0 7 0M9 9.5h.01M15 9.5h.01',
    reply: 'M10 7 4 12.5 10 18M4 12.5h10a6 6 0 0 1 6 6V20',
    pencil: 'M4 20h4L19 9l-4-4L4 16v4zM13.5 6.5l4 4',
    more: 'M5 12h.01M12 12h.01M19 12h.01',
    trash: 'M4 7h16M9.5 7V4h5v3M6 7l1 13h10l1-13M10 11v5M14 11v5',
    users: 'M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM2 21a7 7 0 0 1 14 0M16 3.5a4 4 0 0 1 0 7M18.5 14a6 6 0 0 1 3.5 7',
    gear: 'M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1',
    invite: 'M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM2 21a7 7 0 0 1 12-4.9M19 14v6M16 17h6',
    signal: 'M2 9a15 15 0 0 1 20 0M5 12.5a10 10 0 0 1 14 0M8.5 16a5 5 0 0 1 7 0M12 19.5h.01',
    x: 'M6 6l12 12M18 6 6 18',
    chevron: 'M6 9l6 6 6-6',
    search: 'M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4',
    jump: 'M4 12h12M11 6.5l5.5 5.5-5.5 5.5M20 5v14',
    agent: 'M5 9h14v10H5zM12 5v4M12 4h.01M9 13h.01M15 13h.01M9.5 16.5h5',
    dm: 'M4 5h16v11H9l-5 4V5z',
    copy: 'M8 8h12v12H8zM4 16V4h12',
    host: 'M4 4h16v6H4zM4 14h16v6H4zM8 7h.01M8 17h.01',
    check: 'M5 12l5 5L20 7',
    alert: 'M12 3 2 21h20L12 3zM12 10v5M12 18h.01',
    retry: 'M4 12a8 8 0 1 0 2.5-5.8M4 4v5h5',
    task: 'M9 11l3 3 8-8M20 12v7H4V5h11',
    thread: 'M4 4h16v10H10l-4 4v-4H4zM8 8h8M8 11h5M12 18h5l3 3v-7',
    board: 'M4 4h4.5v16H4zM10 4h4.5v10H10zM16 4h4v13h-4z',
    calendar: 'M4 6h16v14H4zM4 10.5h16M8 3v5M16 3v5',
    file: 'M6 3h8l5 5v13H6zM14 3v5h5',
    picture: 'M4 5h16v14H4zM4 16l5-5 4 4 2.5-2.5L20 17M15.5 9.5h.01',
    download: 'M12 4v11M7.5 11l4.5 4.5 4.5-4.5M5 20h14',
    clip: 'M19 11.5l-7.8 7.8a4.6 4.6 0 0 1-6.5-6.5l8.2-8.2a3 3 0 0 1 4.3 4.3l-8.2 8.2a1.5 1.5 0 0 1-2.1-2.1l7.4-7.4',
    bell: 'M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15zM10 21h4M12 5V3',
    bellOff: 'M6 16V11a6 6 0 0 1 1-3.3M10 5.3A6 6 0 0 1 18 11v3M16 18H4.5L6 16M10 21h4M12 5V3M3 3l18 18',
    inbox: 'M4 13l3-8h10l3 8v6H4zM4 13h5l1 2.5h4l1-2.5h5',
    moon: 'M20 14.5A8.5 8.5 0 1 1 9.5 4a7 7 0 0 0 10.5 10.5z',
    shield: 'M12 3l8 3v5c0 5-3.4 8.5-8 10-4.6-1.5-8-5-8-10V6l8-3z',
    keyboard:'M3 6h18v12H3zM7 10h.01M11 10h.01M15 10h.01M7 14h10',
    paw: 'M12 13c-3 0-5 3.5-5 5.5S9 20 12 20s5 .5 5-1.5S15 13 12 13zM6 10.5a1.8 2.2 0 1 0 0-.01M18 10.5a1.8 2.2 0 1 0 0-.01M9 6.5a1.8 2.2 0 1 0 0-.01M15 6.5a1.8 2.2 0 1 0 0-.01',
  } as const;

  export type IconName = keyof typeof PATHS;
</script>

<script lang="ts">
  let { name, size = 20 }: { name: IconName; size?: number } = $props();
</script>

<svg
  viewBox="0 0 24 24"
  width={size}
  height={size}
  fill="none"
  stroke="currentColor"
  stroke-width={name === 'more' ? 3 : 2}
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
  focusable="false"
>
  <path d={PATHS[name]} />
</svg>
