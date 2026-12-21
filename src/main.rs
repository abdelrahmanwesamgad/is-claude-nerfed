use is_claude_nerfed::*;
use std::path::PathBuf;

const HELP: &str = "is-claude-nerfed: compare your last 7 days of Claude Code sessions with the previous 30, from local logs only

USAGE: is-claude-nerfed [--projects-dir DIR] [--json] [--today YYYY-MM-DD]

  --projects-dir DIR   logs location (default ~/.claude/projects)
  --json               machine-readable output
  --today DATE         end of the recent window (default: today, UTC)

Read-only. No network. Prints counts and ratios only, never message text or paths.";

fn fmt(v: Option<f64>) -> String {
    v.map_or("-".into(), |x| if x.abs() >= 100.0 { format!("{x:.0}") } else { format!("{x:.2}") })
}

fn main() {
    let (mut dir, mut json, mut today) = (None, false, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--json" => json = true,
            "--projects-dir" => dir = args.next().map(PathBuf::from),
            "--today" => today = args.next().and_then(|s| parse_day(&s)),
            "-h" | "--help" => return println!("{HELP}"),
            _ => return fail(&format!("unknown argument: {a}\n\n{HELP}")),
        }
    }
    let dir = dir.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude/projects")));
    let Some(dir) = dir else { return fail("cannot find a projects dir; pass --projects-dir") };
    let today = today.unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86400)
    });
    let st = match load(&dir) {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot read {}: {e}", dir.display())),
    };
    let r = report(&st, today);
    if json {
        return println!("{}", serde_json::to_string_pretty(&r.to_json(&st)).unwrap());
    }
    println!("is-claude-nerfed");
    println!("recent   {} .. {} (7 days)", fmt_day(today - 6), fmt_day(today));
    println!("baseline {} .. {} (30 days)", fmt_day(today - 36), fmt_day(today - 7));
    println!("sessions: recent {}, baseline {} (need {MIN_SESSIONS}+ in each window for a verdict)", r.recent.sessions.len(), r.base.sessions.len());
    if !r.allowed {
        println!("NO VERDICT: too few sessions. Numbers below are shown for reference only.");
    }
    println!();
    println!("{:<27}{:>9}{:>10}   {:<16}(samples recent/baseline)", "metric", "recent", "baseline", "verdict");
    for m in &r.metrics {
        println!("{:<27}{:>9}{:>10}   {:<16}({}/{})", m.name, fmt(m.recent), fmt(m.base), m.verdict(r.allowed), m.n_recent, m.n_base);
        println!("  {}{}{}", m.unit, if m.note.is_empty() { "" } else { "; " }, m.note);
    }
    let top = |a: &Agg| {
        let t: u64 = a.models.values().sum();
        let mut v: Vec<_> = a.models.iter().collect();
        v.sort_by(|x, y| y.1.cmp(x.1));
        v.iter().take(3).map(|(k, n)| format!("{k} {:.0}%", **n as f64 * 100.0 / t as f64)).collect::<Vec<_>>().join(", ")
    };
    println!("{:<27}{:>9}   {}", "model mix shift", r.shift.map_or("-".into(), |s| format!("{:.0} pp", s * 100.0)), r.model_verdict());
    println!("  recent:   {}\n  baseline: {}", top(&r.recent), top(&r.base));
    if r.recent.think_blocks > 0 && r.recent.think_visible == 0 {
        println!("\nThinking text is redacted in your recent logs: thinking length cannot be measured, only the signature proxy.");
    }
    println!("\n{CAVEAT}");
}

fn fail(msg: &str) {
    eprintln!("{msg}");
    std::process::exit(2);
}
