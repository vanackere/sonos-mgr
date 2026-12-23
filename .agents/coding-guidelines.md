# Coding Guidelines

## General Conventions

- Small, surgical diffs. Preserve existing style in untouched code.
- Extend patterns already present rather than inventing new ones.
- Validate assumptions by inspecting files before large changes.
- Do not mass-format unrelated files.
- Comments, docstrings and test descriptions describe the code as it is and the behaviour a
  test checks. They do not tell the history of the change: the defect it fixes, the previous
  behaviour, how the code got there. That history goes in the commit message. A rationale for
  why the current code is right stays in the code.
- Favor the standard library over external dependencies. Keep dependencies light for callers
  with their own HTTP client. Keep `ureq` optional and network calls blocking, without an
  async runtime.
- Document user-visible changes under `## [Unreleased]` in `CHANGELOG.md` in the same commit.
  Before 1.0, bump the minor version for breaking changes, including changes to features.

## Formatting Requirements

Generated code **must** pass the checks in `.github/workflows/ci.yml`, on Rust 1.88 (the
`rust-version`) and stable:

| Check | Command |
|-------|---------|
| Format (stable only) | `cargo fmt --check` |
| Lint | `cargo clippy --all-targets --locked -- -D warnings` |
| Lint, without `ureq` | `cargo clippy --all-targets --no-default-features --locked -- -D warnings` |
| Test | `cargo test --locked` |

## Rust Conventions

- Single responsibility per module; avoid cyclic dependencies.
- When you change a function's signature or return type, update every call site. A successful
  build does not prove all callers are covered: search the repository first, `README.md` and
  the examples included.
- `Result` with the crate's `Error`; validate external inputs early. Use inline interpolation
  in format macros: `write!(f, "Error: {key}")` not `write!(f, "Error: {}", key)`.
- **Panics are DoS:** anything on the network can answer a search or a request. Treat every
  `unwrap`, `expect`, indexing and `as` cast on an answer as a potential denial of service.
  Limit the size of each answer and the number of requests it triggers. The crate enables
  the clippy lints `unwrap_used`, `expect_used` and `panic` (allow those a test needs).
- **Propagate errors:** do not discard `Result` with `.ok()`, `.unwrap_or_default()`, or
  `let _ =` without a comment explaining why the failure is safe to ignore.
- `unsafe` is forbidden, and every public item is documented.

## Sonos Conventions

- **Others change the groups too.** The Sonos app can move a room between any two requests.
  Read the groups again before a command, name the group by its coordinator, and refuse a
  change that would touch another group.
- **Wait for the household to confirm group changes.** An acknowledgement alone is
  insufficient. Set `Error::Unreachable { sent }` to `true` whenever the player may have
  received the request.
- **A room may not answer.** Skip it when reading the volumes of a group, and keep its place in
  the balance. Bound every wait.
- Hold no lock on the known groups during a request.

## Tests

- `tests/household.rs` runs against the fake players in `tests/fake`. Extend the fake to
  cover new behaviour. Tests never search the network or reach real players.
- Test command changes on idle speakers at low volume. Restore their original state.
  `cargo run --example rooms` only reads.

## Releases

1. Set `version` in `Cargo.toml`, refresh `Cargo.lock`, and move the `Unreleased` entries of
   `CHANGELOG.md` to a `## [X.Y.Z] - YYYY-MM-DD` section. Update the links at the end.
2. Push `main` and wait for CI.
3. Push the tag `vX.Y.Z`. `release.yml` checks the manifest version and the dated
   changelog section against it, runs the tests and publishes to crates.io.
