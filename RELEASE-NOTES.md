# v0.1.7

## Privacy: older versions printed your AWS account number

**Affected: every release from v0.1.0 to v0.1.6.**

If your model id is an Amazon Bedrock ARN (`arn:aws:bedrock:REGION:ACCOUNT-ID:...`), these versions printed the whole id, including the 12-digit AWS account number:

- in the normal output, on the "model mix" lines
- in `--json`, under `model_mix` and `days`

The `--card` SVG kept only the part after the last `/`, so a card made from an ARN that has a `/` does not show the account number.

**What to do:** check anything you pasted or posted publicly (screenshots, issues, chats, gists, CI logs) and remove the account number. Then update to v0.1.7, which keeps only the part after the last `/`.

## Other fixes

- A named pipe or a link to a device (such as `/dev/zero`) named `*.jsonl` in the log folder made it hang or abort. It is now skipped and counted as not read.
- An argument that is not UTF-8 made it panic.
- `--card` with a `.jsonl` path and `--force` could overwrite a log file. It is now refused.
- Large log files use much less memory. A synthetic 500 MB file went from 1.7 GB to 87 MB; one with very many small records went from 2.5 GB and 61 s to 518 MB and 9.5 s.
- An empty or wrong folder, old logs only, or records dated in the future now get a message that says so.
- Cut-off and binary lines are counted as broken lines instead of being skipped silently.
- Passing a file to `--projects-dir` gives a plain error.
- Error messages show your home folder as `~`, so a pasted error does not carry your user name.
