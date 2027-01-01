# Handbook

How we work. What must hold is in [RULES.md](RULES.md); how yon works is in [docs/design.md](docs/design.md).

## Stages

Each stage ends with an answer, not a date.

| Stage | Done when |
|---|---|
| 1. Design | Done: no [open question](docs/design.md#open-questions) blocks code |
| 2. Prove the transport | [Done](docs/research.md#transport-experiment) on good real links and simulated bad ones. Left: a bad real link, such as a phone hotspot |
| 3. Prove the feel | Done with the [demo](poc/demo/README.md): on a real 260 ms link it felt much snappier than SSH. Left: a bad mobile link |
| 4. Build it | The steps in [docs/plan.md](docs/plan.md) |

Until the security review, run `yond` only where a firewall or VPN limits who can reach it.

## Experiments

`poc/` holds throwaway code that answers a question. Product code never imports it.

```sh
poc/run.sh              # list the experiments
poc/run.sh record       # record the standard workloads
poc/run.sh wire         # compare ssh, ssh -C and mosh
poc/remote.sh HOST      # test the transport against a real machine
```

Recordings contain whatever was on screen. They stay in `poc/out/`, which git ignores. Do not commit or share them.

Put results in [docs/research.md](docs/research.md) with their limits, including results that go against the design.

## Testing

Three levels, cheapest first:

1. **Replay:** feed recorded sessions through the encoder and check that both screens match. Runs on every change.
2. **Simulated links:** `tc netem` in a network namespace, with fixed delay and loss. Runs on every change and gives comparable numbers. Always includes the satellite profile: 600 ms round trip, 5% loss, 64 kbit/s, and a 30-second outage while typing.
3. **Real links:** servers at different distances, and a phone hotspot. Runs before a release. Record the date, route and round-trip time.

Report the median, p95 and p99. A median hides exactly the stalls this project is about.

```sh
cargo build --release && cargo test --release          # everything; also replays your recordings if there are any
SEEDS=60000 cargo test --release --test bad_link       # the same with many more random programs, about 3 minutes
cd crates/screen && cargo fuzz run program_output      # or server_updates, messages; needs cargo-fuzz and nightly Rust
python3 tests/same_terminal.py                         # leaves the same terminal behind as running directly; needs tmux
packaging/build.sh                                     # packages for this kind of processor; needed by the next one
tests/service.sh debian                                # systemd in Docker, also ubuntu, arch, fedora. Needs cc and PAM headers
tests/moving.sh poc/out/venv/bin/python                # another network, and a server that restarts or crashes
tests/moving.sh poc/out/venv/bin/python tunnels.py     # tunnels and a lent SSH agent, through the same
tests/traffic.sh poc/out/venv/bin/python               # bytes for typing, a progress bar and an animation
cargo audit                                            # known holes in libraries; exceptions are in .cargo/audit.toml
cd poc/out && ../feel.sh yon cmds "delay 133ms"      # typing over a simulated link; also: tab, nano, vim, outage, flood, password
```

`tests/windows*.py` run on Windows only, in CI, in a real console: the client with a server in WSL, the server for one account, and the service with accounts that it makes. They change the machine, so they refuse to run anywhere but on a GitHub-hosted runner. There they use their own settings folders, end only their own processes, and remove what they made; the last needs an administrator, and refuses if yon is already installed. A job that is killed from outside cannot clean up, which is why the runner must be a throwaway one.

CI runs the workspace tests and tries packages on Debian, Ubuntu, Fedora and Arch. Scheduled and manual runs also exercise the three fuzz targets. Run the simulated links and tmux comparisons locally.

## Releasing

Change the version in `Cargo.toml` and the Linux and Windows installation examples in `README.md`, commit, and push a tag such as `v0.1.0`. CI builds everything, tries the client on a Mac, and makes a draft release. Look at it, then publish.

## Decisions

1. Write the question under [open questions](docs/design.md#open-questions).
2. If a measurement can settle it, measure.
3. Move the answer into the design, with its reason and what would change our mind.

## Commits

Keep one purpose per commit. Update the docs in the same commit as the behaviour they describe. Never commit host names, keys or recordings.
