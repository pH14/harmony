# Contributing to Harmony

Harmony is a Rust project with a root workspace for the CLI and consonance, and
a separate workspace in `dissonance/`. The checked-in toolchain and CI
configuration are the authorities for supported versions and validation
commands.

## Setup

Install Rust with [rustup](https://rustup.rs/). The repository's
`rust-toolchain.toml` selects the project toolchain automatically.

Install the external Cargo tools used by the quality checks:

```sh
scripts/install-quality-tools.sh
```

The standalone harmony-linux SDK build additionally uses the
`x86_64-unknown-none` target:

```sh
rustup target add x86_64-unknown-none
```

Component READMEs describe any platform-specific prerequisites and commands.

## Root workspace

Run the standard checks from the repository root:

```sh
cargo build --all-features
cargo nextest run --all-features
cargo clippy --all-features --all-targets -- -D warnings
python3 scripts/ci_contract.py manifests | while read -r manifest; do
  cargo fmt --manifest-path "$manifest" --all -- --check
done
cargo deny check
```

The pre-push hook runs the fast subset. Each component owns its own bounded
pull request check, and each component's `Analysis` workflow owns its coverage,
Miri, mutation testing and proofs. Whole-crate Miri, coverage and mutation
testing run on a schedule or a manual dispatch, and bounded Miri and proofs also
run on pull requests and pushes where `docs/WORKFLOWS.md` lists them.
[docs/WORKFLOWS.md](docs/WORKFLOWS.md) is the contract, and
`scripts/ci_contract.py` is the registry it describes.
The mutation jobs use cargo-mutants 27.1.0 and round-robin shards; the local
quality-tool installer pins the same version for matching results. A survivor
not in the committed baseline fails the run; `docs/WORKFLOWS.md` describes the
baseline and how to change it.

## dissonance workspace

Run dissonance's checks against its independent manifest:

```sh
cargo fmt --manifest-path dissonance/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path dissonance/Cargo.toml \
  --release --all-features --all-targets -- -D warnings
cargo test --locked --release --manifest-path dissonance/Cargo.toml --all-features
cargo deny --manifest-path dissonance/Cargo.toml check
```

## Documentation and follow-up work

Keep project concepts in `docs/` and component details in the nearest README.
Describe the current system rather than recording the sequence used to build
it. Git commits and pull requests preserve implementation history, while
GitHub issues hold future work.

Agent skills live in `.agents/skills/<name>/`, where Codex finds them. Each
has a symlink at `.claude/skills/<name>` so Claude Code finds the same copy.
