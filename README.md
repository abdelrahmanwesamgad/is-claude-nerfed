# is-claude-nerfed

Compares your last 7 days of Claude Code sessions with the 30 days before, using only your own local session logs (`~/.claude/projects/**/*.jsonl`). It prints a verdict card per metric (up, down, flat) with the real numbers and sample sizes. One Rust binary, one dependency (`serde_json`), no network code.

Status: v0.1, tested on macOS only, against the log schema of one Claude Code install (Dec 2026). Not published anywhere; build from source.

## Run

```console
$ is-claude-nerfed                       # reads ~/.claude/projects
$ is-claude-nerfed --json                # same data, machine-readable, plus per-day counts
$ is-claude-nerfed --projects-dir DIR    # other log location (used by the tests)
$ is-claude-nerfed --today 2026-12-22    # end of the recent window (default: today, UTC)
```

Read-only: it opens log files for reading and writes only to stdout. It prints counts and ratios, never message text, prompts or file paths (paths are hashed in memory to match Reads with Edits).

## What it measures

Windows: recent = last 7 days, baseline = the 30 days before that (UTC days). Values are pooled over the window, not averages of daily ratios.

| Metric | Definition |
|---|---|
| model mix | share of assistant messages per `message.model`; "changed" when the shift (total variation distance) is over 10 points |
| thinking text visible | share of `thinking` blocks that carry text. 0 means thinking is redacted in your logs |
| thinking text length | mean characters per visible thinking block; unavailable when text is redacted |
| thinking signature length | mean `signature` length per thinking block. A proxy for thinking size that works when text is redacted; that link is an assumption, not verified |
| read-before-edit | (Read + Grep + Glob calls) / (Edit + Write + MultiEdit + NotebookEdit calls) |
| blind-edit rate | Edit/MultiEdit/NotebookEdit calls on a file with no earlier Read of that path in the same log file and session. Write is excluded because it can create files |
| retry loops | per 100 tool calls; a loop is 3 identical consecutive calls (same tool, same input) in a session |
| sessions per day, turns per session | context only; turns are user prompts that are not tool results or sub-agent traffic |

Verdict rule: "flat" if the change is within a fixed threshold (10% to 25% relative, per metric), otherwise up or down. A metric with too few samples says so instead of a direction. With fewer than 20 sessions in either window there are no verdicts at all, only numbers.

## What it cannot tell you

- Whether the model got worse. These are behavior proxies. A different task mix (new repo, more refactors, more exploration) moves every one of them. The card always says this.
- Anything about quality of the answers. It does not read content.
- Thinking depth, when thinking is redacted (empty text, signature only). On the logs this was built against, over 90% of thinking blocks were like that, so thinking length is mostly "unavailable" and the signature proxy is all there is.
- Reasoning effort settings, token counts or cost. They are not used.
- Read-before-edit and blind-edit numbers are sensitive to how you work: Reads done in an earlier (resumed) session, or through Bash, are not seen. In the author's logs about half of Edit calls had no earlier Read in the same file; only a minority of those had an error result, so do not read a high blind-edit rate as an error rate.
- Retry loops include legitimate repeats (polling, scheduled wake-ups).
- Sub-agent logs are included in tool counts and judged against their own reads.
- Codex logs, Windows paths and other log layouts are not supported. The pre-filter and schema are specific to Claude Code's current JSONL; unknown record types are ignored, but a changed schema can silently give zeros.

## Install from source

```console
$ git clone <this folder>   # or copy it
$ cargo build --release
$ ./target/release/is-claude-nerfed
```

Runtime is dominated by reading logs: about 40 s cold for roughly 1,300 files on the author's Mac.

## Tests

`cargo test` runs unit tests for the parser and every metric on synthetic lines, and CLI tests on generated fixtures, including a check that no prompt text, file path or project name appears in the output. No real logs are in the repo.

## License

MIT
