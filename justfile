# Video editor task runner. Every workflow starts here: never call cargo or gradle directly,
# add or fix a recipe instead. A recipe body is one command; anything with a pipe, `&&`,
# a loop or a branch goes in scripts/<recipe>.sh, called with "$@".

set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments

[doc("List recipes")]
@default:
    just --list --unsorted

[group("setup")]
[doc("Install the agent skills in apm.yml and .apm/skills into .claude/skills and .agents/skills")]
install-skills *args:
    uvx --from apm-cli==0.40.2 apm install {{args}}

[group("dev")]
[doc("Run the desktop app: just run, or just run path/to/project")]
run *args:
    cargo run --profile live -p editor-desktop -- "$@"

[group("check")]
[doc("Format the code")]
fmt:
    cargo fmt --all

[group("check")]
[doc("Type-check everything")]
check:
    cargo check --workspace --all-targets

[group("check")]
[doc("Lint everything; a warning is an error")]
lint:
    cargo clippy --workspace --all-targets -- -D warnings

[group("check")]
[doc("Run the tests")]
test *args:
    cargo test --workspace "$@"

[group("check")]
[doc("Check the formatting")]
fmt-check:
    cargo fmt --all --check

[group("check")]
[doc("What CI runs: formatting, lints and tests")]
verify: fmt-check lint test
