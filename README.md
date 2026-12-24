# is-claude-nerfed

**Does Claude Code feel worse this week? Check it against your own logs.** It compares your last 7 days of Claude Code sessions with the 30 days before: how often it edits files it never read, how often it repeats the same failing call, how much it thinks. Each one gets up, down, flat or "could be chance", with the real numbers.

![Example card made from synthetic data](docs/example-card.svg)

(Example data, not anyone's real numbers.)

Your logs never leave your machine: there is no network code, and it prints counts and model names only, never prompts or file paths. One Rust binary, one dependency (`serde_json`). macOS, Linux and Windows.

## Install

With [Homebrew](https://brew.sh), on macOS or Linux (x86_64):

```bash
brew install abdelrahmanwesamgad/tap/is-claude-nerfed
```

Without Homebrew, macOS, or Linux on x86_64 (checks the download against its published checksum):

```bash
t=$(uname -m | sed s/arm64/aarch64/)-$([ "$(uname)" = Darwin ] && echo apple-darwin || echo unknown-linux-musl)
curl -fsSL --remote-name-all https://github.com/abdelrahmanwesamgad/is-claude-nerfed/releases/latest/download/is-claude-nerfed-$t.tar.gz{,.sha256}
shasum -a 256 -c is-claude-nerfed-$t.tar.gz.sha256 && tar -xzf is-claude-nerfed-$t.tar.gz && ./is-claude-nerfed --version
```

Then put it on your PATH, so `is-claude-nerfed` works from any folder:

```bash
sudo mkdir -p /usr/local/bin && sudo mv is-claude-nerfed /usr/local/bin/
```

Windows (PowerShell):

```powershell
$f = "is-claude-nerfed-x86_64-pc-windows-gnu.tar.gz"
curl.exe -fsSLO "https://github.com/abdelrahmanwesamgad/is-claude-nerfed/releases/latest/download/$f" -O "https://github.com/abdelrahmanwesamgad/is-claude-nerfed/releases/latest/download/$f.sha256"
if ((Get-FileHash $f).Hash -eq (Get-Content "$f.sha256").Split(" ")[0]) { tar -xzf $f; .\is-claude-nerfed.exe --version } else { "checksum does not match" }
```

Run it from that folder as `.\is-claude-nerfed.exe`, or move it to a folder on your PATH.

With [Rust](https://rustup.rs), on any of them:

```bash
cargo install --locked --git https://github.com/abdelrahmanwesamgad/is-claude-nerfed
```

## Run

```console
$ is-claude-nerfed                       # reads ~/.claude/projects (or CLAUDE_CONFIG_DIR)
$ is-claude-nerfed --json                # same data, machine-readable, plus per-day counts
$ is-claude-nerfed --projects-dir DIR    # other log location (used by the tests)
$ is-claude-nerfed --today 2026-12-22    # end of the recent window (default: today, UTC)
$ is-claude-nerfed --card card.svg       # also write a shareable SVG card (--force to overwrite)
```

Log files are only opened for reading. Output goes to stdout and stderr, with one exception: `--card FILE.svg` writes that one file, and refuses to overwrite an existing one unless `--force` is given. The output is counts, ratios and model ids, never message text, prompts or file paths (paths are hashed in memory to match Reads with Edits).

Files or folders that cannot be read and broken log lines are counted and shown, never skipped silently.

## Summary card

`--card` writes a 1200x630 SVG with the date windows, session counts, five metrics (recent vs baseline, up/down/flat), model mix and the task-mix caveat. With fewer than 20 sessions in either window it says so and shows no verdicts. It holds aggregates only, but look at it before you share it: session counts and model ids are about you.

This card is **example data** from synthetic logs, not anyone's real numbers:

![Example card made from synthetic data](docs/example-card.svg)

## What it measures

Windows: recent = last 7 days, baseline = the 30 days before that (UTC days). Values are pooled over the window, not averages of daily ratios.

| Metric | Definition |
|---|---|
| model mix | share of assistant messages per `message.model`; "changed" when the shift (total variation distance) is over 10 points |
| thinking text visible | share of `thinking` blocks that carry text. 0 means thinking is redacted in your logs |
| thinking text length | mean characters per visible thinking block; unavailable when text is redacted |
| thinking signature length | mean `signature` length per thinking block. A proxy for thinking size that works when text is redacted; that link is an assumption, not verified |
| read-before-edit | (Read + Grep + Glob calls) / (Edit + Write + MultiEdit + NotebookEdit calls) |
| blind-edit rate | Edit/MultiEdit/NotebookEdit calls on a file with no earlier Read or Write of that path in the same log file and session. Write is excluded because it can create files |
| retry loops | per 100 tool calls; a loop is 3 identical consecutive calls (same tool, same input) in a session |
| sessions per day, turns per session | context only; turns are user prompts that are not tool results, sub-agent traffic, records Claude Code writes itself or copies in resumed sessions. The baseline is divided by the days your logs reach back, since Claude Code deletes old logs |

Verdict rule: "flat" if the change is within a fixed threshold (10% to 25% relative, per metric), otherwise up or down. A change must also beat your own day-to-day variation (2.5 standard errors, computed over days), or the card says "could be chance". In 200 simulated users whose behavior did not change, each metric gave a false up or down in at most 5% of runs; version 0.1.1 did in up to 58%. A metric with too few samples says so instead of a direction. With fewer than 20 sessions in either window there are no verdicts at all, only numbers.

## What it cannot tell you

- Whether the model got worse. These are behavior proxies. A different task mix (new repo, more refactors, more exploration) moves every one of them. The card always says this.
- Anything about quality of the answers. It does not read content.
- Thinking depth, when thinking is redacted (empty text, signature only). On the logs this was built against, over 90% of thinking blocks were like that, so thinking length is mostly "unavailable" and the signature proxy is all there is.
- Reasoning effort settings, token counts or cost. They are not used.
- Read-before-edit and blind-edit numbers are sensitive to how you work: Reads done in an earlier (resumed) session, or through Bash, are not seen. Do not read a high blind-edit rate as an error rate.
- Retry loops include legitimate repeats (polling, scheduled wake-ups).
- Sub-agent logs are included in tool counts and judged against their own reads.
- Codex logs and other log layouts are not supported. Built and checked against the logs of one Claude Code install (macOS, Dec 2026); on Windows only the tests have run, not real logs. The pre-filter and schema are specific to Claude Code's current JSONL; unknown record types are ignored, but a changed schema can silently give zeros.

## Speed

Runtime is dominated by reading logs, which are parsed on all cores. On the author's 10-core Mac (about 1,300 files, 4.9 GB) a run takes about 4 to 5 s, against 13 to 21 s for the earlier single-threaded loader, measured on a busy machine. Peak memory is higher than before (about 0.6 GB against 0.1 GB).

## Tests

`cargo test` runs unit tests for the parser and every metric on synthetic lines, and CLI tests on generated fixtures, including a check that no prompt text, file path or project name appears in the output. No real logs are in the repo.

## License

is-claude-nerfed is free to use, change and share, but not to sell. The code is public. The exact terms are the MIT License plus the Commons Clause, in [LICENSE](LICENSE). Versions up to commit d25f288 (release v0.1.5) were under the plain MIT License and stay that way.
