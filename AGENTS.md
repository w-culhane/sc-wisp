# AGENTS.md

## Project Overview

<TODO>

## Build, Test & Lint Commands

Use the Nix devShell when `cargo`/`rustc` are not on the host `PATH`:

```bash
# Format, test, and lint the full workspace
nix develop --command sh -c 'cargo fmt --check && cargo test --workspace && cargo clippy --workspace --all-targets'

# Run ignored integration tests (requires mksquashfs, squashfuse, fuse-overlayfs, bwrap, rest-server; all in the devShell)
nix develop --command cargo test --workspace -- --ignored

# Nix packaging & module checks (remember to `git add` new files first)
nix flake show
nix build --no-link .#soltra .#soltra-server
nix flake check
```

## Architecture & Conventions

<TODO>

## Git & Workflow Preferences

- Make small, focused commits with concise imperative messages.
- Include a `Co-Authored-By:` trailer citing the AI model/agent on commits you
  author. Ensure you accurately cite the specific model version.
- Run formatting, tests, and clippy before committing Rust changes; validate
  Nix builds/evals before committing Nix changes.
