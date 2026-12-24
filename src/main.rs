use is_claude_nerfed::*;
use std::io::Write;
use std::path::{Path, PathBuf};

// std's print macros panic when the reader is gone (`| head`); losing the rest of the text is fine, crashing is not.
macro_rules! println { ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!("{}\n", format_args!($($t)*))); }} }
macro_rules! eprintln { ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", format_args!($($t)*))); }} }

const HELP: &str = "is-claude-nerfed: compare your last 7 days of Claude Code sessions with the previous 30, from local logs only

USAGE: is-claude-nerfed [--projects-dir DIR] [--json] [--today YYYY-MM-DD]
                        [--card FILE.svg [--force]]

  --projects-dir DIR   logs location (default ~/.claude/projects)
  --json               machine-readable output
  --today DATE         end of the recent window (default: today, UTC)
  --card FILE.svg      also write a shareable summary card (aggregates only)
  --force              let --card overwrite an existing file

Writes nothing except the --card file. No network. Prints counts and ratios only, never message text or paths.";

fn main() {
    let (mut dir, mut json, mut today) = (None, false, None);
    let (mut card, mut force) = (None, false);
    // args_os: std::env::args panics on a file name that is not UTF-8
    let mut args = std::env::args_os().skip(1);
    let flag = |p: &std::ffi::OsString| p.to_string_lossy().starts_with("--");
    while let Some(a) = args.next() {
        let a = a.to_string_lossy();
        match a.as_ref() {
            "--json" => json = true,
            "--force" => force = true,
            "--card" => match args.next().filter(|p| !flag(p)) {
                // logs are only ever read, even with --force
                Some(p) if Path::new(&p).extension().is_some_and(|x| x.eq_ignore_ascii_case("jsonl")) => return fail("--card will not write over a .jsonl log file; name the card something.svg"),
                Some(p) => card = Some(PathBuf::from(p)),
                None => return fail("--card needs a file path"),
            },
            "--projects-dir" => match args.next().filter(|p| !flag(p)) {
                Some(p) => dir = Some(PathBuf::from(p)),
                None => return fail("--projects-dir needs a directory"),
            },
            "--today" => match args.next().and_then(|s| s.into_string().ok()).filter(|s| s.len() == 10).and_then(|s| parse_day(&s)) {
                Some(d) => today = Some(d),
                None => return fail("--today needs a real date like 2026-12-22"),
            },
            "-V" | "--version" => return println!("is-claude-nerfed {}", env!("CARGO_PKG_VERSION")),
            "-h" | "--help" => return println!("{HELP}"),
            _ => return fail(&format!("unknown argument: {a}\n\n{HELP}")),
        }
    }
    let dir = dir.or_else(|| {
        let claude = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from);
        Some(claude.or_else(|| Some(std::env::home_dir()?.join(".claude")))?.join("projects"))
    });
    let Some(dir) = dir else { return fail("cannot find a projects dir; pass --projects-dir") };
    let today = today.unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86400)
    });
    let st = match load(&dir) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return fail(&format!("no Claude Code logs at {}\nUse Claude Code on this computer first, or pass --projects-dir if your logs are somewhere else.", tilde(&dir)))
        }
        Err(_) if dir.is_file() => return fail(&format!("{} is a file; --projects-dir needs the folder that holds the logs", tilde(&dir))),
        Err(e) => return fail(&format!("cannot read {}: {e}", tilde(&dir))),
    };
    let r = report(&st, today);
    if let Some(p) = card {
        let mut o = std::fs::OpenOptions::new();
        o.write(true);
        if force {
            o.create(true).truncate(true);
        } else {
            o.create_new(true);
        }
        match o.open(&p).and_then(|mut f| f.write_all(r.to_svg().as_bytes())) {
            Ok(()) => eprintln!("card written to {}", tilde(&p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return fail(&format!("{} exists; pass --force to overwrite", tilde(&p))),
            Err(e) => return fail(&format!("cannot write {}: {e}", tilde(&p))),
        }
    }
    if json {
        return println!("{}", serde_json::to_string_pretty(&r.to_json(&st)).unwrap());
    }
    println!("is-claude-nerfed");
    println!("recent   {} .. {} (7 days)", fmt_day(today - 6), fmt_day(today));
    println!("baseline {} .. {} ({} days with logs)", fmt_day(today - 36), fmt_day(today - 7), st.days.range(today - 36..=today - 7).count());
    println!("sessions: recent {}, baseline {} (need {MIN_SESSIONS}+ in each window for a verdict)", r.recent.sessions.len(), r.base.sessions.len());
    println!("logs: {} files", st.files);
    if st.unreadable + st.bad_lines as usize > 0 {
        println!("NOT COUNTED: {} files or folders that could not be read, {} broken lines", st.unreadable, st.bad_lines);
    }
    match (st.days.keys().next(), st.days.keys().next_back()) {
        (None, _) => println!("NO DATA: no Claude Code session records found. --projects-dir should be the `projects` folder inside your Claude folder (default ~/.claude/projects)."),
        (Some(&first), Some(&last)) => {
            if st.days.range(today - 36..=today).next().is_none() {
                println!("NO DATA in these windows: your logs run from {} to {}.", fmt_day(first), fmt_day(last));
            }
            if last > today {
                println!("NOT COUNTED: records dated after {} (latest {}). Check your computer's clock or --today.", fmt_day(today), fmt_day(last));
            }
        }
        _ => {}
    }
    if !r.allowed {
        println!("NO VERDICT: too few sessions. Numbers below are shown for reference only.");
    }
    println!("");
    println!("{:<27}{:>9}{:>10}   {:<16}(samples recent/baseline)", "metric", "recent", "baseline", "verdict");
    for m in &r.metrics {
        println!("{:<27}{:>9}{:>10}   {:<16}({}/{})", m.name, fmt(m.recent), fmt(m.base), m.verdict(r.allowed), m.n_recent, m.n_base);
        println!("  {}{}{}", m.unit, if m.note.is_empty() { "" } else { "; " }, m.note);
    }
    let top = |a: &Agg| top_models(a).iter().map(|(k, p)| format!("{k} {p:.0}%")).collect::<Vec<_>>().join(", ");
    println!("{:<27}{:>9}   {}", "model mix shift", r.shift.map_or("-".into(), |s| format!("{:.0} pp", s * 100.0)), r.model_verdict());
    println!("  recent:   {}\n  baseline: {}", top(&r.recent), top(&r.base));
    if r.recent.think_blocks > 0 && r.recent.think_visible == 0 {
        println!("\nThinking text is redacted in your recent logs: thinking length cannot be measured, only the signature proxy.");
    }
    println!("\n{CAVEAT}");
}

/// Error messages get pasted into bug reports: no user name in them.
fn tilde(p: &Path) -> String {
    match std::env::home_dir().filter(|h| h.parent().is_some()).and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => p.display().to_string(),
    }
}

fn fail(msg: &str) {
    eprintln!("{msg}");
    std::process::exit(2);
}
