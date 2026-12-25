//! Quick questions. The answer comes from the agent that is installed and signed in anyway,
//! Claude Code or Codex, run once without any access to files. A helper process talks to it.

use crate::json::Json;
use crate::util::{self, Say};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::*;

const RULES: &str = "You answer quick questions inside a small desktop panel. Plain text only: no Markdown, no headings, no tables. Lists are lines that begin with •. Be brief, one to six sentences, unless more is asked for. Search the web only if the answer depends on recent facts. You can't see or change anything on this computer.";

/// One conversation. It is only kept in memory.
#[derive(Default)]
pub struct Chat {
    pub question: String,
    pub answer: String,
    /// The answer as it is broken into lines on the page.
    pub lines: Vec<String>,
    pub busy: bool,
    pub failed: bool,
    pub since: Option<Instant>,
    past: Vec<(String, String)>,
    turn: u32,
    child: Option<Child>,
}

/// The program itself, or none if it isn't installed.
fn program(who: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
    let own = match who {
        "claude" => util::home().join(".local\\bin\\claude.exe"),
        _ => util::home().join("AppData\\Local\\Programs\\OpenAI\\Codex\\bin\\codex.exe"),
    };
    let npm = util::home().join("AppData\\Roaming\\npm").join(format!("{who}.cmd"));
    let named = |x: &str| dirs.iter().map(|d| d.join(format!("{who}.{x}"))).collect::<Vec<_>>();
    std::iter::once(own).chain(named("exe")).chain(named("cmd")).chain([npm]).find(|p| p.is_file())
}

pub fn there(who: &str) -> bool {
    program(who).is_some()
}

pub fn name(who: &str) -> &'static str {
    if who == "codex" { "Codex" } else { "Claude" }
}

/// Would somebody type this to get an answer, rather than to find something?
pub fn question(q: &str) -> bool {
    let low = q.trim().to_lowercase();
    const FIRST: [&str; 34] = [
        "what", "what's", "whats", "who", "who's", "whose", "why", "how", "when", "where", "which", "is", "are", "was", "were", "can", "could", "does", "do", "did", "should", "would", "will", "explain", "write", "translate", "summarize", "summarise", "tell", "give", "suggest", "compare", "rewrite", "define",
    ];
    let mut w = low.split_whitespace();
    let first = w.next().unwrap_or("");
    low.ends_with('?') && low.len() > 3 || first == "ask" && w.clone().count() > 0 || FIRST.contains(&first) && w.count() >= 2
}

impl Chat {
    pub fn empty(&self) -> bool {
        self.question.is_empty()
    }

    pub fn ask(&mut self, who: &str, q: &str) -> bool {
        self.stop();
        if !self.answer.is_empty() && !self.failed {
            self.past.push((std::mem::take(&mut self.question), std::mem::take(&mut self.answer)));
            if self.past.len() > 4 {
                self.past.remove(0);
            }
        }
        self.turn += 1;
        self.question = q.trim().chars().take(4000).collect();
        self.answer.clear();
        self.lines = vec![];
        self.failed = false;
        self.since = Some(Instant::now());
        let mut all = String::new();
        if !self.past.is_empty() {
            all += "This conversation so far:\n";
            for (q, a) in &self.past {
                all += &format!("Question: {q}\nYour answer: {a}\n\n");
            }
            all += "The next question:\n";
        }
        all += &self.question;
        let started = std::env::current_exe().and_then(|e| Command::new(e).args(["--ask", &self.turn.to_string(), who]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(util::NO_WINDOW).spawn());
        self.busy = started.is_ok();
        match started {
            Ok(mut c) => {
                if let Some(mut i) = c.stdin.take() {
                    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || drop(i.write_all(all.as_bytes())));
                }
                self.child = Some(c);
            }
            Err(e) => self.fail(&e.to_string()),
        }
        self.busy
    }

    fn fail(&mut self, why: &str) {
        self.answer = why.into();
        self.failed = true;
        self.busy = false;
    }

    /// Ends the helper, and with it the agent it started.
    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if self.busy {
            self.busy = false;
            self.turn += 1;
            if self.answer.is_empty() {
                self.fail("Stopped");
            }
        }
    }

    pub fn clear(&mut self) {
        self.stop();
        *self = Chat { turn: self.turn + 1, ..Default::default() };
    }

    /// News from the helper. True if it belongs to the question that is open.
    pub fn told(&mut self, s: &str) -> bool {
        let mut p = s.splitn(3, '\u{1f}');
        let (Some(turn), Some(state), Some(text)) = (p.next(), p.next(), p.next()) else { return false };
        if turn.parse() != Ok(self.turn) || !self.busy {
            return false;
        }
        match state {
            "fail" => self.fail(&plainly(text)),
            _ => self.answer = text.into(),
        }
        if state != "more" {
            self.busy = false;
            if let Some(mut c) = self.child.take() {
                // It is on its way out; what it leaves behind must not pile up.
                let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || drop(c.wait()));
            }
        }
        true
    }
}

/// Models like their signs even when asked not to use them.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut code = false;
    for l in s.trim().lines() {
        let t = l.trim_start();
        if t.starts_with("```") {
            code = !code;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        if code {
            out += l.trim_end();
            continue;
        }
        let pad = &l[..l.len() - t.len()];
        let t = match t.strip_prefix("- ").or(t.strip_prefix("* ")) {
            Some(r) => format!("{pad}• {r}"),
            None if t.starts_with('#') => t.trim_start_matches('#').trim_start().to_string(),
            None => l.to_string(),
        };
        out += t.replace("**", "").replace('`', "").trim_end();
    }
    out.trim_end().to_string()
}

/// Everything started from here ends with this process.
fn leash(c: &Child) -> Option<()> {
    unsafe {
        let j = CreateJobObjectW(None, None).ok()?;
        let mut i = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(j, JobObjectExtendedLimitInformation, &i as *const _ as *const _, size_of_val(&i) as u32).ok()?;
        AssignProcessToJobObject(j, HANDLE(c.as_raw_handle())).ok()
        // The handle stays open on purpose: closing it is what ends the job.
    }
}

/// `--ask turn who`, the question comes in on standard input.
pub fn run(turn: &str, who: &str) {
    let mut q = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut q);
    let tell = |state: &str, text: &str| util::say(Say::Answer, &format!("{turn}\u{1f}{state}\u{1f}{text}"));
    if let Err(e) = talk(who, &q, &|t| tell("more", &plain(t))).map(|a| tell("done", &plain(&a))) {
        tell("fail", &e);
    }
}

fn talk(who: &str, q: &str, more: &dyn Fn(&str) -> bool) -> Result<String, String> {
    let exe = program(who).ok_or_else(|| format!("{} isn't installed", name(who)))?;
    let n = util::now_local();
    let rules = format!("{RULES} Today is {:04}-{:02}-{:02}.", n.wYear, n.wMonth, n.wDay);
    let dir = util::cache_dir("ask");
    let mut c = Command::new(exe);
    // Nothing of what is set up for real work applies here: no hooks, no tools, no project.
    let input = if who == "codex" {
        c.args(["exec", "--json", "--ephemeral", "--skip-git-repo-check", "--disable", "hooks", "-s", "read-only", "-C"]).arg(&dir).arg("-");
        format!("{rules} Don't run any commands.\n\n{q}")
    } else {
        c.args(["-p", "--safe-mode", "--strict-mcp-config", "--no-session-persistence", "--tools", "WebSearch", "--allowedTools", "WebSearch", "--model", "sonnet", "--effort", "low", "--output-format", "stream-json", "--include-partial-messages", "--verbose", "--system-prompt", &rules]);
        q.to_string()
    };
    let mut p = c.current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(util::NO_WINDOW).spawn().map_err(|e| format!("{} didn't start: {e}", name(who)))?;
    leash(&p);
    let (mut i, o, mut e) = (p.stdin.take().unwrap(), p.stdout.take().unwrap(), p.stderr.take().unwrap());
    std::thread::spawn(move || drop(i.write_all(input.as_bytes())));
    let errors = std::thread::spawn(move || {
        let mut s = vec![];
        let _ = e.read_to_end(&mut s);
        String::from_utf8_lossy(&s).trim().chars().take(400).collect::<String>()
    });
    // Two minutes are plenty. Ending here ends the agent as well.
    let late = format!("{} took too long", name(who));
    let turn = std::env::args().nth(2).unwrap_or_default();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(120));
        util::say(Say::Answer, &format!("{turn}\u{1f}fail\u{1f}{late}"));
        std::process::exit(1);
    });
    let (mut said, mut at) = (String::new(), Instant::now() - Duration::from_secs(1));
    for l in BufReader::new(o).lines().map_while(Result::ok) {
        let Some(d) = Json::parse(&l) else { continue };
        match heard(who, &d, &mut said) {
            Heard::Nothing => {}
            Heard::More => {
                if at.elapsed().as_millis() > 80 {
                    at = Instant::now();
                    if !more(&said) {
                        // Nobody is listening any more.
                        std::process::exit(0);
                    }
                }
            }
            Heard::End(r) => return r,
        }
    }
    let e = errors.join().unwrap_or_default();
    if !said.is_empty() { Ok(said) } else if e.is_empty() { Err(format!("{} gave no answer", name(who))) } else { Err(e) }
}

#[derive(Debug, PartialEq)]
enum Heard {
    Nothing,
    More,
    End(Result<String, String>),
}

fn heard(who: &str, d: &Json, said: &mut String) -> Heard {
    let kind = d.text("type").unwrap_or("");
    if who == "codex" {
        return match kind {
            "item.completed" => match d.get("item").filter(|i| i.text("type") == Some("agent_message")).and_then(|i| i.text("text")) {
                Some(t) => {
                    *said = t.into();
                    Heard::More
                }
                None => Heard::Nothing,
            },
            "turn.completed" => Heard::End(if said.is_empty() { Err("Codex gave no answer".into()) } else { Ok(said.clone()) }),
            "turn.failed" => Heard::End(Err(d.get("error").and_then(|e| e.text("message")).unwrap_or("Codex stopped with an error").into())),
            _ => Heard::Nothing,
        };
    }
    match kind {
        "stream_event" => {
            let Some(e) = d.get("event") else { return Heard::Nothing };
            match e.text("type") {
                // After a look at the web it starts afresh.
                Some("message_start") => said.clear(),
                Some("content_block_delta") => {
                    if let Some(t) = e.get("delta").filter(|x| x.text("type") == Some("text_delta")).and_then(|x| x.text("text")) {
                        said.push_str(t);
                        return Heard::More;
                    }
                }
                _ => {}
            }
            Heard::Nothing
        }
        "result" => {
            let t = d.text("result").unwrap_or("").to_string();
            let bad = matches!(d.get("is_error"), Some(Json::Raw(r)) if r == "true");
            Heard::End(if bad || t.is_empty() { Err(if t.is_empty() { "Claude gave no answer".into() } else { t }) } else { Ok(t) })
        }
        _ => Heard::Nothing,
    }
}

/// What went wrong, without numbers and addresses that help nobody.
fn plainly(s: &str) -> String {
    let l = s.to_lowercase();
    if ["401", "unauthorized", "not logged in", "/login", "sign in again", "token expired"].iter().any(|w| l.contains(w)) {
        return "It isn't signed in on this PC. Start it once in a terminal, sign in, and ask again".into();
    }
    if ["error sending request", "enotfound", "econn", "connection error", "stream disconnected", "dns"].iter().any(|w| l.contains(w)) {
        return "No connection to the internet".into();
    }
    s.split(", url: ").next().unwrap_or(s).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_sentences() {
        assert!(plainly("unexpected status 401 Unauthorized: Missing bearer, url: https://x").starts_with("It isn't signed in"));
        assert!(plainly("Not logged in · Please run /login").starts_with("It isn't signed in"));
        assert_eq!(plainly("You've hit your usage limit. Try again at 11:01 PM"), "You've hit your usage limit. Try again at 11:01 PM");
        assert_eq!(plainly("unexpected status 500: oops, url: https://x, cf-ray: y"), "unexpected status 500: oops");
    }

    #[test]
    fn tells_questions_from_searches() {
        for q in ["what is the capital of peru", "is it raining?", "explain ntfs junctions", "ask something", "how far is the moon", "2024 budget?"] {
            assert!(question(q), "{q}");
        }
        for q in ["invoice march", "what", "is", "word", "how to", "notes", "?", "ask", "what budget"] {
            assert!(!question(q), "{q}");
        }
    }

    #[test]
    fn takes_the_signs_out() {
        assert_eq!(plain("# Title\n\n**Bold** and `code`\n- one\n  * two\n```rust\nlet a = 2 ** 3;\n- x\n```\nend  "), "Title\n\nBold and code\n• one\n  • two\nlet a = 2 ** 3;\n- x\nend");
        assert_eq!(plain("a * b * c"), "a * b * c");
    }

    #[test]
    fn hears_both() {
        let j = |s: &str| Json::parse(s).unwrap();
        let mut s = String::new();
        let d = |t: &str| j(&format!(r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{t}"}}}}}}"#));
        assert_eq!(heard("claude", &d("Hel"), &mut s), Heard::More);
        assert_eq!(heard("claude", &d("lo"), &mut s), Heard::More);
        assert_eq!(s, "Hello");
        heard("claude", &j(r#"{"type":"stream_event","event":{"type":"message_start"}}"#), &mut s);
        assert_eq!(s, "");
        assert_eq!(heard("claude", &j(r#"{"type":"result","is_error":false,"result":"Hello"}"#), &mut s), Heard::End(Ok("Hello".into())));
        assert_eq!(heard("claude", &j(r#"{"type":"result","is_error":true,"result":"Please run /login"}"#), &mut s), Heard::End(Err("Please run /login".into())));
        assert_eq!(heard("codex", &j(r#"{"type":"item.completed","item":{"type":"reasoning","text":"hm"}}"#), &mut s), Heard::Nothing);
        assert_eq!(heard("codex", &j(r#"{"type":"item.completed","item":{"type":"agent_message","text":"Yes"}}"#), &mut s), Heard::More);
        assert_eq!(heard("codex", &j(r#"{"type":"turn.completed"}"#), &mut s), Heard::End(Ok("Yes".into())));
        assert_eq!(heard("codex", &j(r#"{"type":"turn.failed","error":{"message":"limit"}}"#), &mut s), Heard::End(Err("limit".into())));
    }

    #[test]
    fn old_answers_are_not_taken_for_new_ones() {
        let mut c = Chat { turn: 3, busy: true, question: "q".into(), ..Default::default() };
        assert!(!c.told("2\u{1f}done\u{1f}old") && c.answer.is_empty());
        assert!(c.told("3\u{1f}more\u{1f}ne") && c.busy);
        assert!(c.told("3\u{1f}done\u{1f}new") && !c.busy && c.answer == "new");
        assert!(!c.told("3\u{1f}more\u{1f}late") && c.answer == "new");
    }
}
