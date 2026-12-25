//! News from AI agents. Claude Code, Codex and Gemini CLI can all start a program when something
//! happens; that program is this one, with `--hook`. It passes the news on and ends at once.
//! Any other tool can do the same with `--agent name state text`.

use crate::json::Json;
use crate::util::{self, Say};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::Console::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// id, name, colour
pub const KNOWN: [(&str, &str, u32); 4] = [("claude", "Claude Code", 0xffd97757), ("codex", "Codex", 0xffb7c4d9), ("gemini", "Gemini CLI", 0xff6ea8ff), ("antigravity", "Antigravity", 0xffe08bd0)];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ready,
    Work,
    Ask,
    Done,
    Error,
    Info,
    Gone,
    /// A tool has run, so whatever was asked has been answered.
    Back,
}

impl State {
    const ALL: [(State, &'static str); 8] = [(State::Back, "back"), (State::Ready, "ready"), (State::Work, "work"), (State::Ask, "ask"), (State::Done, "done"), (State::Error, "error"), (State::Info, "info"), (State::Gone, "end")];
    fn word(self) -> &'static str {
        Self::ALL.iter().find(|s| s.0 == self).unwrap().1
    }
    fn from(s: &str) -> Option<State> {
        let s = match s.to_lowercase().as_str() {
            "working" | "start" | "started" | "busy" => "work",
            "asks" | "asking" | "question" | "input" | "waiting" => "ask",
            "finished" | "stop" | "stopped" | "ok" => "done",
            "failed" | "fail" | "crashed" => "error",
            "gone" | "closed" | "exit" => "end",
            _ => return Self::ALL.iter().find(|x| x.1 == s).map(|x| x.0),
        };
        Self::from(s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct News {
    pub agent: String,
    pub session: String,
    pub state: State,
    pub project: String,
    pub text: String,
    pub window: isize,
    /// The hook that waits for a yes or no, if there is one.
    pub reply: isize,
}

/// One conversation with one agent, as the notch knows it.
#[derive(Clone)]
pub struct Session {
    pub news: News,
    pub since: Instant,
    pub unseen: bool,
    /// When the piece of work began and what it is, and how long the last one took.
    pub began: Option<Instant>,
    pub task: String,
    pub took: Option<std::time::Duration>,
}

impl Session {
    /// Not every agent says goodbye: a closed window or half a day of silence does it too.
    pub fn fresh(&self) -> bool {
        let quiet = self.since.elapsed().as_secs();
        if self.news.window != 0 { alive(self.news.window) } else { quiet < if self.news.state == State::Work { 43_200 } else { 1800 } }
    }
}

pub fn name(agent: &str) -> String {
    match KNOWN.iter().find(|k| k.0 == agent) {
        Some(k) => k.1.into(),
        None => {
            let mut c = agent.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

pub fn colour(agent: &str) -> u32 {
    KNOWN.iter().find(|k| k.0 == agent).map_or(0xffbf8bff, |k| k.2)
}

pub fn headline(n: &News) -> String {
    let who = name(&n.agent);
    match n.state {
        State::Ask => format!("{who} needs you"),
        State::Done => format!("{who} has finished"),
        State::Error => format!("{who} stopped with an error"),
        _ => who,
    }
}

// ---- receiving ----

/// The first lines, short enough for a row.
fn short(s: &str) -> String {
    let mut o = String::new();
    for w in s.split_whitespace() {
        if !o.is_empty() {
            o.push(' ');
        }
        o.push_str(w);
        if o.chars().count() > 220 {
            return o.chars().take(219).collect::<String>() + "…";
        }
    }
    o
}

/// The same for what an agent says, without its markdown signs.
fn prose(s: &str) -> String {
    let plain = s.lines().filter(|l| !l.trim_start().starts_with("```")).map(|l| l.trim_start().trim_start_matches(['#', '>']).replace("**", "").replace('`', "")).collect::<Vec<_>>();
    short(&plain.join(" "))
}

/// What a tool call is about, in a few words.
fn call(d: &Json) -> String {
    let tool = d.text("tool_name").unwrap_or("a tool");
    let i = d.get("tool_input");
    let of = |k: &str| i.and_then(|i| i.text(k)).filter(|s| !s.is_empty());
    let what = ["command", "description", "file_path", "url", "path", "query"].iter().find_map(|k| of(k)).unwrap_or("");
    match tool {
        "Bash" | "PowerShell" | "shell" | "run_shell_command" => format!("May I run: {what}"),
        "Edit" | "Write" | "MultiEdit" | "apply_patch" | "replace" | "write_file" => format!("May I change {}", if tool == "apply_patch" || what.is_empty() { "files".into() } else { util::file_name(what) }),
        _ => format!("May I use {} {what}", tool.trim_start_matches("mcp__").replace("__", ": ")),
    }
}

/// Antigravity: the same news under other names. It has no event for its permission questions.
fn read_antigravity(d: &Json) -> Option<News> {
    let t = |k: &str| d.text(k).unwrap_or("");
    let (id, root) = (t("conversationId"), t("rootConversationId"));
    // Helpers of the main agent; that one speaks for them.
    if !root.is_empty() && root != id {
        return None;
    }
    let (state, text) = match t("hookEventName") {
        "SessionStart" => (State::Ready, String::new()),
        "PreInvocation" => match d.get("invocationNum") {
            Some(Json::Raw(n)) if n != "0" => (State::Back, prose(t("lastUserInput"))),
            _ => (State::Work, prose(t("lastUserInput"))),
        },
        "PreToolUse" => {
            let c = d.get("toolCall")?;
            if c.text("name")? != "ask_question" {
                return None;
            }
            (State::Ask, prose(c.get("args")?.get("questions")?.list().first()?.text("question")?))
        }
        "Stop" => match (t("terminationReason"), t("error")) {
            ("USER_CANCELED", _) => (State::Ready, "Interrupted".into()),
            (r, e) if r == "ERROR" || !e.is_empty() => (State::Error, prose(e)),
            _ if matches!(d.get("fullyIdle"), Some(Json::Raw(b)) if b == "false") => (State::Work, "Waiting for background work".into()),
            _ => (State::Done, prose(t("lastUserInput"))),
        },
        _ => return None,
    };
    let first = d.get("workspacePaths").and_then(|w| w.list().first()).and_then(|w| if let Json::Str(s) = w { Some(s.as_str()) } else { None });
    let cwd = Some(t("cwd")).filter(|c| !c.is_empty()).or(first).unwrap_or("");
    Some(News { agent: "antigravity".into(), session: id.into(), state, project: util::file_name(cwd.trim_end_matches(['\\', '/'])), text, window: 0, reply: 0 })
}

/// The answer at the end of Antigravity's record of a conversation.
fn last_words(path: &str) -> Option<String> {
    let n = util::file_name(path);
    if !n.starts_with("transcript") || !n.ends_with(".jsonl") {
        return None;
    }
    let path = path.strip_prefix("~").map_or(PathBuf::from(path), |p| util::home().join(p.trim_start_matches(['/', '\\'])));
    let mut f = std::fs::File::open(path).ok()?;
    let long = f.metadata().ok()?.len();
    std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(long.saturating_sub(256 << 10))).ok()?;
    let mut b = vec![];
    f.take(256 << 10).read_to_end(&mut b).ok()?;
    let t = String::from_utf8_lossy(&b).into_owned();
    answer(&t)
}

/// Only what was said after your last message, or an old answer would pass for the new one.
fn answer(t: &str) -> Option<String> {
    let new = t.lines().rev().filter_map(Json::parse).take_while(|d| d.text("type") != Some("USER_INPUT"));
    new.filter(|d| d.text("type") == Some("PLANNER_RESPONSE")).find_map(|d| d.text("content").map(str::trim).filter(|c| !c.is_empty()).map(String::from))
}

/// `--late transcript news`: Antigravity sometimes writes its answer down only once the hook is over.
pub fn late(path: &str, s: &str) {
    let Some(mut n) = parse(s) else { return };
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Some(t) = last_words(path) {
            n.text = prose(&t);
            break;
        }
    }
    send(&n);
}

/// Turns the message of any of them into one form. None if it is of no interest.
fn read(agent: &str, d: &Json) -> Option<News> {
    if agent == "antigravity" {
        return read_antigravity(d);
    }
    let event = d.text("hook_event_name").or(d.text("type")).or(d.text("event")).unwrap_or("");
    let raw = |k: &[&str]| k.iter().find_map(|k| d.text(k)).unwrap_or("").to_string();
    let first = |k: &[&str]| prose(&raw(k));
    let said = || first(&["last_assistant_message", "prompt_response", "last-assistant-message", "message", "text"]);
    let (state, text) = match event {
        "SessionStart" => (State::Ready, String::new()),
        "UserPromptSubmit" | "BeforeAgent" | "beforeSubmitPrompt" => (State::Work, first(&["prompt"])),
        // Finished talking, but its own background work will wake it again.
        "Stop" if d.get("background_tasks").is_some_and(|b| b.list().iter().any(|t| t.text("status").is_none_or(|s| s == "running"))) => (State::Work, "Waiting for background work".into()),
        "Stop" | "AfterAgent" | "stop" | "agent-turn-complete" | "agent_completed" => (State::Done, said()),
        "StopFailure" => (State::Error, first(&["error_message", "last_assistant_message", "error", "message"])),
        "Interrupt" => (State::Ready, "Interrupted".into()),
        // These two have news of their own, which says more.
        "PermissionRequest" if matches!(d.text("tool_name"), Some("AskUserQuestion" | "ExitPlanMode")) => return None,
        "PermissionRequest" => (State::Ask, short(&call(d))),
        "PreToolUse" => match d.text("tool_name")? {
            "ExitPlanMode" => (State::Ask, "The plan is ready for you to read".into()),
            "AskUserQuestion" => {
                let q = d.get("tool_input")?.get("questions")?.list().first()?.text("question")?;
                (State::Ask, prose(q))
            }
            _ => return None,
        },
        "Notification" => match d.text("notification_type").unwrap_or("") {
            "auth_success" | "elicitation_complete" | "elicitation_response" | "idle_prompt" => return None,
            "agent_completed" => (State::Done, said()),
            t if t.is_empty() || t.contains("permission") || t.contains("Permission") || t.contains("dialog") || t.contains("needs_input") => (State::Ask, said()),
            _ => (State::Info, said()),
        },
        "PostToolUse" | "PostToolUseFailure" => (State::Back, String::new()),
        "SessionEnd" => (State::Gone, String::new()),
        _ => return None,
    };
    let cwd = d.text("cwd").unwrap_or("");
    let project = util::file_name(cwd.trim_end_matches(['\\', '/']));
    let session = raw(&["session_id", "thread-id", "conversation_id"]);
    Some(News { agent: agent.into(), session: if session.is_empty() { cwd.into() } else { session }, state, project, text, window: 0, reply: 0 })
}

/// `--hook name`: the message comes in on standard input, or as the last argument.
pub fn hook(agent: &str, arg: &str) {
    let mut s = arg.to_string();
    if !arg.starts_with('{') {
        let mut b = vec![];
        let _ = std::io::stdin().take(8 << 20).read_to_end(&mut b);
        s = String::from_utf8_lossy(&b).into_owned();
    }
    let d = Json::parse(&s);
    let asks = d.as_ref().filter(|d| ["claude", "codex"].contains(&agent) && d.text("hook_event_name") == Some("PermissionRequest"));
    if let Some((mut n, text)) = asks.and_then(|d| Some((read(agent, d)?, request(d)?))) {
        n.text = text;
        n.window = window_of_caller();
        let _ = std::io::stdout().write_all(verdict(agent, wait(n)).as_bytes());
        return;
    }
    // All but Claude Code read the answer as JSON; an empty object means "carry on".
    if agent != "claude" {
        let _ = std::io::stdout().write_all(b"{}\n");
        let _ = std::io::stdout().flush();
    }
    let Some(d) = d else { return };
    if let Some(mut n) = read(agent, &d) {
        // This one comes often and only takes back a question.
        if n.state != State::Back {
            n.window = window_of_caller();
        }
        let p = d.text("transcriptPath").filter(|_| agent == "antigravity" && n.state == State::Done);
        if let Some(t) = p.and_then(last_words) {
            n.text = prose(&t);
        } else if let Some(p) = p {
            // The one that comes later must not hold on to our output, which the agent waits for.
            for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                unsafe {
                    if let Ok(h) = GetStdHandle(h) {
                        let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
                    }
                }
            }
            if util::helper(&["--late", p, &wire(&n)]) {
                return;
            }
        }
        send(&n);
    }
}

// ---- yes or no ----

/// How long a hook waits for an answer, in seconds, before the agent asks in its own window.
const PATIENCE: u64 = 110;
const ANSWER: u32 = WM_APP + 9;

/// The whole of what an agent wants to do. None if it can't be shown in full: nobody should
/// say yes to something they couldn't read.
fn request(d: &Json) -> Option<String> {
    let tool = d.text("tool_name")?;
    let i = d.get("tool_input")?;
    let loose = matches!(i.get("dangerouslyDisableSandbox"), Some(Json::Raw(r)) if r == "true");
    let s = match tool {
        "Bash" | "PowerShell" | "shell" => format!("May I run{}: {}", if loose { " outside the sandbox" } else { "" }, i.text("command")?),
        // What would change isn't shown, only where. The agent's own window shows it.
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => format!("May I change {}", i.text("file_path").or(i.text("notebook_path"))?),
        "apply_patch" => return None,
        _ => format!("May I use {} with {}", tool.trim_start_matches("mcp__").replace("__", ": "), i.print().split_whitespace().collect::<Vec<_>>().join(" ")),
    };
    let s = s.trim_end().replace("\r\n", "\n").replace('\n', " ⏎ ").replace('\t', " ");
    // Signs that can't be seen, or that turn the direction of writing, could hide something.
    let odd = |c: char| c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
    (s.chars().count() <= 330 && !s.contains(odd)).then_some(s)
}

/// Tells the notch and waits until somebody presses a button there.
fn wait(mut n: News) -> Option<bool> {
    unsafe extern "system" fn quiet(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
        let class = windows::core::w!("NotchReply");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(quiet), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
        let h = CreateWindowExW(Default::default(), class, None, Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst.into()), None).ok()?;
        n.reply = h.0 as isize;
        if util::said(Say::Agent, &wire(&n)) != 2 {
            return None;
        }
        let start = Instant::now();
        SetTimer(Some(h), 1, 200, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == ANSWER {
                return match m.wParam.0 {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
            }
            // Whoever goes to the agent's window wants to answer there.
            if m.message == WM_TIMER && (start.elapsed().as_secs() >= PATIENCE || in_front(n.window) || util::main_window().is_none() || (n.window != 0 && !alive(n.window))) {
                return None;
            }
        }
    }
    None
}

/// What the agent reads. Without an answer it asks in the usual way.
fn verdict(agent: &str, yes: Option<bool>) -> &'static str {
    match yes {
        Some(true) => "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}\n",
        Some(false) => "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"The user said no.\"}}}\n",
        None if agent == "claude" => "",
        None => "{}\n",
    }
}

/// Is the hook still there to be told?
pub fn waiting(n: &News) -> bool {
    n.reply != 0 && alive(n.reply)
}

pub fn reply(to: isize, yes: Option<bool>) {
    unsafe {
        let _ = PostMessageW(Some(HWND(to as *mut _)), ANSWER, WPARAM(match yes { Some(true) => 1, Some(false) => 2, None => 3 }), LPARAM(0));
    }
}

/// `--agent name state text`, for scripts and every other tool.
pub fn tell(args: &[String]) {
    let (Some(agent), Some(state)) = (args.first(), args.get(1).and_then(|s| State::from(s))) else { return };
    let cwd = std::env::current_dir().unwrap_or_default();
    let project = cwd.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    send(&News { agent: agent.to_lowercase(), session: cwd.to_string_lossy().into_owned(), state, project, text: short(&args[2..].join(" ")), window: window_of_caller(), reply: 0 });
}

const SEP: char = '\u{1f}';

fn wire(n: &News) -> String {
    let clean = |s: &str| s.replace(|c: char| c < ' ', " ");
    [clean(&n.agent), clean(&n.session), n.state.word().into(), clean(&n.project), n.window.to_string(), n.reply.to_string(), clean(&n.text)].join(&SEP.to_string())
}

fn send(n: &News) {
    util::say(Say::Agent, &wire(n));
}

pub fn parse(s: &str) -> Option<News> {
    let v: Vec<&str> = s.splitn(7, SEP).collect();
    let [agent, session, state, project, window, reply, text] = v[..] else { return None };
    Some(News { agent: agent.into(), session: session.into(), state: State::from(state)?, project: project.into(), window: window.parse().unwrap_or(0), reply: reply.parse().unwrap_or(0), text: text.into() })
}

/// The terminal or editor the agent runs in: the nearest program above us that has a window.
fn window_of_caller() -> isize {
    #[cfg(feature = "dev")]
    if let Some(w) = std::env::var("NOTCH_WINDOW").ok().and_then(|w| w.parse().ok()) {
        return w;
    }
    let all = crate::sys::processes();
    let wins = crate::sys::windows();
    let mut pid = std::process::id();
    for _ in 0..16 {
        let Some(p) = all.iter().find(|p| p.pid == pid) else { break };
        // Explorer started the terminal; its windows are folders and the desktop.
        if p.name.eq_ignore_ascii_case("explorer.exe") {
            break;
        }
        if let Some(w) = wins.iter().find(|w| w.1 == pid) {
            return w.0;
        }
        if p.parent == pid || p.parent == 0 {
            break;
        }
        pid = p.parent;
    }
    0
}

/// Whether the window is still there; a closed terminal takes its agents with it.
pub fn alive(window: isize) -> bool {
    unsafe { IsWindow(Some(HWND(window as *mut _))).as_bool() }
}

/// Brings the agent's window to the front.
pub fn show(window: isize) -> bool {
    let h = HWND(window as *mut _);
    unsafe {
        if window == 0 || !IsWindow(Some(h)).as_bool() {
            return false;
        }
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h).as_bool()
    }
}

pub fn in_front(window: isize) -> bool {
    window != 0 && unsafe { GetForegroundWindow() }.0 as isize == window
}

// ---- connecting ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Link {
    /// The agent isn't on this PC.
    Missing,
    Off,
    On,
    /// Connected by an older notch, which couldn't answer yet.
    Old,
}

fn file(agent: &str) -> PathBuf {
    let dir = |var: &str, d: &str| std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| util::home().join(d));
    match agent {
        "claude" => dir("CLAUDE_CONFIG_DIR", ".claude").join("settings.json"),
        "codex" => dir("CODEX_HOME", ".codex").join("hooks.json"),
        // One file for its app, its editor and its command line.
        "antigravity" => util::home().join(".gemini").join("config").join("hooks.json"),
        _ => util::home().join(".gemini").join("settings.json"),
    }
}

pub fn exe() -> String {
    std::env::current_exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Is this one of our own entries? They all start a notch with `--hook`.
fn ours(h: &Json) -> bool {
    let c = h.text("command").unwrap_or("").to_lowercase();
    let args = h.get("args").is_some_and(|a| a.list().first() == Some(&Json::Str("--hook".into())));
    c.contains("notch") && (args || c.contains("--hook"))
}

fn obj(v: &[(&str, Json)]) -> Json {
    Json::Obj(v.iter().map(|(k, j)| (k.to_string(), j.clone())).collect())
}

fn entry(agent: &str, exe: &str, event: &str) -> Json {
    let s = |t: &str| Json::Str(t.into());
    let on = Json::Raw("true".into());
    match agent {
        // Waited for, because it brings the answer.
        "claude" if event == "PermissionRequest" => obj(&[("type", s("command")), ("command", s(exe)), ("args", Json::Arr(vec![s("--hook"), s("claude")])), ("timeout", Json::Raw((PATIENCE + 10).to_string()))]),
        // Started directly, without a shell, and never waited for.
        "claude" => obj(&[("type", s("command")), ("command", s(exe)), ("args", Json::Arr(vec![s("--hook"), s("claude")])), ("async", on), ("timeout", Json::Raw("10".into()))]),
        // Codex takes PowerShell where it can and the console otherwise. This is right for both.
        "codex" => {
            let mut v = vec![("type", s("command")), ("command", s(&format!("cmd /c \"{exe}\" --hook codex"))), ("timeout", Json::Raw(if event == "PermissionRequest" { (PATIENCE + 10).to_string() } else { "3".into() }))];
            // At the end it is waited for: a single run quits before anything in the background is through.
            if !["Stop", "SessionEnd", "Interrupt", "PermissionRequest"].contains(&event) {
                v.push(("async", on));
            }
            obj(&v)
        }
        "antigravity" => obj(&[("type", s("command")), ("command", s(&format!("\"{exe}\" --hook antigravity"))), ("timeout", Json::Raw("5".into()))]),
        // PowerShell doesn't wait for a program with windows, so the console starts it.
        _ => obj(&[("name", s("notch")), ("type", s("command")), ("command", s(&format!("cmd /c '\"{exe}\" --hook gemini'"))), ("timeout", Json::Raw("5000".into()))]),
    }
}

/// Tools that Claude Code may ask about. Reading and searching needn't start us every time.
const ASKED: &str = "Bash|PowerShell|Edit|Write|NotebookEdit|WebFetch|WebSearch|AskUserQuestion|ExitPlanMode|mcp__.*";

fn events(agent: &str) -> &'static [(&'static str, &'static str)] {
    match agent {
        "claude" => &[("SessionStart", ""), ("UserPromptSubmit", ""), ("PreToolUse", "AskUserQuestion|ExitPlanMode"), ("PermissionRequest", ""), ("PostToolUse", ASKED), ("PostToolUseFailure", ASKED), ("Notification", ""), ("Stop", ""), ("Interrupt", ""), ("StopFailure", ""), ("SessionEnd", "")],
        "codex" => &[("UserPromptSubmit", ""), ("PermissionRequest", ""), ("PostToolUse", ""), ("Stop", ""), ("Interrupt", ""), ("SessionEnd", "")],
        _ => &[("BeforeAgent", ""), ("Notification", ""), ("AfterAgent", ""), ("SessionEnd", "")],
    }
}

/// The same document with our entries taken out, and put back if wanted.
fn edited(mut doc: Json, agent: &str, exe: Option<&str>) -> Option<Json> {
    // Here every program has a drawer of its own, so there is nothing to sort out.
    if agent == "antigravity" {
        let Json::Obj(v) = &mut doc else { return None };
        v.retain(|x| x.0 != "notch");
        if let Some(exe) = exe {
            let e = Json::Arr(vec![entry(agent, exe, "")]);
            let ask = obj(&[("matcher", Json::Str("ask_question".into())), ("hooks", e.clone())]);
            v.push(("notch".into(), obj(&[("SessionStart", e.clone()), ("PreInvocation", e.clone()), ("PreToolUse", Json::Arr(vec![ask])), ("Stop", e)])));
        }
        return Some(doc);
    }
    let fresh = doc.get("hooks").is_none();
    let hooks = doc.slot("hooks", Json::Obj(vec![]))?;
    let Json::Obj(all) = hooks else { return None };
    for (_, groups) in all.iter_mut() {
        if let Json::Arr(g) = groups {
            g.retain_mut(|one| {
                if !one.get("hooks").is_some_and(|h| h.list().iter().any(ours)) {
                    return true;
                }
                match one.slot("hooks", Json::Arr(vec![])) {
                    Some(Json::Arr(h)) => {
                        h.retain(|h| !ours(h));
                        !h.is_empty()
                    }
                    _ => true,
                }
            });
        }
    }
    all.retain(|(k, g)| !(events(agent).iter().any(|e| e.0 == k) && g.list().is_empty() && matches!(g, Json::Arr(_))));
    if let Some(exe) = exe {
        for (ev, only) in events(agent) {
            let mut g = vec![];
            if !only.is_empty() {
                g.push(("matcher", Json::Str(only.to_string())));
            }
            g.push(("hooks", Json::Arr(vec![entry(agent, exe, ev)])));
            match hooks.slot(ev, Json::Arr(vec![]))? {
                Json::Arr(v) => v.push(obj(&g)),
                _ => return None,
            }
        }
    } else if let Json::Obj(v) = &mut doc {
        // Leave nothing of ours behind, not even an empty list.
        if fresh || v.iter().any(|x| x.0 == "hooks" && x.1 == Json::Obj(vec![])) {
            v.retain(|x| x.0 != "hooks");
        }
    }
    Some(doc)
}

pub fn link(agent: &str) -> Link {
    let f = file(agent);
    if !f.parent().is_some_and(|d| d.is_dir()) {
        return Link::Missing;
    }
    let t = std::fs::read_to_string(&f).unwrap_or_default();
    let Some(d) = Json::parse(&t) else { return Link::Off };
    let Some(Json::Obj(h)) = d.get(if agent == "antigravity" { "notch" } else { "hooks" }) else { return Link::Off };
    let mine: Vec<&Json> = h.iter().flat_map(|e| e.1.list()).flat_map(|g| g.get("hooks").map_or(std::slice::from_ref(g), |h| h.list())).filter(|h| ours(h)).collect();
    if mine.is_empty() {
        return Link::Off;
    }
    // The program was moved since: point the hooks at where it is now. The test build leaves them alone.
    let me = exe();
    let here = |h: &&&Json| h.text("command").is_some_and(|c| c.to_lowercase().contains(&me.to_lowercase()));
    if mine.iter().filter(here).count() < mine.len() && cfg!(not(feature = "dev")) {
        let _ = connect(agent, true);
        return Link::On;
    }
    // The question has to be waited for, or no button could answer it.
    let old = |g: &Json| g.get("hooks").is_some_and(|h| h.list().iter().any(|h| ours(h) && h.get("async").is_some()));
    if d.get("hooks").and_then(|h| h.get("PermissionRequest")).is_some_and(|p| p.list().iter().any(old)) {
        return Link::Old;
    }
    Link::On
}

/// `--unhook`: this program is about to be removed, so no agent may go on starting it. Hooks of a
/// notch that lies somewhere else stay.
pub fn leave() {
    for a in ["claude", "codex", "gemini", "antigravity"] {
        let t = std::fs::read_to_string(file(a)).unwrap_or_default();
        if Json::parse(&t).is_some_and(|d| starts(&d, a, &exe())) {
            let _ = connect(a, false);
        }
    }
}

fn starts(d: &Json, agent: &str, exe: &str) -> bool {
    let Some(Json::Obj(h)) = d.get(if agent == "antigravity" { "notch" } else { "hooks" }) else { return false };
    let exe = exe.to_lowercase();
    h.iter().flat_map(|e| e.1.list()).flat_map(|g| g.get("hooks").map_or(std::slice::from_ref(g), |h| h.list())).any(|h| ours(h) && h.text("command").is_some_and(|c| c.to_lowercase().contains(&exe)))
}

/// Adds our hooks to an agent's settings or takes them out again. Everything else in the file
/// stays as it is, and the first change leaves a copy of the original beside it.
pub fn connect(agent: &str, on: bool) -> std::result::Result<(), String> {
    let f = file(agent);
    let who = name(agent);
    let old = match std::fs::read_to_string(&f) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(format!("{who}'s settings couldn't be read")),
    };
    let doc = match old.as_deref().map(str::trim) {
        None | Some("") => Json::Obj(vec![]),
        Some(t) => Json::parse(t).ok_or(format!("{who}'s settings contain comments or an error, so they were left alone"))?,
    };
    let me = exe();
    let new = edited(doc, agent, on.then_some(me.as_str())).ok_or(format!("{who}'s settings have an unusual form, so they were left alone"))?;
    if let Some(t) = &old {
        let keep = f.with_extension("json.before-notch");
        if !keep.exists() {
            std::fs::write(&keep, t).map_err(|_| "No copy of the settings could be made".to_string())?;
        }
    }
    let tmp = f.with_extension("json.notch-tmp");
    std::fs::write(&tmp, new.print()).and_then(|_| std::fs::rename(&tmp, &f)).map_err(|_| format!("{who}'s settings couldn't be written"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_hooks_go() {
        for a in ["claude", "codex", "gemini", "antigravity"] {
            let d = edited(Json::Obj(vec![]), a, Some("C:\\A b\\Notch.exe")).unwrap();
            assert!(starts(&d, a, "c:\\a b\\notch.exe") && !starts(&d, a, "C:\\Other\\Notch.exe") && !starts(&Json::Obj(vec![]), a, "x"), "{a}");
        }
    }

    fn news(agent: &str, s: &str) -> Option<(State, String, String)> {
        read(agent, &Json::parse(s).unwrap()).map(|n| (n.state, n.text, n.project))
    }

    #[test]
    fn only_asks_what_can_be_read() {
        let r = |s: &str| request(&Json::parse(s).unwrap());
        assert_eq!(r(r#"{"tool_name":"Bash","tool_input":{"command":"npm test\ncd ..","description":"harmless"}}"#).unwrap(), "May I run: npm test ⏎ cd ..");
        assert_eq!(r(r#"{"tool_name":"Bash","tool_input":{"command":"ls","dangerouslyDisableSandbox":true}}"#).unwrap(), "May I run outside the sandbox: ls");
        assert_eq!(r(r#"{"tool_name":"Edit","tool_input":{"file_path":"C:\\w\\a.rs","old_string":"x","new_string":"y"}}"#).unwrap(), "May I change C:\\w\\a.rs");
        assert_eq!(r(r#"{"tool_name":"mcp__mail__send","tool_input":{"to":"a@b.c"}}"#).unwrap(), "May I use mail: send with { \"to\": \"a@b.c\" }");
        // Too long, turned around, invisible, or without the words.
        assert!(r(&format!(r#"{{"tool_name":"Bash","tool_input":{{"command":"echo {}"}}}}"#, "x".repeat(330))).is_none());
        assert!(r("{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"echo \u{202e}fr- mr\"}}").is_none());
        assert!(r("{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"ls\u{200b}\"}}").is_none());
        assert!(r(r#"{"tool_name":"Bash","tool_input":{"cmd":"ls"}}"#).is_none() && r(r#"{"tool_name":"apply_patch","tool_input":{"command":"*** Begin"}}"#).is_none());
    }

    #[test]
    fn verdicts_are_what_they_expect() {
        for (yes, word) in [(true, "allow"), (false, "deny")] {
            let d = Json::parse(verdict("claude", Some(yes))).unwrap();
            let h = d.get("hookSpecificOutput").unwrap();
            assert_eq!((h.text("hookEventName"), h.get("decision").unwrap().text("behavior")), (Some("PermissionRequest"), Some(word)));
        }
        assert_eq!((verdict("claude", None), verdict("codex", None)), ("", "{}\n"));
        for a in ["claude", "codex"] {
            assert!(entry(a, "C:\\n.exe", "PermissionRequest").get("async").is_none() && entry(a, "C:\\n.exe", "UserPromptSubmit").get("async").is_some());
        }
    }

    #[test]
    fn understands_all_three() {
        let is = |a: &str, s: &str, st: State, t: &str| assert_eq!(news(a, s), Some((st, t.into(), "shop".into())), "{s}");
        is("claude", r#"{"session_id":"1","cwd":"C:\\work\\shop","hook_event_name":"Stop","last_assistant_message":"All **done**.\n\n- `x` works","background_tasks":[]}"#, State::Done, "All done. - x works");
        is("claude", r#"{"cwd":"/w/shop","hook_event_name":"Stop","background_tasks":[{"id":"a","status":"running"}]}"#, State::Work, "Waiting for background work");
        is("claude", r#"{"cwd":"/w/shop/","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"npm test","description":"Run tests"}}"#, State::Ask, "May I run: npm test");
        // What is asked for is shown to the letter.
        is("claude", r#"{"cwd":"/w/shop/","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"rm **/`x` __init__.py *"}}"#, State::Ask, "May I run: rm **/`x` __init__.py *");
        is("claude", r#"{"cwd":"/w/shop","hook_event_name":"PermissionRequest","tool_name":"Edit","tool_input":{"file_path":"C:\\work\\shop\\a.rs"}}"#, State::Ask, "May I change a.rs");
        is("claude", r#"{"cwd":"/w/shop","hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database?"}]}}"#, State::Ask, "Which database?");
        is("claude", r#"{"cwd":"/w/shop","hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission"}"#, State::Ask, "Claude needs your permission");
        is("gemini", r#"{"cwd":"/w/shop","hook_event_name":"AfterAgent","prompt":"x","prompt_response":"Fixed it"}"#, State::Done, "Fixed it");
        is("gemini", r#"{"cwd":"/w/shop","hook_event_name":"Notification","notification_type":"ToolPermission","message":"Allow shell?"}"#, State::Ask, "Allow shell?");
        is("codex", r#"{"cwd":"/w/shop","hook_event_name":"Stop","last_assistant_message":null}"#, State::Done, "");
        is("codex", r#"{"type":"agent-turn-complete","cwd":"/w/shop","thread-id":"9","last-assistant-message":"ok"}"#, State::Done, "ok");
        assert_eq!(news("claude", r#"{"hook_event_name":"Notification","notification_type":"idle_prompt"}"#), None);
        assert_eq!(news("claude", r#"{"hook_event_name":"PreToolUse","tool_name":"Read"}"#), None);
        is("codex", r#"{"cwd":"/w/shop","hook_event_name":"PostToolUse","tool_name":"Bash"}"#, State::Back, "");
        let anti = |s: &str, st: State, t: &str| is("antigravity", &format!(r#"{{"conversationId":"1","cwd":"C:\\w\\shop","lastUserInput":"Fix `it`",{s}}}"#), st, t);
        anti(r#""hookEventName":"PreInvocation","invocationNum":0"#, State::Work, "Fix it");
        anti(r#""hookEventName":"PreInvocation","invocationNum":4"#, State::Back, "Fix it");
        anti(r#""hookEventName":"PreToolUse","toolCall":{"name":"ask_question","args":{"questions":[{"question":"Red or blue?"}]}}"#, State::Ask, "Red or blue?");
        anti(r#""hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","error":"","fullyIdle":true"#, State::Done, "Fix it");
        anti(r#""hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","error":"","fullyIdle":false"#, State::Work, "Waiting for background work");
        anti(r#""hookEventName":"Stop","terminationReason":"ERROR","error":"Out of quota""#, State::Error, "Out of quota");
        anti(r#""hookEventName":"Stop","terminationReason":"USER_CANCELED""#, State::Ready, "Interrupted");
        assert_eq!(news("antigravity", r#"{"hookEventName":"Stop","conversationId":"2","rootConversationId":"1"}"#), None);
        assert_eq!(news("x", "{}"), None);
    }

    #[test]
    fn survives_the_trip() {
        let n = News { agent: "aider".into(), session: "s".into(), state: State::Ask, project: "p".into(), text: "a \u{1f600} b".into(), window: 77, reply: 5 };
        assert_eq!(parse(&wire(&n)), Some(n));
        assert_eq!(parse("rubbish"), None);
        assert_eq!(name("aider"), "Aider");
    }

    #[test]
    fn never_takes_an_old_answer_for_the_new_one() {
        let u = r#"{"type":"USER_INPUT","content":"q"}"#;
        let a = |s: &str| format!(r#"{{"type":"PLANNER_RESPONSE","content":"{s}"}}"#);
        assert_eq!(answer(&[u, &a("one"), u].join("\n")), None);
        assert_eq!(answer(&[u, &a("one"), u, &a("two"), &a(" "), r#"{"type":"GENERIC","content":"x"}"#].join("\n")), Some("two".into()));
        assert_eq!(answer("cut off}\n"), None);
    }

    #[test]
    fn settings_come_back_exactly() {
        let own = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}], "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "guard.exe"}]}]}, "last": [1, 2]}"#;
        for agent in ["claude", "codex", "gemini", "antigravity"] {
            for before in [own, "{}", r#"{"a": 1}"#] {
                let doc = Json::parse(before).unwrap();
                let on = edited(doc.clone(), agent, Some("C:\\my apps\\Notch.exe")).unwrap();
                assert!(on.get(if agent == "antigravity" { "notch" } else { "hooks" }).is_some());
                // Connecting twice doesn't add twice.
                assert_eq!(edited(on.clone(), agent, Some("C:\\my apps\\Notch.exe")).unwrap(), on);
                assert_eq!(edited(on, agent, None).unwrap(), doc, "{agent} {before}");
            }
        }
        assert_eq!(edited(Json::parse(r#"{"hooks": 3}"#).unwrap(), "claude", Some("x")), None);
    }
}
