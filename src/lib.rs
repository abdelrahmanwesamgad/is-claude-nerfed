//! Parses Claude Code session logs into per-day counts. Only counts, ratios and
//! hashes are kept: no message text, no file paths, no prompts.
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;

pub const MIN_SESSIONS: usize = 20;

fn h<T: Hash + ?Sized>(t: &T) -> u64 {
    let mut s = DefaultHasher::new();
    t.hash(&mut s);
    s.finish()
}

/// Windows writes the same file as `C:\a` or `c:/a`.
fn hash_path(p: &str) -> u64 {
    if p.as_bytes().get(1) == Some(&b':') { h(p.replace('\\', "/").to_ascii_lowercase().as_str()) } else { h(p) }
}

/// Days since 1970-01-01 (Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

pub fn parse_day(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, m, d) = (s.get(0..4)?.parse().ok()?, s.get(5..7)?.parse().ok()?, s.get(8..10)?.parse().ok()?);
    let day = days_from_civil(y, m, d);
    (civil_from_days(day) == (y, m, d)).then_some(day) // rejects 2026-02-30 and the like
}

pub fn fmt_day(d: i64) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

#[derive(Default, Clone, Debug)]
pub struct Agg {
    pub sessions: HashSet<u64>,
    pub turns: u64,
    pub models: BTreeMap<String, u64>,
    pub think_blocks: u64,
    pub think_visible: u64,
    pub think_text_len: u64,
    pub think_sig_len: u64,
    pub reads: u64,
    pub edits: u64,
    pub edit_checked: u64,
    pub blind_edits: u64,
    pub tool_calls: u64,
    pub retry_loops: u64,
}

impl Agg {
    pub fn merge(&mut self, o: &Agg) {
        self.sessions.extend(&o.sessions);
        for (k, v) in &o.models {
            *self.models.entry(k.clone()).or_default() += v;
        }
        self.turns += o.turns;
        self.think_blocks += o.think_blocks;
        self.think_visible += o.think_visible;
        self.think_text_len += o.think_text_len;
        self.think_sig_len += o.think_sig_len;
        self.reads += o.reads;
        self.edits += o.edits;
        self.edit_checked += o.edit_checked;
        self.blind_edits += o.blind_edits;
        self.tool_calls += o.tool_calls;
        self.retry_loops += o.retry_loops;
    }
}

#[derive(Default)]
struct Sess {
    /// Files whose content the session knows: it read or wrote them.
    known_paths: HashSet<u64>,
    last_call: u64,
    streak: u32,
}

#[derive(Default)]
pub struct State {
    pub days: BTreeMap<i64, Agg>,
    sess: HashMap<u64, Sess>,
    seen: HashSet<u64>,
    pub lines: u64,
    pub bad_lines: u64,
    pub files: usize,
    /// Files and directories that could not be (fully) read.
    pub unreadable: usize,
    /// Per-file scope: read/retry tracking is per (file, session) so a sub-agent's edits
    /// are judged against its own reads, not the parent's.
    pub scope: u64,
}

impl State {
    /// Feed one JSONL line. Unknown record types are ignored.
    pub fn ingest(&mut self, line: &str) {
        if let Some(v) = parse_line(line) {
            self.apply(v);
        }
    }

    /// Order matters (first copy of a duplicated record wins), so this stays on one thread.
    fn apply(&mut self, v: Option<Value>) {
        self.lines += 1;
        let Some(v) = v else {
            self.bad_lines += 1;
            return;
        };
        let Some(day) = v["timestamp"].as_str().and_then(parse_day) else { return };
        let Some(sid) = v["sessionId"].as_str() else { return };
        let sid = h(sid);
        let content = &v["message"]["content"];
        // a resumed or forked session starts with a copy of the earlier records
        let copy = v["uuid"].as_str().is_some_and(|u| !self.first_time("r", u));
        match v["type"].as_str() {
            Some("user") if copy => {}
            Some("user") => {
                // isMeta and isCompactSummary records are written by Claude Code, not typed
                let prompt = ["isSidechain", "isMeta", "isCompactSummary"].iter().all(|k| v[k] != json!(true))
                    && (content.is_string()
                        || content.as_array().is_some_and(|a| {
                            a.iter().any(|b| b["type"] == "text") && !a.iter().any(|b| b["type"] == "tool_result")
                        }));
                let d = self.days.entry(day).or_default();
                d.sessions.insert(sid);
                d.turns += prompt as u64;
            }
            Some("assistant") => self.assistant(day, sid, &v, copy),
            _ => {}
        }
    }

    fn first_time<T: Hash + ?Sized>(&mut self, tag: &str, t: &T) -> bool {
        self.seen.insert(h(&(tag, h(t))))
    }

    fn assistant(&mut self, day: i64, sid: u64, v: &Value, copy: bool) {
        let msg = &v["message"];
        let model = msg["model"].as_str().unwrap_or("unknown");
        if model == "<synthetic>" {
            return;
        }
        let msg_id = msg["id"].as_str().map(str::to_owned);
        let new_msg = msg_id.as_deref().is_none_or(|id| self.first_time("m", id));
        let mut agg = Agg::default();
        if !copy {
            agg.sessions.insert(sid);
        }
        if new_msg {
            // logs are untrusted: no terminal escape sequences through a model id. Some providers
            // use an ARN or a path as the id (account numbers, names): keep the last segment only.
            let model = model.rsplit('/').next().unwrap_or(model).chars().map(|c| if c.is_control() { '?' } else { c }).collect();
            *agg.models.entry(model).or_default() += 1;
        }
        for b in msg["content"].as_array().into_iter().flatten() {
            match b["type"].as_str() {
                Some("thinking") => {
                    let sig = b["signature"].as_str().unwrap_or("");
                    let txt = b["thinking"].as_str().unwrap_or("");
                    if !self.first_time("t", &(msg_id.as_deref(), sig, txt.len())) {
                        continue;
                    }
                    agg.think_blocks += 1;
                    agg.think_sig_len += sig.len() as u64;
                    if !txt.is_empty() {
                        agg.think_visible += 1;
                        agg.think_text_len += txt.chars().count() as u64;
                    }
                }
                Some("tool_use") => {
                    if let Some(id) = b["id"].as_str() {
                        if !self.first_time("u", id) {
                            // not counted again, but this session knows the file too
                            if matches!(b["name"].as_str(), Some("Read" | "Write")) {
                                self.sess.entry(h(&(self.scope, sid))).or_default().known_paths.extend(b["input"]["file_path"].as_str().map(hash_path));
                            }
                            continue;
                        }
                    }
                    self.tool(&mut agg, h(&(self.scope, sid)), b);
                }
                _ => {}
            }
        }
        self.days.entry(day).or_default().merge(&agg);
    }

    fn tool(&mut self, agg: &mut Agg, sid: u64, b: &Value) {
        let name = b["name"].as_str().unwrap_or("");
        let input = &b["input"];
        let s = self.sess.entry(sid).or_default();
        agg.tool_calls += 1;
        let call = h(&(name, input.to_string()));
        if call == s.last_call {
            s.streak += 1;
        } else {
            s.last_call = call;
            s.streak = 1;
        }
        if s.streak == 3 {
            agg.retry_loops += 1; // one loop = 3 identical consecutive calls; longer streaks count once
        }
        let path = input["file_path"].as_str().or_else(|| input["notebook_path"].as_str()).map(hash_path);
        match name {
            "Read" => {
                agg.reads += 1;
                s.known_paths.extend(path);
            }
            "Grep" | "Glob" => agg.reads += 1,
            "Edit" | "MultiEdit" | "NotebookEdit" => {
                agg.edits += 1;
                if let Some(p) = path {
                    agg.edit_checked += 1;
                    agg.blind_edits += !s.known_paths.contains(&p) as u64;
                }
            }
            "Write" => {
                agg.edits += 1; // may create a new file, so excluded from the blind-edit rate
                s.known_paths.extend(path);
            }
            _ => {}
        }
    }
}

/// The thread-safe half of `ingest`: None = not a record we use, Some(None) = bad JSON.
fn parse_line(line: &str) -> Option<Option<Value>> {
    // cheap pre-filter: skip the many large record types we do not use
    if !line.contains("\"type\":\"assistant\"") && !line.contains("\"type\":\"user\"") {
        // not a whole JSON object: cut off or not a log at all
        let t = line.trim();
        return (!t.is_empty() && !(t.starts_with('{') && t.ends_with('}'))).then_some(None);
    }
    Some(serde_json::from_str(line).ok())
}

/// Records of one file; the last chunk says whether the file was read to its end.
type Chunk = (Vec<Option<Value>>, Option<bool>);

/// Sends a file in chunks, so a huge log is never held in memory whole. False = the receiver is gone.
fn parse_file(f: &Path, tx: &SyncSender<Chunk>) -> bool {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(f) else { return tx.send((vec![], Some(false))).is_ok() };
    let mut r = std::io::BufReader::with_capacity(1 << 18, file);
    let (mut out, mut bytes, mut buf) = (vec![], 0, vec![]);
    loop {
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => return tx.send((out, Some(true))).is_ok(),
            Ok(_) => {}
            Err(_) => return tx.send((out, Some(false))).is_ok(),
        }
        // from_utf8 first: far faster than from_utf8_lossy on the (normal) valid lines
        out.extend(match std::str::from_utf8(&buf) {
            Ok(s) => parse_line(s),
            Err(_) => parse_line(&String::from_utf8_lossy(&buf)),
        });
        bytes += buf.len();
        buf.clear();
        if bytes >= 8 << 20 {
            if tx.send((std::mem::take(&mut out), None)).is_err() {
                return false;
            }
            bytes = 0;
        }
    }
}

/// All log files under `dir`, and how many directories could not be listed.
pub fn jsonl_files(dir: &Path) -> (Vec<PathBuf>, usize) {
    let (mut out, mut unreadable) = (vec![], 0);
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = HashSet::new();
    while let Some(d) = stack.pop() {
        // symlinks are followed, so list each real directory once or a link loop never ends
        if !visited.insert(d.canonicalize().unwrap_or_else(|_| d.clone())) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            unreadable += 1;
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                // a pipe or a device never ends; a broken link is left to fail at open and be counted
                if std::fs::metadata(&p).is_ok_and(|m| !m.is_file()) {
                    unreadable += 1;
                } else {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    (out, unreadable)
}

pub fn load(dir: &Path) -> std::io::Result<State> {
    std::fs::read_dir(dir)?;
    let (files, unreadable) = jsonl_files(dir);
    let mut st = State { files: files.len(), unreadable, ..State::default() };
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        // worker w parses files w, w+n, ...; bounded channels read round-robin keep file order and cap memory
        let rxs: Vec<_> = (0..n)
            .map(|w| {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let files = &files;
                s.spawn(move || {
                    for f in files.iter().skip(w).step_by(n) {
                        if !parse_file(f, &tx) {
                            break;
                        }
                    }
                });
                rx
            })
            .collect();
        for (i, f) in files.iter().enumerate() {
            st.scope = h(f);
            // a closed channel means that worker panicked; scope re-raises it on exit
            loop {
                let Ok((records, done)) = rxs[i % n].recv() else { return };
                records.into_iter().for_each(|v| st.apply(v));
                if let Some(complete) = done {
                    st.unreadable += !complete as usize;
                    break;
                }
            }
        }
    });
    Ok(st)
}

pub fn window(days: &BTreeMap<i64, Agg>, from: i64, to: i64) -> Agg {
    let mut a = Agg::default();
    days.range(from..=to).for_each(|(_, d)| a.merge(d));
    a
}

fn ratio(n: u64, d: u64) -> Option<f64> {
    (d > 0).then(|| n as f64 / d as f64)
}

pub struct Metric {
    pub name: &'static str,
    pub unit: &'static str,
    pub recent: Option<f64>,
    pub base: Option<f64>,
    pub n_recent: u64,
    pub n_base: u64,
    pub min_n: u64,
    pub rel: f64,
    /// Differences up to this size are ordinary day-to-day variation.
    pub noise: f64,
    pub note: &'static str,
}

impl Metric {
    pub fn verdict(&self, allowed: bool) -> &'static str {
        if !allowed {
            return "no verdict";
        }
        let (Some(a), Some(b)) = (self.recent, self.base) else { return "unavailable" };
        if self.n_recent < self.min_n || self.n_base < self.min_n || self.noise.is_infinite() {
            return "too few samples";
        }
        if (a - b).abs() <= self.rel * b.abs() {
            "flat"
        } else if (a - b).abs() <= self.noise {
            "could be chance"
        } else if a > b {
            "up"
        } else {
            "down"
        }
    }
}

pub fn metrics(r: &Agg, b: &Agg, rdays: f64, bdays: f64) -> Vec<Metric> {
    let m = |name, unit, recent, base, n_recent, n_base, min_n, rel, note| Metric { name, unit, recent, base, n_recent, n_base, min_n, rel, noise: 0.0, note };
    vec![
        m("thinking text visible", "share of thinking blocks", ratio(r.think_visible, r.think_blocks), ratio(b.think_visible, b.think_blocks), r.think_blocks, b.think_blocks, 30, 0.10,
          "0 means thinking is redacted in the logs (empty text, signature only)"),
        m("thinking text length", "chars per visible block", ratio(r.think_text_len, r.think_visible), ratio(b.think_text_len, b.think_visible), r.think_visible, b.think_visible, 30, 0.15,
          "only measurable where thinking text is not redacted"),
        m("thinking signature length", "chars per block (proxy)", ratio(r.think_sig_len, r.think_blocks), ratio(b.think_sig_len, b.think_blocks), r.think_blocks, b.think_blocks, 30, 0.15,
          "unverified proxy for thinking size; works when text is redacted"),
        m("read-before-edit", "Read+Grep+Glob per Edit/Write", ratio(r.reads, r.edits), ratio(b.reads, b.edits), r.edits, b.edits, 30, 0.15, ""),
        m("blind-edit rate", "Edits to a file not read or written earlier in the session", ratio(r.blind_edits, r.edit_checked), ratio(b.blind_edits, b.edit_checked), r.edit_checked, b.edit_checked, 30, 0.25,
          "Write is excluded (it can create files)"),
        m("retry loops", "per 100 tool calls (3+ identical calls in a row)", ratio(r.retry_loops * 100, r.tool_calls), ratio(b.retry_loops * 100, b.tool_calls), r.tool_calls, b.tool_calls, 200, 0.25, ""),
        m("sessions per day", "calendar days (context)", Some(r.sessions.len() as f64 / rdays), Some(b.sessions.len() as f64 / bdays), r.sessions.len() as u64, b.sessions.len() as u64, 1, 0.25, "context, not quality"),
        m("turns per session", "user prompts (context)", ratio(r.turns, r.sessions.len() as u64), ratio(b.turns, b.sessions.len() as u64), r.sessions.len() as u64, b.sessions.len() as u64, 1, 0.25, "context, not quality"),
    ]
}

/// Numerator and denominator of a metric for one day.
type Part = fn(&Agg) -> (f64, f64);
/// In the order of `metrics`.
const PARTS: [Part; 8] = [
    |a| (a.think_visible as f64, a.think_blocks as f64),
    |a| (a.think_text_len as f64, a.think_visible as f64),
    |a| (a.think_sig_len as f64, a.think_blocks as f64),
    |a| (a.reads as f64, a.edits as f64),
    |a| (a.blind_edits as f64, a.edit_checked as f64),
    |a| (a.retry_loops as f64 * 100.0, a.tool_calls as f64),
    |a| (a.sessions.len() as f64, 1.0),
    |a| (a.turns as f64, a.sessions.len() as f64),
];

/// Squared standard error of a pooled ratio, from how much its days differ. Infinite with fewer than 3 days of data.
fn ratio_var(days: &[(f64, f64)]) -> f64 {
    let days: Vec<_> = days.iter().filter(|d| d.1 > 0.0).collect();
    let k = days.len() as f64;
    if k < 3.0 {
        return f64::INFINITY;
    }
    let (n, d) = days.iter().fold((0.0, 0.0), |s, x| (s.0 + x.0, s.1 + x.1));
    days.iter().map(|x| (x.0 - n / d * x.1).powi(2)).sum::<f64>() / (d * d) * k / (k - 1.0)
}

/// Total variation distance between two model-share distributions (0..1).
pub fn model_shift(r: &Agg, b: &Agg) -> Option<f64> {
    let (tr, tb): (u64, u64) = (r.models.values().sum(), b.models.values().sum());
    if tr == 0 || tb == 0 {
        return None;
    }
    let keys: BTreeSet<&String> = r.models.keys().chain(b.models.keys()).collect();
    let s: f64 = keys.iter().map(|k| (*r.models.get(*k).unwrap_or(&0) as f64 / tr as f64 - *b.models.get(*k).unwrap_or(&0) as f64 / tb as f64).abs()).sum();
    Some(s / 2.0)
}

pub fn fmt(v: Option<f64>) -> String {
    v.map_or("-".into(), |x| if x.abs() >= 100.0 { format!("{x:.0}") } else { format!("{x:.2}") })
}

/// The three most used models with their message share.
pub fn top_models(a: &Agg) -> Vec<(&str, f64)> {
    let t: u64 = a.models.values().sum();
    let mut v: Vec<_> = a.models.iter().collect();
    v.sort_by(|x, y| y.1.cmp(x.1));
    v.iter().take(3).map(|(k, n)| (k.as_str(), **n as f64 * 100.0 / t as f64)).collect()
}

pub struct Report {
    pub today: i64,
    pub recent: Agg,
    pub base: Agg,
    pub metrics: Vec<Metric>,
    pub shift: Option<f64>,
    pub allowed: bool,
}

pub fn report(st: &State, today: i64) -> Report {
    let recent = window(&st.days, today - 6, today);
    let base = window(&st.days, today - 36, today - 7);
    let allowed = recent.sessions.len() >= MIN_SESSIONS && base.sessions.len() >= MIN_SESSIONS;
    // Claude Code deletes old logs (after 30 days by default), so the baseline may not reach back 30 days
    let first = st.days.keys().next().map_or(today - 36, |d| (*d).clamp(today - 36, today - 7));
    let mut metrics = metrics(&recent, &base, 7.0, (today - 6 - first) as f64);
    for (m, part) in metrics.iter_mut().zip(PARTS) {
        let var = |from, to| ratio_var(&st.days.range(from..=to).map(|(_, a)| part(a)).collect::<Vec<_>>());
        // 2.5 standard errors: about 95 % with the few days a window has
        m.noise = 2.5 * (var(today - 6, today) + var(today - 36, today - 7)).sqrt();
    }
    Report { today, metrics, shift: model_shift(&recent, &base), allowed, recent, base }
}

fn shares(a: &Agg) -> Value {
    let t: u64 = a.models.values().sum();
    json!(a.models.iter().map(|(k, v)| (k.clone(), json!({"messages": v, "share": *v as f64 / t as f64}))).collect::<BTreeMap<_, _>>())
}

impl Report {
    pub fn model_verdict(&self) -> &'static str {
        match (self.allowed, self.shift) {
            (false, _) => "no verdict",
            (_, None) => "unavailable",
            (_, Some(s)) if s > 0.10 => "changed",
            _ => "flat",
        }
    }

    pub fn to_json(&self, st: &State) -> Value {
        let ms: Vec<Value> = self.metrics.iter().map(|m| json!({"name": m.name, "unit": m.unit, "recent": m.recent, "baseline": m.base,
            "n_recent": m.n_recent, "n_baseline": m.n_base, "noise": m.noise.is_finite().then_some(m.noise), "verdict": m.verdict(self.allowed), "note": m.note})).collect();
        let days: Vec<Value> = st.days.iter().map(|(d, a)| json!({"day": fmt_day(*d), "sessions": a.sessions.len(), "turns": a.turns,
            "thinking_blocks": a.think_blocks, "thinking_visible": a.think_visible, "reads": a.reads, "edits": a.edits,
            "blind_edits": a.blind_edits, "edit_checked": a.edit_checked, "tool_calls": a.tool_calls, "retry_loops": a.retry_loops,
            "models": a.models})).collect();
        json!({
            "recent_window": [fmt_day(self.today - 6), fmt_day(self.today)],
            "baseline_window": [fmt_day(self.today - 36), fmt_day(self.today - 7)],
            "sessions": {"recent": self.recent.sessions.len(), "baseline": self.base.sessions.len(), "minimum_per_window": MIN_SESSIONS},
            "logs": {"files": st.files, "unreadable": st.unreadable, "broken_lines": st.bad_lines},
            "verdicts_allowed": self.allowed,
            "model_mix": {"recent": shares(&self.recent), "baseline": shares(&self.base), "shift": self.shift, "verdict": self.model_verdict()},
            "metrics": ms, "days": days,
            "caveat": CAVEAT,
        })
    }
}

pub const CAVEAT: &str = "Caveat: a change here can come from a different task mix, not only from a model change. These are proxies from your own logs, not a benchmark.";

fn xml(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            '\'' => "&apos;".into(),
            c => c.to_string(),
        })
        .collect()
}

impl Report {
    /// Shareable 1200x630 SVG. Aggregates only: the one log-derived string is the model id.
    pub fn to_svg(&self) -> String {
        const DIM: &str = "#a09daf";
        const FG: &str = "#f2f0f7";
        let mut o = String::from(concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630" font-family="Helvetica, Arial, sans-serif">"##,
            "\n",
            r##"<rect width="1200" height="630" fill="#17151f"/><rect width="1200" height="8" fill="#f0a35e"/>"##,
            "\n"
        ));
        let mut text = |x: u32, y: u32, size: u32, fill: &str, anchor: &str, s: &str| {
            o += &format!("<text x=\"{x}\" y=\"{y}\" font-size=\"{size}\" fill=\"{fill}\" text-anchor=\"{anchor}\">{}</text>\n", xml(s));
        };
        text(40, 68, 40, FG, "start", "is-claude-nerfed");
        text(1160, 68, 20, DIM, "end", "my own Claude Code logs: behavior proxies, not proof");
        let day = |d| fmt_day(self.today - d);
        text(40, 112, 20, DIM, "start", &format!("recent {} to {}: {} sessions", day(6), day(0), self.recent.sessions.len()));
        text(40, 140, 20, DIM, "start", &format!("baseline {} to {}: {} sessions", day(36), day(7), self.base.sessions.len()));
        if !self.allowed {
            text(1160, 126, 22, "#f0a35e", "end", &format!("Too few sessions (need {MIN_SESSIONS}+ per window): no verdicts"));
        }
        let color = |v: &str| match v {
            "up" | "changed" => "#f0a35e",
            "down" => "#b79cff",
            _ => DIM,
        };
        text(40, 190, 17, DIM, "start", "metric");
        text(700, 190, 17, DIM, "end", "recent");
        text(880, 190, 17, DIM, "end", "baseline");
        if self.allowed {
            text(1160, 190, 17, DIM, "end", "change");
        }
        let rows = [
            ("thinking text visible", "thinking text visible (share)"),
            ("thinking signature length", "thinking signature length (proxy)"),
            ("read-before-edit", "reads and searches per edit"),
            ("blind-edit rate", "blind-edit rate"),
            ("retry loops", "retry loops per 100 tool calls"),
        ];
        let mut y = 232;
        for (name, label) in rows {
            let Some(m) = self.metrics.iter().find(|m| m.name == name) else { continue };
            text(40, y, 24, FG, "start", label);
            text(700, y, 24, FG, "end", &fmt(m.recent));
            text(880, y, 24, DIM, "end", &fmt(m.base));
            if self.allowed {
                let v = m.verdict(true);
                text(1160, y, 24, color(v), "end", v);
            }
            y += 46;
        }
        text(40, 474, 17, DIM, "start", "model mix (share of assistant messages)");
        if self.allowed {
            let v = self.model_verdict();
            text(1160, 474, 20, color(v), "end", v);
        }
        for (y, label, a) in [(504, "recent", &self.recent), (532, "baseline", &self.base)] {
            let mix: Vec<String> = top_models(a)
                .iter()
                .map(|(k, p)| format!("{} {p:.0}%", k.chars().take(32).collect::<String>()))
                .collect();
            text(40, y, 20, FG, "start", &format!("{label}: {}", if mix.is_empty() { "no data".into() } else { mix.join(", ") }));
        }
        let (one, two) = CAVEAT.split_at(CAVEAT.find(" These").unwrap_or(CAVEAT.len()));
        text(40, 580, 15, DIM, "start", one);
        text(40, 604, 15, DIM, "start", two.trim_start());
        o + "</svg>\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asst(ts: &str, sid: &str, mid: &str, model: &str, blocks: &str) -> String {
        format!(r#"{{"type":"assistant","timestamp":"{ts}","sessionId":"{sid}","message":{{"id":"{mid}","model":"{model}","content":[{blocks}]}}}}"#)
    }
    fn tool(id: &str, name: &str, input: &str) -> String {
        format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{input}}}"#)
    }
    fn feed(lines: &[String]) -> Agg {
        let mut st = State::default();
        lines.iter().for_each(|l| st.ingest(l));
        window(&st.days, 0, i64::MAX)
    }
    const T: &str = "2026-12-01T10:00:00.000Z";

    #[test]
    fn dates_round_trip() {
        assert_eq!(parse_day("1970-01-02T00:00:00Z"), Some(1));
        let d = parse_day("2026-12-22").unwrap();
        assert_eq!(fmt_day(d), "2026-12-22");
        assert_eq!(fmt_day(d - 22), "2026-11-30");
        assert_eq!(parse_day("garbage"), None);
    }

    #[test]
    fn parser_skips_junk_and_unknown_records() {
        let mut st = State::default();
        for l in ["", r#"{"type":"assistant","trunc"#, r#"{"type":"assistant"}"#, r#"{"type":"cost-state","x":1}"#, r#"{"type":"assistant","timestamp":"bad","sessionId":"s"}"#] {
            st.ingest(l);
        }
        assert!(st.days.is_empty());
        assert_eq!(st.bad_lines, 1);
    }

    #[test]
    fn models_counted_once_per_message_and_synthetic_skipped() {
        let t = tool("a", "Read", r#"{"file_path":"/x"}"#);
        let a = feed(&[asst(T, "s", "m1", "opus", &t), asst(T, "s", "m1", "opus", &t), asst(T, "s", "m2", "sonnet", ""), asst(T, "s", "m3", "<synthetic>", "")]);
        assert_eq!(a.models["opus"], 1);
        assert_eq!(a.models["sonnet"], 1);
        assert_eq!(a.models.len(), 2);
        assert_eq!(a.reads, 1, "duplicate tool_use id counted once");
    }

    #[test]
    fn thinking_redacted_vs_visible() {
        let th = |sig: &str, txt: &str| format!(r#"{{"type":"thinking","thinking":"{txt}","signature":"{sig}"}}"#);
        let a = feed(&[asst(T, "s", "m1", "x", &th("abcd", "")), asst(T, "s", "m2", "x", &th("abcdef", "hello"))]);
        assert_eq!((a.think_blocks, a.think_visible, a.think_text_len, a.think_sig_len), (2, 1, 5, 10));
        let r = report_for(&a);
        assert_eq!(r[0].recent, Some(0.5));
        assert_eq!(r[1].recent, Some(5.0));
        assert_eq!(r[2].recent, Some(5.0));
    }

    fn report_for(a: &Agg) -> Vec<Metric> {
        metrics(a, &Agg::default(), 7.0, 30.0)
    }

    #[test]
    fn read_before_edit_ratio() {
        let b = [tool("1", "Read", r#"{"file_path":"/a"}"#), tool("2", "Grep", r#"{"pattern":"p"}"#), tool("3", "Glob", r#"{"pattern":"q"}"#), tool("4", "Edit", r#"{"file_path":"/a"}"#)].join(",");
        let a = feed(&[asst(T, "s", "m", "x", &b)]);
        assert_eq!((a.reads, a.edits), (3, 1));
        assert_eq!(report_for(&a)[3].recent, Some(3.0));
    }

    #[test]
    fn blind_edits_only_unread_files_and_write_excluded() {
        let b = [
            tool("1", "Read", r#"{"file_path":"/a"}"#),
            tool("2", "Edit", r#"{"file_path":"/a"}"#),
            tool("3", "Edit", r#"{"file_path":"/never"}"#),
            tool("4", "Write", r#"{"file_path":"/new"}"#),
        ]
        .join(",");
        let a = feed(&[asst(T, "s", "m", "x", &b)]);
        assert_eq!((a.edits, a.edit_checked, a.blind_edits), (3, 2, 1));
        let b = [tool("1", "Read", r#"{"file_path":"C:\\Users\\x\\a.rs"}"#), tool("2", "Edit", r#"{"file_path":"c:/Users/x/a.rs"}"#)].join(",");
        assert_eq!(feed(&[asst(T, "s", "m", "x", &b)]).blind_edits, 0);
        // read in a different session does not count
        let a = feed(&[asst(T, "s1", "m1", "x", &tool("1", "Read", r#"{"file_path":"/a"}"#)), asst(T, "s2", "m2", "x", &tool("2", "Edit", r#"{"file_path":"/a"}"#))]);
        assert_eq!(a.blind_edits, 1);
    }

    #[test]
    fn retry_loop_needs_three_identical_in_a_row_and_counts_once() {
        let same = |i: &str| tool(i, "Bash", r#"{"command":"x"}"#);
        let other = tool("o", "Bash", r#"{"command":"y"}"#);
        let two = [same("1"), same("2"), other.clone()].join(",");
        assert_eq!(feed(&[asst(T, "s", "m", "x", &two)]).retry_loops, 0);
        let five = [same("1"), same("2"), same("3"), same("4"), same("5"), other, same("6"), same("7"), same("8")].join(",");
        let a = feed(&[asst(T, "s", "m", "x", &five)]);
        assert_eq!((a.retry_loops, a.tool_calls), (2, 9));
    }

    #[test]
    fn turns_exclude_tool_results_and_sidechains() {
        let u = |c: &str, side: bool| format!(r#"{{"type":"user","timestamp":"{T}","sessionId":"s","isSidechain":{side},"message":{{"content":{c}}}}}"#);
        let a = feed(&[u(r#""hi""#, false), u(r#"[{"type":"text","text":"x"}]"#, false), u(r#"[{"type":"tool_result","content":"x"}]"#, false), u(r#""hi""#, true)]);
        assert_eq!((a.turns, a.sessions.len()), (2, 1));
    }

    #[test]
    fn verdicts_and_min_samples() {
        let m = |a, b, n| Metric { name: "t", unit: "", recent: a, base: b, n_recent: n, n_base: n, min_n: 30, rel: 0.1, noise: 0.0, note: "" };
        assert_eq!(m(Some(1.5), Some(1.0), 50).verdict(true), "up");
        assert_eq!(m(Some(0.5), Some(1.0), 50).verdict(true), "down");
        assert_eq!(m(Some(1.05), Some(1.0), 50).verdict(true), "flat");
        assert_eq!(m(Some(1.5), Some(1.0), 5).verdict(true), "too few samples");
        assert_eq!(m(None, None, 0).verdict(true), "unavailable");
        assert_eq!(m(None, Some(1.0), 50).verdict(true), "unavailable");
        assert_eq!(m(Some(1.5), Some(1.0), 50).verdict(false), "no verdict");
    }

    #[test]
    fn card_escapes_and_trims_model_ids() {
        let mut st = State::default();
        st.ingest(&asst(T, "s", "m1", r#"arn:x/<a&\"b'>\u0001"#, ""));
        let svg = report(&st, parse_day(T).unwrap()).to_svg();
        assert!(svg.contains("&lt;a&amp;&quot;b&apos;&gt;? 100%"), "{svg}");
        assert!(!svg.contains("arn:") && !svg.contains('\u{1}') && !svg.contains("<a"));
    }

    #[test]
    fn a_change_must_beat_the_day_to_day_variation() {
        assert!(ratio_var(&[(1.0, 2.0), (5.0, 9.0)]).is_infinite());
        assert_eq!(ratio_var(&[(1.0, 2.0), (2.0, 4.0), (3.0, 6.0)]), 0.0);
        let m = |noise| Metric { name: "t", unit: "", recent: Some(2.0), base: Some(1.0), n_recent: 50, n_base: 50, min_n: 30, rel: 0.1, noise, note: "" };
        assert_eq!([0.5, 1.5, f64::INFINITY].map(|n| m(n).verdict(true)), ["up", "could be chance", "too few samples"]);
    }

    #[test]
    fn baseline_covers_only_the_days_that_have_logs() {
        let mut st = State::default();
        let today = parse_day(T).unwrap();
        for d in 0..24 {
            for k in 0..4 {
                st.ingest(&format!(r#"{{"type":"user","timestamp":"{}T01:00:00Z","sessionId":"{d}-{k}","message":{{"content":"x"}}}}"#, fmt_day(today - d)));
            }
        }
        let r = report(&st, today);
        assert_eq!((r.metrics[6].recent, r.metrics[6].base, r.metrics[6].verdict(r.allowed)), (Some(4.0), Some(4.0), "flat"));
    }

    #[test]
    fn copied_and_generated_records_are_not_turns_and_written_files_are_known() {
        let u = |id: &str, s: &str, extra: &str| format!(r#"{{"type":"user","uuid":"{id}","timestamp":"{T}","sessionId":"{s}",{extra}"message":{{"content":"x"}}}}"#);
        let a = feed(&[u("1", "a", ""), u("1", "b", ""), u("2", "a", r#""isMeta":true,"#), u("3", "a", r#""isCompactSummary":true,"#)]);
        assert_eq!((a.turns, a.sessions.len()), (1, 1));
        let (w, e) = (tool("1", "Write", r#"{"file_path":"/x"}"#), tool("2", "Edit", r#"{"file_path":"/x"}"#));
        // session b is a resumed copy of a: it knows the file as well
        let a = feed(&[asst(T, "a", "m1", "x", &w), asst(T, "b", "m1", "x", &w), asst(T, "b", "m2", "x", &e)]);
        assert_eq!((a.edits, a.edit_checked, a.blind_edits), (2, 1, 0));
    }

    #[test]
    fn model_shift_is_total_variation() {
        let mk = |a: u64, b: u64| Agg { models: [("a".to_string(), a), ("b".to_string(), b)].into(), ..Default::default() };
        assert_eq!(model_shift(&mk(10, 0), &mk(0, 10)), Some(1.0));
        assert_eq!(model_shift(&mk(5, 5), &mk(50, 50)), Some(0.0));
        assert_eq!(model_shift(&mk(5, 5), &Agg::default()), None);
    }
}
