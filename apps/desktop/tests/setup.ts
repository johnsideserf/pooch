import { configure } from '@testing-library/svelte';

// How long `findBy…` and `waitFor` wait before they give up. The usual second
// is too short for a long list that is drawn anew several times on a busy
// machine, or on the Windows ones in CI. What is there sooner isn't slowed.
configure({ asyncUtilTimeout: 10_000 });
