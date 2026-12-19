# debrid-watch

A small personal web server in Rust that shows magnets from an AllDebrid account and sends their files to aria2 to download. All state is in memory only; nothing is persisted.

- Synchronous code only, with no tokio or async: rouille (server), ureq (HTTP client), askama (templates in `templates/`).
- `src/alldebrid.rs`: AllDebrid API client. `src/aria2.rs`: aria2 JSON-RPC client. `src/web.rs`: routes and handlers. `src/main.rs`: startup and shared state.
- Nix: `nix/package.nix` is the build recipe (callPackage), used by `flake.nix`, `default.nix` (non-flake) and `nix/module.nix` (NixOS module, `services.debrid-watch`, importable without flakes). Flakes only see git-tracked files, so `git add` new files before `nix build`.
- `src/mock/`: in-memory mocks of AllDebrid and aria2. Each client module has an `Api` trait; `AppState` holds `Box<dyn Api>`s, and `main.rs` injects the mocks when `MOCK=true`. Mocks log every call. `MOCK=true cargo run` is the way to try the UI without touching the live API.
- `src/media.rs`: decides each file's destination (TV / movie / music / other) from file and folder names. Pure functions, unit-tested.
- The home page shows every magnet on the account, newest first, 10 per page (`?page=N`). The Latest tab (`/latest`) shows magnets added since startup. Both have a search box (`?q=`) that filters magnet names here, as AllDebrid's API can't search; paging links and `back` paths keep the search. Forms post a hidden `back` path so they return to the page they came from. File lists are fetched once per ready magnet and cached in memory. Users can override the detected type (TV / movie / music) and the detected show name, movie title or album folder per magnet (also in memory); changing the type clears the name override. Forced TV with no episode numbers places files by a season marker (`S02`, `Season 2`) in the file, folder or magnet name, else season 1. A Send button unlocks the included files' links and adds them to aria2; what was sent is recorded in memory so it isn't sent twice. A Reset button on a sent card forgets that record so it can be sent again (aria2 downloads are left alone).
- Env vars:
  - `ALLDEBRID_API_KEY`: optional starting key.
  - `DEBRID_WATCH_ADDR`: default `127.0.0.1:3000`.
  - `DEBRID_WATCH_DEST_PREFIX`: default `/downloads`.
  - `DEBRID_WATCH_ARIA2_URL`, `DEBRID_WATCH_ARIA2_SECRET`: optional aria2 RPC URL and secret.
  - `MOCK`: `true` uses the mocks; key and aria2 URL default to mock values.
  - `DEBRID_WATCH_SINCE`: unix time to count magnets as new from; defaults to startup. Only affects the Latest tab; `0` shows every existing magnet there, which is useful for testing.
- `.env` (gitignored) holds the real API key. Load it with `set -a; . ./.env; set +a` and never print it.

## Testing

- `cargo test` runs offline unit tests only. Run these freely.
- Do NOT run the live-API tests (`cargo test -- --ignored`). A human runs them manually; this keeps us under AllDebrid's rate limit.
- Manual checks against the live API are fine: run the server and hit it with curl, or call AllDebrid with curl. Keep the number of requests low. Sending a magnet costs one unlock request per file, so test with small magnets.
