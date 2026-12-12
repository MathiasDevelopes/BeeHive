# CODERULES.md

Coding rules for this repository. **MUST** rules are always followed. **SHOULD** rules are
strong defaults: deviate only with a `// why:` comment (or `# why:` in Python and shell).
**MAY** rules are options.

Priorities, in order: **correct → secure → simple → light on RAM and CPU → fast to write.**

---

## 1. General principles

1. Code MUST be easy to read first. Advanced concepts, simple code: prefer a plain function
   over a type, a type over a trait, and a trait over a framework or a macro of our own.
2. Every module, component and script has **one** responsibility. If you cannot describe it
   in one sentence, split it.
3. **Functional core, imperative shell.** Decisions (an account's phase and activity, parsing a
   join link, a macro's status line, statistics, formatting) MUST live in pure, synchronous
   functions. Processes, sockets, files and HTTP stay in thin async wrappers around them.
4. Do not build abstractions for features that do not exist yet (YAGNI). Generalise when the
   second real use shows up, not before. Two macros is a real second use; a third is not.
5. Make the right thing the easy thing: one helper that is hard to misuse beats a rule
   everyone must remember (for example `util::lock`, `procs::Managed`).

---

## 2. No duplicated code (DRY)

**One concept, one implementation.** Before adding a function, type, constant, CSS class or
message, MUST search for an existing one (`rg -n "<name or literal>" hub fetch scripts`).

| Concern | Lives in exactly one place |
|---|---|
| Config (environment variables) and limits | `hub/src/config.rs` (`Config`), documented in `.env.example`. **No magic numbers** in logic; a constant with a name at the top of its module is fine for values nobody configures |
| Checking a join link | `normalize_join_link` |
| Locking a `Mutex` | `util::lock` |
| Blocking work (encoding, hashing, copies, big reads) | `util::blocking` |
| Writing a file a reader may see half-written | `util::write_atomic` |
| Starting and restarting a child process | `procs::Managed` |
| "What is this account doing?" | `Account::activity()`; the UI only displays it |
| The live hive snapshot | the one loop in `hub.rs`, fanned out over SSE |
| Security checks for a route | the `security` middleware in `web.rs` |
| Talking to the hub from the UI | `api()` in `hub/web/static/lib.js` |
| Formatting numbers, bytes, times and durations in the UI | `hub/web/static/lib.js` |
| Colours, spacing, radii | the CSS tokens in `app.css` (`--honey`, `--panel`, ...) |
| What a macro is called and does | `MACROS` in `lib.js` and `macros.rs` |

Rules:
- If you are about to copy more than ~3 lines, MUST extract a function instead.
- Repeated `match` arms or `if` chains that differ only in a value SHOULD become data (a
  table, a `const` array, a method on the enum).
- Fuzzy and Natro SHOULD share hub code where they behave alike; where they differ, keep
  the difference in `fuzzy.rs` / `natro.rs`, not as `if kind == ...` spread around.
- DRY does not mean merging unrelated code. Two pieces that look alike but change for
  different reasons may stay apart; add a short comment saying so.
- Optional check: `npx jscpd hub/src hub/web/static --min-tokens 50` reports no new clones.

---

## 3. Security (non-negotiable)

- The hub's port is the only one, bound to loopback by default. Everything else listens on
  loopback or a Unix socket.
- Every route goes through the `security` middleware in `web.rs`. State changes need
  same-origin + `X-Beehive: 1`.
- Credentials stop at the hub: nothing from the browser is passed on to a process (the live
  screen relays VNC bytes only). Never add a proxy to an internal web page.
- Fuzzy only gets its account's per-start socket token. Internal communication is IPC (Unix
  sockets), not new ports.
- **Parse, don't validate.** Untrusted input (requests, join links, what the game or a macro
  reports, files in `/data`) is turned into typed values once, at the boundary. Join links go
  through `normalize_join_link` (allowlist). Never pass a URL from outside to a process
  unchecked.
- Child processes get an argument array, never a shell string built from input. An argument
  that comes from outside MUST NOT be able to start with `-`.
- Anything the game or a macro reports is rendered as text. Never `innerHTML`, never
  `dangerouslySetInnerHTML`.
- No inline `<script>` or `style=""` in our pages: the CSP is `script-src 'self'`. Set styles
  through Preact's `style` object.
- The container stays non-root, read-only, `cap_drop: ALL`, `no-new-privileges`. If something
  needs a write, give it a tmpfs or `/data`.
- Secrets (passwords, session cookies, tokens) are compared in constant time
  (`util::same_secret`), stored hashed where possible, and never logged.
- The user should not need to know the tools behind BeeHive: the UI talks about accounts, the
  game and the macro (by name), and every error says what to do.

---

## 4. Rust (hub and helpers)

### 4.1 Formatting and lints
- `rustfmt` with `rustfmt.toml`. MUST NOT hand-format against it.
- Clippy `pedantic` plus the restriction lints in `Cargo.toml` `[lints]` (§14). Fix warnings;
  do not suppress them.
- To allow a lint locally, MUST use `#[expect(clippy::lint_name, reason = "...")]`, never a
  bare `#[allow]`. `#[expect]` warns when the suppression is no longer needed.
- `unsafe` is forbidden.

### 4.2 Naming and types
- Follow the Rust API Guidelines: `snake_case` functions, `CamelCase` types, `SCREAMING_CASE`
  constants; conversions are `as_`/`to_`/`into_`, constructors `new`/`with_*`/`from_*`.
- **Make invalid states unrepresentable.** Enums instead of booleans and strings
  (`MacroKind::{Fuzzy, Natro}`, a phase enum), not `is_natro: bool` or `"natro"` compared in
  ten places.
- Newtypes for values that are easy to mix up (an account name, a profile path, a token),
  validated in their constructor, when they cross module boundaries.

### 4.3 Functions and ownership
- Take `&str` over `&String`, `&[T]` over `&Vec<T>`, `&Path` over `&PathBuf`.
- MUST NOT `.clone()` to satisfy the borrow checker without first trying to restructure.
- Clone an `Arc` as `Arc::clone(&x)` so cheap refcount bumps are visible.
- Functions SHOULD stay under ~50 lines and ~4 parameters. Above that, group parameters into
  a struct or split the function.
- Use iterators when they read clearly and a `for` loop when it reads better.

### 4.4 Errors
- Plumbing returns `std::io::Result` (or another library's error) and adds context where it is
  handled. An error the user will read is a `String` that says what happened **and what to
  do**. Do not add `anyhow` or `thiserror` for this; a module MAY have its own small enum
  when callers branch on the cause (`auth::SetupError`).
- **No `unwrap()` outside tests** (denied by lint). `expect("...")` only for true invariants,
  with the invariant as the message (`expect("the system's random source")`).
- No panics as control flow. A panic in one account's task must never take down the hub
  (`util::lock` recovers poisoned locks for this reason).
- Log an error once, where it is handled. Do not log and re-return the same error.
- Internal details (paths inside the container, tokens, raw process output) do not reach the
  UI unless the user needs them to act.

### 4.5 Comments
- **Keep comments to a minimum.** Clear names, small functions and types come first. If a
  comment says *what* the code does, rename or restructure instead.
- `///` docs only where the name and signature don't already say it, or the behaviour is
  surprising.
- The comments that remain explain **why**, especially RAM/CPU trade-offs and workarounds for
  Roblox, Cordial or a macro. Link the upstream issue when there is one.
- No commented-out code. `TODO` only with context: `// TODO(perf): ...`. `todo!()` and
  `unimplemented!()` are denied.

### 4.6 Modules and visibility
- Default to private; `pub(crate)` for cross-module use; `pub` only where the binary or tests
  need it. No glob imports or re-exports outside tests.
- Dependencies point one way: `web → hub → account → macros → (fuzzy, natro) → (history,
  install, procs, state) → (config, util)`; `cordial` and `roblox` sit beside `macros`.
  Words several layers share (`Phase`, `Doing`, `RunState`) live in `state.rs`. No cycles.

---

## 5. Async and concurrency (hub)

- Tokio on **one thread**, async throughout. A blocking call (image encoding, password
  hashing, file copies, big file reads) MUST go through `util::blocking`. Processes use
  `tokio::process`.
- MUST NOT hold a `Mutex` guard across `.await` (`await_holding_lock` is denied), and never
  lock an account's state twice in one expression. Take what you need into locals first.
- Use `std::sync::Mutex` through `util::lock` for short critical sections. Use
  `tokio::sync::Mutex` only when the lock really must be held across an await, and say why.
- No fire-and-forget `tokio::spawn` for long-lived work: keep the `JoinHandle`/`AbortHandle`
  (or an `AbortOnDrop`) in the owner, so stopping the owner stops the task.
- Child processes go through `procs::Managed` (restart with back-off, bounded logs, process
  groups, `kill_on_drop`). Give it a `LineWatch` that returns a `Halt` when restarting can't help.
- Bound everything that can grow: channels (`mpsc::channel(n)`, never unbounded), logs,
  histories, caches, concurrent processes.
- The live snapshot is built by **one** loop in `hub.rs`, only while someone listens (a
  `watch` channel; each tab gets the newest). No per-request polling.
- Every wait on a process or socket has a timeout.
- Config is environment variables, read once in `config.rs`. Child processes get their
  environment from `Config`, never from `std::env` directly.

---

## 6. Web UI (`hub/web/`)

- Preact + htm from `/static/vendor/preact-htm.js` (vendored at build). No bundler, no other
  framework, no npm dependency at runtime.
- Small function components; data comes from hooks (`useHive`, `useInterval`, `useStats`).
  Live hive data comes from the SSE stream; per-tab data may poll and MUST pause while the
  tab is hidden (`useInterval` does).
- Every `useEffect` that starts something (a timer, a stream, a listener, a fetch that sets
  state) returns a cleanup that stops it. List real dependencies; do not silence them.
- One module per area (`lib.js` shared, `app.js` shell and account tabs, `macro.js`,
  `natro.js`, `stats.js`). Shared helpers are exported from `lib.js`, never copied.
- Render untrusted text as text (§3). Never build HTML strings.
- Reuse the CSS tokens in `app.css`. Every screen works in dark and light themes and at phone
  width (360 px). Use real `<button>`/`<a>` elements and labels so it works with a keyboard and
  a screen reader.
- Words on screen are short and say what to do: "Sign in to Roblox", not "Session invalid".

---

## 7. Patches to other projects (Fuzzy, Cordial, Natro, Wine)

- Same workflow for every project: `just patch-setup <project>`, edit and commit in
  `.work/<project>`, `just patch-refresh <project>`. Never edit them in the image build or
  the hub.
- Keep patches thematic and few. Fuzzy has four (platform, matcher, OCR, headless/API): fix
  one with a `fixup!` commit + autosquash, not a fifth patch.
- Keep each patch as small as the change needs, in upstream's own style, so it rebases on the
  next pin. Do not reformat upstream code.
- **Fuzzy (Python).** On Linux, game logic follows the Windows client: use `WINDOWS_UI` from
  `modules/platformLinux.py`, not `sys.platform`. Input goes through Cordial's control socket
  (`modules/controls/linuxInput.py`, imported as `pag`); frames come from `beehive-capture`
  with grim as fallback (`platformLinux.grab`). Never add pyautogui, pynput, mss or Xlib back.
  New Python code MUST pass `ruff check` (the code your patch adds; upstream's own findings
  are not ours to fix), uses type hints on new functions, and catches specific exceptions,
  not bare `except:`.
- **Natro (AutoHotkey).** Natro talks to the hub only through `beehive-natro.exe`'s stdin and
  stdout (`natro.rs`, `account::ipc`). Its join links go through `normalize_join_link`.
  Its settings file is written only while Natro is not running.
- **Cordial.** Only `cordial-run` is rebuilt from patched source; the rest is the verified
  release `.deb`. `CORDIAL_SRC_COMMIT` and `fetch/Cargo.toml`'s rev equal the release tag's
  commit (`just cordial-bump` does both).
- **Wine.** Build only the modules in `docker/natro/wine-modules.txt`. A module Natro needs is
  added there with a comment saying what breaks without it.
- **C (`docker/natro/beehive-natro.c`).** Check every return value, bound every buffer write
  (`snprintf`, explicit lengths), and keep it a thin pipe: decisions belong in the hub.
- One macro per account, switched only while the macro is off. Each macro keeps its own folder
  under the account; one macro's reset never touches the other's.

---

## 8. Docker, shell and CI

### Dockerfile
- Base images by digest, git sources by commit (`ADD repo.git#<sha>`), downloads by checksum
  (and signature where upstream signs), pip by exact version, npm tarballs by sha512.
- Multi-stage: build tools never reach the final image. Each `RUN` that installs packages uses
  `--no-install-recommends` and cleans its caches in the same layer, or uses a cache mount.
- Order layers from least to most often changed, so a code change rebuilds only the end.
- The final image runs as a non-root user and needs no writable root filesystem.

### Shell scripts
- Start with `#!/usr/bin/env bash` and `set -euo pipefail`. Quote every expansion.
- MUST pass `shellcheck`. A script that grows past ~100 lines or needs data structures
  SHOULD become a Rust helper or a `just` recipe calling one.

### GitHub Actions
- Every action pinned by full commit SHA, with the release as a comment.
- `permissions:` as narrow as possible at workflow level; widen per job only where needed.
- No `pull_request_target`. Never put `${{ github.event.* }}` or other untrusted values
  straight into `run:`; pass them through `env:`.
- Pull requests build but never push the app image or sign anything.
- MAY check workflows with `zizmor` and `actionlint` when you change them.

---

## 9. Dependencies and supply chain

- Each new dependency needs a one-line reason in its commit. Prefer std, or a crate that is
  already in the tree.
- Rust: `default-features = false` where the crate allows it, then enable only the features
  used. `rustls` over OpenSSL. No duplicate major versions without a reason.
- Pin everything (§8). The Rust toolchain lives in `hub/rust-toolchain.toml` and equals
  `RUST_IMAGE` in the Dockerfile.
- Download code at build time and verify it. Never fetch code at runtime (Fuzzy's
  self-updater is disabled for this reason). The Roblox build is the one runtime download,
  through `beehive-fetch`, which checks Roblox's signature.
- Bumping a pin is its own commit that says what changed upstream.

---

## 10. Testing

- New hub behaviour gets a unit test next to it (`#[cfg(test)]` or the module's `tests.rs`).
  Pure logic (phases, activity, link parsing, statistics, settings) MUST be tested.
- Tests drive real processes and sockets through stand-ins (`testing.rs`): a shell script on
  the test PATH, a Unix socket that answers. No network, no Docker, no display.
- Test names describe the behaviour: `join_link_with_extra_params_keeps_only_place_and_code`.
- Fixing a non-trivial bug in testable code MUST include a regression test. Do **not** add a
  test for an obvious slip (a typo, a wrong constant); it only adds weight.
- `unwrap`/`expect` are fine in tests.

---

## 11. Resource use

- **Measure, don't guess.** Optimise only with numbers (`docker stats`, the dashboard's
  per-account cores and memory, `perf`, `docker image ls`), before and after, in the PR.
- The biggest levers are outside our code: Roblox's frame cap and resolution, FastFlags, how
  often the macro captures and reads the screen. Spend effort there first.
- Per account, start only what is needed now: the screen relay only while someone watches,
  the snapshot loop only while someone listens.
- Avoid work per frame or per tick that could be done once: compile regexes once, reuse
  buffers and connections, keep sockets open.
- Never read a whole large file or process output into memory when it can be streamed or
  bounded.

---

## 12. Logging

- `tracing` macros, never `println!`. Levels: `error` = needs a human, `warn` = degraded but
  recovering, `info` = lifecycle (an account starts or stops, a Roblox build arrives),
  `debug` = per command, `trace` = per event. Nothing per frame or per tick at `info` or above.
- New log lines SHOULD name the account as a field (`warn!(account = %name, "...")`).
- Never log a token, a cookie, a password or the full config.

---

## 13. Commits and pull requests

- Commit subject in the imperative, saying what changes for the user or the code ("Show
  honey per hour on the hive page"); a body that says **why**.
- Do not mix refactors with behaviour changes in one commit.
- A PR is one topic and follows `.github/pull_request_template.md`: short, what and why,
  how it was checked, numbers when RAM/CPU can change.

---

## 14. Lint configuration (keep in sync with §4)

The `[lints]` block of `hub/Cargo.toml` and `fetch/Cargo.toml`, and `clippy.toml` at the repo
root, are the source of truth; `just test` and CI enforce them with `-D warnings`. In short:

- `unsafe_code` forbidden; `unreachable_pub` and `unused_qualifications` warn.
- Clippy `pedantic`, without `module_name_repetitions`, `missing_errors_doc`,
  `missing_panics_doc` and `must_use_candidate` (noise in a binary), `cast_precision_loss`
  (our counts and seconds stay far below 2^52) and `assert_is_empty`.
- Denied: `unwrap_used`, `todo`, `unimplemented`, `dbg_macro`, `print_stdout` (not in `fetch/`,
  whose stdout is what the hub reads), `allow_attributes`, `allow_attributes_without_reason`,
  `await_holding_lock`. Warned: `panic`, `clone_on_ref_ptr`, `str_to_string`,
  `large_futures`, `redundant_clone`.
- `expect("...")` is allowed for invariants (§4.4). A regular expression written in the source
  is built with `util::pattern`.
- `clippy.toml` allows `unwrap`, `expect` and `panic` in tests, sets the argument limit to 5,
  and lists product names (BeeHive, FastFlag, ...) that docs may write without backticks.
