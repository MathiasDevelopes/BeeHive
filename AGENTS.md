# AGENTS.md

Instructions for anyone, human or AI agent, changing this repository. `CLAUDE.md` is a
symlink to this file. Read it **and** [`CODERULES.md`](./CODERULES.md) before you change
anything. If they conflict, `CODERULES.md` wins on code questions and this file wins on
process questions. Read [`docs/development.md`](./docs/development.md) for the architecture.

---

## 1. What we are building

BeeHive runs Bee Swarm Simulator macros for several Roblox accounts in **one container**.
One Rust **hub** process owns the dashboard, the accounts and the Roblox build. Each account
is a headless sway desktop with Cordial (Roblox's Android client on Linux) and one macro: a
patched Fuzzy Macro, or Natro Macro in our minimal, display-less Wine.

The goal is to run as many accounts as possible on one machine **with as little RAM and CPU
per account as possible**, while staying reliable and safe to expose on a home network.
Every design decision is judged against that goal. A change that adds noticeable memory or
CPU per account needs numbers in its PR (see §4).

### The one principle

**Advanced concepts, simple code.** Supervision trees, one shared poller fanned out over SSE,
capability-scoped tokens, a pinned and verified supply chain: yes. Clever code: no. Prefer a
plain function over a type, a type over a trait, and a trait over a framework or a macro of
our own. If a reader needs more than one pass to follow it, rewrite it.

### Non-goals (do not add without asking)
- A second port, a proxy to an internal web page, or any listener that is not loopback or a Unix socket
- An X server, or pyautogui / pynput / mss / Xlib in the macro
- Downloading code at runtime (the Roblox build, signature-checked, is the one exception)
- A bundler, a JS framework other than Preact, or a database server
- Running as root or with extra capabilities

---

## 2. Stack (decided, do not swap)

| Part | Choice | Notes |
|---|---|---|
| Hub | Rust (edition 2024, toolchain pinned in `hub/rust-toolchain.toml`), tokio on **one thread**, axum | `fetch/` uses the same toolchain |
| UI | Preact + htm from `/static/vendor/preact-htm.js`, plain CSS | No build step |
| Game | Cordial release `.deb` (SHA-256 + Sigstore checked); only `cordial-run` is rebuilt from patched source | |
| Desktop | sway headless, wayvnc only while someone watches | No X server |
| Macro | Fuzzy Macro (Python, patched) or Natro Macro (AutoHotkey v2) in our Wine | One per account |
| Image | one `docker/Dockerfile`, non-root, read-only, `cap_drop: ALL` | Built and signed by CI |

Before you add or bump any dependency, read [`CODERULES.md` §9](./CODERULES.md#9-dependencies-and-supply-chain).

---

## 3. Repository layout

| Path | What |
|---|---|
| `hub/src/` | the hub: web, accounts, Roblox builds, supervision; unit tests sit next to the code |
| `hub/web/` | UI: Preact + htm, no build step |
| `hub/reader/` | the hub's text reader for the statistics (honey), on the image's RapidOCR |
| `hub/config/cordial/` | FastFlag profiles |
| `fetch/` | the small Rust helpers: `beehive-fetch` (on Cordial's `cordial-update`), `beehive-seat`, `beehive-capture` |
| `patches/fuzzy/`, `patches/cordial/` | our changes to Fuzzy Macro and to Cordial's runtime, as `git format-patch` files |
| `patches/natro/`, `patches/wine/` | our changes to Natro Macro and to Wine (screen reads and input to our sockets), same format |
| `docker/natro/` | `beehive-natro.c` (the hub's end inside Wine, and the stand-in Roblox window) and the Wine modules we build |
| `docker/Dockerfile` | the one image |
| `docker/macro/` | the macro's Python packages (Fuzzy and `hub/reader/` are the only Python in the image) |
| `scripts/` | patch workflow; `macro-layout.mjs` (JS, because it runs Fuzzy's own page scripts) |
| `.github/` | CI (`workflows/image.yml`) and the PR template |
| `.claude/skills/` | repo skills, e.g. `update-dependencies` for a round of pin bumps |

Placement rules:
- Text the user reads in the dashboard lives in `hub/web/`; errors the hub returns say what to do.
- Logic that needs no I/O goes in plain, synchronous functions so it can be tested without
  processes or sockets (CODERULES §1).
- Changes to Fuzzy, Cordial, Natro or Wine are patches in `patches/<project>/`, never edits in
  the image build or the hub (CODERULES §7).

---

## 4. How to work

### Commands
```bash
just test                # fmt check, clippy, unit tests of hub/ and fetch/ (before every commit)
just build               # the image. Behind a TLS proxy: BEEHIVE_BUILD_CA=... BEEHIVE_BUILD_NETWORK=host
just up / down / logs
just patch-setup fuzzy   # .work/fuzzy = upstream@pin + our patches as commits
just patch-refresh fuzzy # write those commits back to patches/fuzzy/
just patch-check fuzzy   # patches still apply to the pinned commit? (also cordial, natro)
```

### Before writing code
1. Read this file and `CODERULES.md`.
2. **Search before you write.** `rg` for the function, type, CSS class or string you are about
   to add. If something like it exists, reuse or extend it. Do not write a second version
   (CODERULES §2).
3. For anything larger than a small fix, write a short plan first: files touched, new types or
   processes, and the expected RAM/CPU impact per account.

### While writing code
- Keep changes small and focused: one logical change per commit, one topic per PR.
- Do not reformat or refactor unrelated code in the same change.
- Never silence a lint by editing `Cargo.toml`. Use a local
  `#[expect(clippy::lint, reason = "...")]` with a real reason, or fix the code.
- Never commit `.env`, a Roblox cookie, a session file or any token, and never log one.
- `README.md` is for users: what BeeHive is, how to run it, what it looks like. Design notes go
  in `docs/development.md`, commit messages and code.

### Required checks (all must pass before you say "done")
```bash
just test                                    # CI runs the same, plus patch-check for every project
scripts/patches.sh <project> check           # when you touched patches/<project>
ruff check <files>                           # Python you touched (.work/<project>): no new findings
shellcheck scripts/*.sh                      # when you touched a shell script
just build                                   # when you touched docker/, patches/ or the helpers
```
If a tool is missing, say so in your summary. Do not skip a check silently.

### When a change can affect RAM or CPU
New processes, per-account state, polling, capture, OCR, FastFlags, Wine modules, image
layers. Measure on a running container, before and after, with the same scenario (accounts
playing, one tab open): `docker stats`, the dashboard's per-account cores and memory, and
`docker image ls` for image size. Put the numbers in the PR and, if they change what the docs
claim, in `docs/development.md`.

### Definition of done
- [ ] Required checks pass
- [ ] New hub behaviour has a unit test next to it (pure logic always; process and socket glue through `testing.rs` stand-ins)
- [ ] No duplicated logic (you searched first)
- [ ] Code explains itself; the comments left say *why*
- [ ] Every new dependency or pin bump has a one-line reason in its commit
- [ ] RAM/CPU numbers in the PR if the change can affect them
- [ ] The PR follows `.github/pull_request_template.md`
- [ ] Your summary says what changed, what was not done, and any open questions

---

## 5. Things that will bite you

- **Cordial's client outlives its launcher.** Stopping `roblox` alone leaves the game holding
  the profile. `Account::stop_roblox` also closes whatever holds `<profile>/.lock`; keep it so.
- **Roblox updates break Cordial.** `LOAD FAILED ... cannot locate symbol` means: check
  Cordial's releases for a fix and `just cordial-bump`.
- **A join link published to a game that is still loading, or on the home screen, is ignored.**
  The hub restarts on the link instead (`docs/development.md`).
- **`.work/fuzzy` has upstream Fuzzy as its remote.** Never push its `beehive` branch.
- **The hub runs on one thread.** One blocking call stalls every account and the dashboard
  (CODERULES §5).
- **Fuzzy's settings change while it plays; Natro's only while it is stopped.** Write Natro's
  settings file only while Natro is not running.
- **CI runners have ~14 GB of disk.** The image job frees space first; keep it that way.

---

## 6. Communication with the human

- If a requirement is ambiguous **and** a wrong guess is expensive, ask. Otherwise choose the
  simplest option that follows these rules and state the assumption in your summary.
- If you could not do something, or a check fails and you could not fix it, say so plainly.
  Do not claim success.
