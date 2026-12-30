// The window's entry point. In "mock" mode (pnpm dev:mock, Playwright)
// a fake backend stands in for the Rust side, behind the same Tauri IPC
// calls; in the app, the real one answers.

import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';

if (import.meta.env.MODE === 'mock') {
  const { installMock } = await import('./lib/mock/install');
  installMock();
}

const target = document.getElementById('app');
if (target) mount(App, { target });
