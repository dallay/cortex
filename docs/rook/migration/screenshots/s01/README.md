# S01 dashboard evidence

Captured on 2026-12-15 against the loopback Laravel candidate with disposable SQLite and synthetic admin credentials. Desktop Chrome and Pixel 7 both completed keyboard login, opened the protected settings deep link, and retained that URL after refresh.

- `login-before-desktop.png` and `login-before-mobile.png`: login form before sign-in.
- `protected-before-refresh-desktop.png` and `protected-before-refresh-mobile.png`: protected deep link after sign-in.
- `protected-after-refresh-desktop.png` and `protected-after-refresh-mobile.png`: same deep link after a browser refresh.

The screenshots contain no real credentials or provider data. The test implementation is `apps/rook/e2e/laravel-auth.spec.ts`.