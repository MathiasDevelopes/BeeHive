# beehive — rules for working in this repo

Containerised Bee Swarm Simulator macroing: one **worker** per Roblox account
(Cordial client + patched Fuzzy Macro + an agent) and one **control plane**
over all of them. Read `README.md` for the architecture.

## The one principle

**Advanced concepts, simple code.** Supervision trees, a single shared poller
fanned out over SSE, capability-scoped tokens, pinned and verified supply
chain: yes. Clever code: no. Prefer a plain function over a class and a class
over a framework. If a reader needs more than one pass to follow it, rewrite
it.

## Layout

| Path | What | Runs in |
|---|---|---|
| `worker/agent/beehive_agent/` | supervisor + worker API | worker image |
| `control/beehive_control/` | dashboard API, auth, fleet stream | control image |
| `control/web/` | UI: Preact + htm, no build step | browser |
| `common/beehive_common/` | code both Python services share (relay, secrets) | both images |
| `patches/fuzzy/`, `patches/cordial/` | our changes to Fuzzy Macro and to Cordial's runtime, as `git format-patch` files | worker image build |
| `docker/Dockerfile.{cordial,fuzzy,control}` | one image each, chained by `docker-bake.hcl` | — |
| `tests/` | unit tests, no Docker or display needed | — |

## Commands

```bash
just test          # compile + unit tests (run before every commit)
just build         # all images (bake). Behind a TLS proxy: BEEHIVE_BUILD_CA=... BEEHIVE_BUILD_NETWORK=host
just up / down / logs <svc>
just patch-setup fuzzy   # .work/fuzzy = upstream@pin + our patches as commits
just patch-refresh fuzzy # write those commits back to patches/fuzzy/
just patch-check fuzzy   # patches still apply to the pinned commit?
```

## Rules

### Security (non-negotiable)
- The control plane is the only published port, bound to loopback by default. Never publish a worker port.
- Every new control-plane route goes through the `security` middleware. State changes need same-origin + `X-Beehive: 1`.
- Credentials stop at the hop that checked them: use `beehive_common.relay` (it strips cookies, auth, origin) for any proxying.
- The browser never sees the agent token. Fuzzy never sees the agent token, only its per-start local token.
- Anything a worker or the macro reports is rendered as text. Never `innerHTML`, never `dangerouslySetInnerHTML`.
- No inline `<script>`/`style=""` in our pages: CSP is `script-src 'self'`. Set styles through Preact's `style` object.
- Containers stay non-root, read-only, `cap_drop: ALL`, `no-new-privileges`. If something needs a write, give it a tmpfs or `/data`.
- Join links go through `normalize_join_link` (allowlist). Never pass a URL from outside to a process unchecked.
- Never commit `secrets/`, `.env`, a Roblox cookie, or a session file.

### Supply chain
- Pin everything: base images by digest, git sources by commit (`ADD repo.git#<sha>`), Cordial's release `.deb` by SHA-256 + Sigstore signature (cosign, identity = Cordial's release workflows), npm tarballs by sha512, pip by exact version.
- When Roblox updates and Cordial fails with `LOAD FAILED ... cannot locate symbol`, check Cordial's releases for a fix and `just cordial-bump`.
- Download at build time and verify. Never fetch code at runtime (Fuzzy's self-updater is disabled for this reason).
- Bumping a pin is its own commit that says what changed upstream.

### Patches (Fuzzy, Cordial)
- Same workflow for both: `just patch-setup <project>`, edit and commit in `.work/<project>`, `just patch-refresh <project>`.
- Cordial: only `cordial-run` is rebuilt from patched source; everything else is the verified release `.deb`. Keep `CORDIAL_SRC_COMMIT` equal to the release tag's commit.
- Never edit Fuzzy in the image build or the agent. Change `.work/fuzzy`, commit there, `just patch-refresh fuzzy`.
- Keep the four patches thematic (platform, matcher, OCR, headless/API). Fix a patch with a `fixup!` commit + autosquash, not a fifth patch.
- On Linux, game logic follows the Windows client: use `WINDOWS_UI` from `modules/platformLinux.py`, not `sys.platform`.
- Anything that touches X from several threads goes through a lock (see `guardPyautogui`). Xlib connections are not thread-safe.

### Agent and control plane
- `aiohttp` only, async throughout. A blocking call (PIL, file copies) goes to `run_in_executor`.
- Child processes go through `procs.Managed` (restart with back-off, bounded logs, process groups). Set `halt_reason` when restarting can't help.
- Workers are polled by **one** `Fleet` poller, only while someone listens. Don't add per-request polling of workers.
- Config is environment variables, read once in `config.py`, documented in `.env.example`.

### UI
- Preact + htm from `/static/vendor/preact-htm.js` (vendored at build). No bundler, no other framework.
- Small components, hooks for data (`useFleet`, `useInterval`). Live fleet data comes from the SSE stream; per-tab data may poll, and pauses when the tab is hidden.
- Reuse the CSS tokens in `app.css` (`--honey`, `--panel`, ...). It must work in dark and light themes and at phone width.

### Tests and commits
- `just test` passes before every commit. New behaviour in the agent or control plane gets a unit test in `tests/`.
- Things only a live Roblox session can show are listed under "Status" in `README.md`. Keep that list honest.
- Commit messages: imperative subject, a body that says why.
