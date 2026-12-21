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

fn run(dir: &Path, extra: &[&str]) -> Output {
    Command::new(EXE).args(["--projects-dir", dir.to_str().unwrap(), "--today", TODAY]).args(extra).output().unwrap()
}

fn fixture(recent: usize, base: usize) -> tempfile::TempDir {
    let d = tempdir().unwrap();
    for i in 0..recent {
        session(d.path(), i, "2026-12-20", "model-new", 1);
    }
    for i in 0..base {
        session(d.path(), 1000 + i, "2026-12-01", "model-old", 3);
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
