use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

const EXE: &str = env!("CARGO_BIN_EXE_is-claude-nerfed");
const TODAY: &str = "2026-12-22";

/// One synthetic session on `day`: a prompt, a thinking block, a Read and an Edit.
fn session(dir: &Path, n: usize, day: &str, model: &str, reads: usize) {
    let ts = format!("{day}T10:00:00.000Z");
    let mut l = vec![format!(r#"{{"type":"user","timestamp":"{ts}","sessionId":"s{n}","message":{{"content":"SECRET PROMPT TEXT"}}}}"#)];
    let mut blocks = vec![r#"{"type":"thinking","thinking":"","signature":"sigsigsig"}"#.to_string()];
    for i in 0..reads {
        blocks.push(format!(r#"{{"type":"tool_use","id":"r{n}-{i}","name":"Read","input":{{"file_path":"/private/secret-{i}.rs"}}}}"#));
    }
    for k in 0..2 {
        blocks.push(format!(r#"{{"type":"tool_use","id":"e{n}-{k}","name":"Edit","input":{{"file_path":"/private/secret-0.rs"}}}}"#));
    }
    blocks.push(r#"{"type":"thinking","thinking":"","signature":"sigsigsig2"}"#.to_string());
    l.push(format!(r#"{{"type":"assistant","timestamp":"{ts}","sessionId":"s{n}","message":{{"id":"m{n}","model":"{model}","content":[{}]}}}}"#, blocks.join(",")));
    let p = dir.join("proj-private-name");
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join(format!("{n}.jsonl")), l.join("\n")).unwrap();
}

#[test]
fn finds_the_logs_without_being_told_where() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".claude/projects")).unwrap();
    let out = |k: &str, v: &Path| Command::new(EXE).env_remove("CLAUDE_CONFIG_DIR").env(k, v).output().unwrap().status.success();
    assert!(out(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, home.path()));
    assert!(out("CLAUDE_CONFIG_DIR", &home.path().join(".claude")));
    assert!(!out("CLAUDE_CONFIG_DIR", &home.path().join("missing")));
}

fn run(dir: &Path, extra: &[&str]) -> Output {
    Command::new(EXE).args(["--projects-dir", dir.to_str().unwrap(), "--today", TODAY]).args(extra).output().unwrap()
}

fn fixture(recent: usize, base: usize) -> tempfile::TempDir {
    let d = tempdir().unwrap();
    for i in 0..recent {
        session(d.path(), i, &format!("2026-12-{}", 17 + i % 4), "model-new", 1);
    }
    for i in 0..base {
        session(d.path(), 1000 + i, &format!("2026-12-0{}", 1 + i % 4), "model-old", 3);
    }
    d
}

#[test]
fn refuses_verdict_with_too_few_sessions() {
    let d = fixture(5, 30);
    let o = run(d.path(), &[]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success());
    assert!(out.contains("NO VERDICT"), "{out}");
    assert!(out.contains("recent 5, baseline 30"));
    assert!(!out.contains(" up ") && !out.contains(" down "), "{out}");
}

#[test]
fn verdicts_and_caveat_with_enough_sessions() {
    let d = fixture(25, 40);
    let out = String::from_utf8_lossy(&run(d.path(), &[]).stdout).to_string();
    assert!(!out.contains("NO VERDICT"), "{out}");
    let line = |name: &str| out.lines().find(|l| l.starts_with(name)).unwrap().to_string();
    assert!(line("read-before-edit").contains("down"), "{out}");
    assert!(line("model mix shift").contains("changed"));
    assert!(out.contains("different task mix"));
    assert!(out.contains("redacted"), "redaction note missing: {out}");
}

#[test]
fn json_output_has_numbers_and_no_private_text() {
    let d = fixture(25, 40);
    let o = run(d.path(), &["--json"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["sessions"]["recent"], 25);
    assert_eq!(v["verdicts_allowed"], true);
    assert!(v["metrics"].as_array().unwrap().len() >= 8);
    for private in ["SECRET PROMPT", "secret-0", "proj-private-name"] {
        assert!(!out.contains(private), "leaked {private}");
    }
}

#[test]
fn missing_dir_fails_cleanly_and_nothing_is_written() {
    let d = tempdir().unwrap();
    let o = run(&d.path().join("nope"), &[]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
}

fn card(d: &Path, path: &Path, extra: &[&str]) -> Output {
    let mut a = vec!["--card", path.to_str().unwrap()];
    a.extend(extra);
    run(d, &a)
}

#[test]
fn card_has_verdicts_caveat_and_no_private_text() {
    let d = fixture(25, 40);
    let out = tempdir().unwrap();
    let p = out.path().join("c.svg");
    assert!(card(d.path(), &p, &[]).status.success());
    let svg = fs::read_to_string(&p).unwrap();
    for want in ["is-claude-nerfed", ">down<", ">changed<", "different task mix", "25 sessions", "40 sessions", "model-new 100%"] {
        assert!(svg.contains(want), "missing {want}: {svg}");
    }
    for private in ["SECRET PROMPT", "secret-0", "proj-private-name", "/private", d.path().to_str().unwrap()] {
        assert!(!svg.contains(private), "leaked {private}");
    }
}

#[test]
fn card_with_too_few_sessions_shows_no_verdicts() {
    let d = fixture(5, 30);
    let out = tempdir().unwrap();
    let p = out.path().join("c.svg");
    assert!(card(d.path(), &p, &[]).status.success());
    let svg = fs::read_to_string(&p).unwrap();
    assert!(svg.contains("no verdicts"), "{svg}");
    for v in [">up<", ">down<", ">flat<", ">changed<", ">change<"] {
        assert!(!svg.contains(v), "verdict {v}: {svg}");
    }
}

#[test]
fn card_refuses_to_overwrite_without_force() {
    let d = fixture(1, 1);
    let out = tempdir().unwrap();
    let p = out.path().join("c.svg");
    fs::write(&p, "keep").unwrap();
    assert_eq!(card(d.path(), &p, &[]).status.code(), Some(2));
    assert_eq!(fs::read_to_string(&p).unwrap(), "keep");
    assert!(card(d.path(), &p, &["--force"]).status.success());
    assert!(fs::read_to_string(&p).unwrap().starts_with("<svg"));
    assert_eq!(run(d.path(), &["--card"]).status.code(), Some(2));
}

/// Threaded loading must keep file order: a record duplicated across files counts for the first file only.
#[test]
fn many_files_load_deterministically_with_cross_file_duplicates() {
    let d = fixture(40, 60);
    let dup = fs::read_to_string(d.path().join("proj-private-name/0.jsonl")).unwrap();
    for i in 0..30 {
        fs::write(d.path().join(format!("proj-private-name/dup{i}.jsonl")), &dup).unwrap();
    }
    let st = is_claude_nerfed::load(d.path()).unwrap();
    let mut one = is_claude_nerfed::State::default();
    for f in is_claude_nerfed::jsonl_files(d.path()).0 {
        one.scope += 1;
        one.files += 1;
        fs::read_to_string(f).unwrap().lines().for_each(|l| one.ingest(l));
    }
    let t = is_claude_nerfed::parse_day(TODAY).unwrap();
    assert_eq!(is_claude_nerfed::report(&st, t).to_json(&st), is_claude_nerfed::report(&one, t).to_json(&one));
    assert_eq!((st.lines, st.bad_lines), (one.lines, one.bad_lines));
}

#[test]
fn bad_arguments_are_errors_not_defaults() {
    let d = fixture(1, 0);
    let dir = d.path().to_str().unwrap();
    for args in [&["--today", "banana"][..], &["--today", "2026-02-30"], &["--today"], &["--today", "2026-12-22x"], &["--projects-dir"], &["--projects-dir", "--json"]] {
        let o = Command::new(EXE).args(["--projects-dir", dir]).args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(o.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn model_id_cannot_send_terminal_escapes() {
    let d = tempdir().unwrap();
    session(d.path(), 1, "2026-12-20", r"x\u001b[31mRED", 1);
    let out = run(d.path(), &[]).stdout;
    assert!(!out.contains(&0x1b));
    assert!(String::from_utf8_lossy(&out).contains("x?[31mRED"));
}

#[cfg(unix)]
#[test]
fn link_loops_end_and_count_each_file_once() {
    let d = fixture(3, 0);
    for l in ["l1", "l2", "proj-private-name/l3"] {
        std::os::unix::fs::symlink(d.path(), d.path().join(l)).unwrap();
    }
    let out = String::from_utf8(run(d.path(), &[]).stdout).unwrap();
    assert!(out.contains("logs: 3 files"), "{out}");
}

#[cfg(unix)]
#[test]
fn unread_files_and_broken_lines_are_reported() {
    use std::os::unix::fs::PermissionsExt;
    let d = fixture(3, 0);
    let p = d.path().join("proj-private-name");
    fs::write(p.join("x.jsonl"), "{\"type\":\"user\" broken\n").unwrap();
    fs::set_permissions(p.join("1.jsonl"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(p.join("1.jsonl")).is_ok() {
        return; // root reads everything
    }
    let out = String::from_utf8(run(d.path(), &[]).stdout).unwrap();
    assert!(out.contains("NOT COUNTED: 1 files or folders that could not be read, 1 broken lines"), "{out}");
}

#[test]
fn missing_logs_say_what_to_do() {
    let d = tempfile::tempdir().unwrap();
    let o = Command::new(EXE).arg("--projects-dir").arg(d.path().join("none")).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.code() == Some(2) && err.contains("no Claude Code logs at") && err.contains("--projects-dir"), "{err}");
}

#[cfg(unix)]
#[test]
fn pipes_and_devices_named_like_logs_are_skipped_not_read() {
    let d = fixture(1, 0);
    assert!(Command::new("mkfifo").arg(d.path().join("pipe.jsonl")).status().unwrap().success());
    std::os::unix::fs::symlink("/dev/zero", d.path().join("zero.jsonl")).unwrap();
    let o = run(d.path(), &[]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && out.contains("NOT COUNTED: 2 files"), "{out}");
}

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(b"bad\xff");
    for args in [&["--projects-dir".as_ref(), bad][..], &[bad], &["--today".as_ref(), bad]] {
        let o = Command::new(EXE).args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

#[test]
fn provider_model_ids_do_not_print_account_numbers_or_paths() {
    let d = tempdir().unwrap();
    session(d.path(), 1, "2026-12-20", "arn:aws:bedrock:us:123456789012:inference-profile/my-model", 1);
    for extra in [&[][..], &["--json"]] {
        let out = String::from_utf8(run(d.path(), extra).stdout).unwrap();
        assert!(out.contains("my-model") && !out.contains("123456789012"), "{out}");
    }
}

#[test]
fn card_never_writes_over_a_log_even_with_force() {
    let d = fixture(1, 0);
    let log = d.path().join("proj-private-name/0.jsonl");
    let before = fs::read(&log).unwrap();
    assert_eq!(card(d.path(), &log, &["--force"]).status.code(), Some(2));
    assert_eq!(fs::read(&log).unwrap(), before);
}

#[test]
fn an_empty_old_or_future_log_folder_says_why_there_is_nothing() {
    let say = |d: &Path| String::from_utf8(run(d, &[]).stdout).unwrap();
    let d = tempdir().unwrap();
    assert!(say(d.path()).contains("NO DATA: no Claude Code session records"));
    session(d.path(), 1, "2025-01-02", "m", 1);
    assert!(say(d.path()).contains("your logs run from 2025-01-02 to 2025-01-02"));
    session(d.path(), 2, "2099-01-01", "m", 1);
    assert!(say(d.path()).contains("records dated after 2026-12-22 (latest 2099-01-01)"));
}

#[test]
fn cut_off_and_binary_lines_are_counted() {
    let d = tempdir().unwrap();
    fs::write(d.path().join("cut.jsonl"), "{\"parentUuid\":\"x\",\"mess").unwrap();
    fs::write(d.path().join("bin.jsonl"), [0u8, 159, 146, 150]).unwrap();
    fs::write(d.path().join("empty.jsonl"), "").unwrap();
    let out = String::from_utf8(run(d.path(), &[]).stdout).unwrap();
    assert!(out.contains("2 broken lines"), "{out}");
}

#[test]
fn a_file_instead_of_a_folder_says_so_and_hides_the_home_dir() {
    let home = tempdir().unwrap();
    fs::write(home.path().join("f"), "x").unwrap();
    let o = Command::new(EXE).env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, home.path()).arg("--projects-dir").arg(home.path().join("f")).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.code() == Some(2) && err.contains("is a file") && !err.contains(home.path().to_str().unwrap()), "{err}");
}

#[test]
fn a_file_bigger_than_one_chunk_is_counted_whole() {
    let d = tempdir().unwrap();
    let pad = "x".repeat(1 << 20);
    let lines: String = (0..20).map(|i| format!("{{\"type\":\"user\",\"timestamp\":\"2026-12-20T00:00:00Z\",\"sessionId\":\"s{i}\",\"message\":{{\"content\":\"{pad}\"}}}}\n")).collect();
    fs::write(d.path().join("big.jsonl"), lines).unwrap();
    let out = String::from_utf8(run(d.path(), &[]).stdout).unwrap();
    assert!(out.contains("sessions: recent 20,"), "{out}");
}
