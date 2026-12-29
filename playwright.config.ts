import { defineConfig } from '@playwright/test';

/** The test accounts' password. It exists only in the throwaway database e2e/serve.sh creates. */
export const PASSWORD = 'e2e-only-password-1';

// Port 8961: this package's own, so that its tests and the admin's can run on one machine.
export default defineConfig({
    testDir: 'e2e',
    workers: 1,
    reporter: 'list',
    timeout: 90_000,
    use: {
        baseURL: 'http://127.0.0.1:8961',
        // On GitHub nobody can look at the browser: what a failed test did and saw is kept with the run.
        trace: process.env.CI ? 'retain-on-failure' : 'off',
    },
    webServer: {
        command: './e2e/serve.sh',
        url: 'http://127.0.0.1:8961/admin/login',
        reuseExistingServer: false,
        timeout: 900_000,
        env: { E2E_PASSWORD: PASSWORD },
    },
});
