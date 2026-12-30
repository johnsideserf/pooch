// Day or night, before anything is painted: what the visitor chose here last,
// or else what their system asks for. The choice stays in this browser.
let sky = null;
try {
  sky = localStorage.getItem('sky');
} catch { /* storage is off */ }
if (sky ? sky === 'night' : matchMedia('(prefers-color-scheme: dark)').matches) document.documentElement.classList.add('dark');
