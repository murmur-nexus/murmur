// Test-only process driver for `tests/process_driver.rs`, `tests/process_runner.rs` and the
// process driver runner's own tests. It drives a harness that does not exist: every answer is
// fixed, so a test can assert on each field the runtime reads. The README in the fixture root
// lists what each call returns.

wit_bindgen::generate!({
    path: "../../../../../../capsule-runtime/wit/process-driver",
    world: "process-driver",
    generate_all,
});

use std::cell::RefCell;

use exports::murmur::driver::process::{
    Description, DriverFile, Event, ExitStatus, FailureKind, Guest, HarnessNeeds, InterruptMethod,
    LaunchPlan, LaunchRequest, LoginCheck, LoginOutput, LoginState, PathAccess, PathNeed,
    QuotaState, QuotaWindow, RetryInfo, SessionInfo, SessionMode, ToolCallInfo, ToolCallProgress,
    ToolCallStart, ToolResultInfo, TurnFailure, Usage,
};

thread_local! {
    /// The prefix this driver told its harness to address bridge tools by, remembered from
    /// `launch`. The runtime keeps one instance for a whole run, so `parse` can strip again what
    /// `launch` prepended — proving the runtime never builds or reads a harness tool name.
    static TOOL_PREFIX: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct Fixture;

impl Guest for Fixture {
    fn describe() -> Description {
        Description {
            harness: "fixture-harness".to_string(),
            binary: "fixture-cli".to_string(),
            version_args: vec!["--version".to_string()],
            tested_versions: vec!["1.0.0".to_string()],
            interrupt: interrupt_method(),
            required_env: vec!["HOME".to_string(), "FIXTURE_HARNESS_PROFILE".to_string()],
            streams_text: true,
            reports_usage: reports_usage(),
            login_check: login_check(),
            harness_needs: harness_needs(),
        }
    }

    fn launch(request: LaunchRequest) -> Result<LaunchPlan, String> {
        if request.task.is_empty() {
            return Err("empty task".to_string());
        }
        if request
            .config
            .as_deref()
            .is_some_and(|config| config.contains("refuse-launch"))
        {
            return Err("launch refused by config".to_string());
        }
        let mode = match request.session.mode {
            SessionMode::New => "new",
            SessionMode::Resume => "resume",
        };
        let mut args = vec![
            "--session".to_string(),
            request.session.id,
            "--mode".to_string(),
            mode.to_string(),
        ];
        if let Some(model) = request.model {
            args.push("--model".to_string());
            args.push(model);
        }
        if let Some(effort) = request.effort {
            args.push("--effort".to_string());
            args.push(effort);
        }
        if let Some(thinking) = request.thinking {
            args.push("--thinking".to_string());
            args.push(thinking);
        }
        let mut env_set = vec![("FIXTURE_FILES".to_string(), "{files_dir}".to_string())];
        if let Some(bridge) = request.bridge {
            let prefix = format!("{}__", bridge.server_name);
            let qualified: Vec<String> = bridge
                .tool_names
                .iter()
                .map(|name| format!("{prefix}{name}"))
                .collect();
            TOOL_PREFIX.with(|slot| *slot.borrow_mut() = Some(prefix));
            env_set.push(("FIXTURE_BRIDGE_URL".to_string(), bridge.url));
            env_set.push(("FIXTURE_BRIDGE_TOKEN".to_string(), bridge.bearer_token));
            env_set.push(("FIXTURE_BRIDGE_TOOLS".to_string(), qualified.join(",")));
        }
        let mut stdin = request.task.into_bytes();
        stdin.push(b'\n');
        Ok(LaunchPlan {
            args,
            env_set,
            files: vec![DriverFile {
                name: "config.json".to_string(),
                contents: request.config.unwrap_or_else(|| "{}".to_string()),
            }],
            stdin: Some(stdin),
            keep_stdin_open: true,
            interrupt_stdin: interrupt_stdin(),
        })
    }

    fn parse(lines: Vec<String>) -> Vec<Event> {
        lines.into_iter().map(parse_line).collect()
    }

    fn classify_exit(exit: ExitStatus) -> Event {
        if exit.interrupted {
            Event::TurnFailed(TurnFailure {
                kind: FailureKind::Canceled,
                message: "interrupted".to_string(),
            })
        } else if exit.code == Some(0) {
            Event::TurnEnd(String::new())
        } else {
            Event::TurnFailed(TurnFailure {
                kind: FailureKind::HarnessError,
                message: exit.stderr_tail,
            })
        }
    }

    fn read_login(output: LoginOutput) -> LoginState {
        match logged_in_field(&output.stdout) {
            Some(true) => LoginState::LoggedIn,
            Some(false) => LoginState::LoggedOut(
                "fixture-harness is not logged in for this user; run fixture-cli auth login"
                    .to_string(),
            ),
            None => LoginState::Unknown("fixture-harness printed no loggedIn field".to_string()),
        }
    }
}

/// How this build asks its harness for its login. The `no-login-check` build says it cannot, which
/// is what a harness with no way to report its login without a turn looks like to the runtime.
fn login_check() -> LoginCheck {
    if cfg!(feature = "no-login-check") {
        LoginCheck::Unavailable(
            "fixture-harness has no way to report its login without a turn".to_string(),
        )
    } else {
        LoginCheck::Command(vec!["auth".to_string(), "status".to_string()])
    }
}

/// What this build says the harness needs beyond the capsule's own grants. The default build
/// needs nothing. The `harness-needs` build needs the fake harness's session memory folder,
/// `~/fake-harness-sessions`, read-write and the host `example.invalid:443`; the
/// `harness-needs-parent` build needs `~/fixture-harness-parent/sessions` read-write, so a test can
/// grant its parent and check that only the declared folder is reached.
fn harness_needs() -> HarnessNeeds {
    let path = if cfg!(feature = "harness-needs") {
        Some("~/fake-harness-sessions")
    } else if cfg!(feature = "harness-needs-parent") {
        Some("~/fixture-harness-parent/sessions")
    } else {
        None
    };
    HarnessNeeds {
        paths: path
            .map(|path| PathNeed {
                path: path.to_string(),
                access: PathAccess::ReadWrite,
            })
            .into_iter()
            .collect(),
        hosts: if cfg!(feature = "harness-needs") {
            vec!["example.invalid:443".to_string()]
        } else {
            Vec::new()
        },
    }
}

/// The boolean value of the `loggedIn` key of the JSON object `stdout` holds, or `None` when
/// `stdout` is not an object or has no boolean `loggedIn`. Enough of JSON for the fake harness's
/// one-line answer, so the fixture needs no JSON dependency.
fn logged_in_field(stdout: &str) -> Option<bool> {
    let text = stdout.trim();
    if !text.starts_with('{') || !text.ends_with('}') {
        return None;
    }
    let (_, after_key) = text.split_once("\"loggedIn\"")?;
    let value = after_key.trim_start().strip_prefix(':')?.trim_start();
    if value.starts_with("true") {
        Some(true)
    } else if value.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// What this build declares about interrupting its harness, chosen by cargo feature. The three
/// components built from this source are otherwise identical, so a test drives each of the
/// runtime's three interrupt paths against the same driver.
fn interrupt_method() -> InterruptMethod {
    if cfg!(feature = "signal-int") {
        InterruptMethod::SignalInt
    } else if cfg!(feature = "unsupported") {
        InterruptMethod::Unsupported
    } else {
        InterruptMethod::StdinMessage
    }
}

/// Whether this build reads `usage` lines. The `no-usage` build reports `false` and drops every
/// `usage` line into a `note`, which is what a harness that reports no token counts at all looks
/// like to the runtime.
fn reports_usage() -> bool {
    !cfg!(feature = "no-usage")
}

/// The bytes the fake harness treats as an interrupt. A driver that declares `unsupported` names
/// none: there is nothing the runtime could write that would stop its harness.
fn interrupt_stdin() -> Option<Vec<u8>> {
    if cfg!(feature = "unsupported") {
        None
    } else {
        Some(b"interrupt\n".to_vec())
    }
}

fn parse_line(line: String) -> Event {
    let Some((word, rest)) = line.split_once(' ') else {
        return Event::Note(line);
    };
    match word {
        "started" => {
            let (id, auth) = match rest.split_once(' ') {
                Some((id, auth)) => (id, auth),
                None => (rest, "subscription"),
            };
            Event::SessionStarted(SessionInfo {
                id: id.to_string(),
                auth: auth.to_string(),
                model: None,
            })
        }
        "delta" => Event::TextDelta(rest.to_string()),
        "text" => Event::Text(rest.to_string()),
        "tdelta" => Event::ThinkingDelta(rest.to_string()),
        "thinking" => Event::Thinking(rest.to_string()),
        "tool" => parse_tool_call(rest, &line),
        "tstart" => match rest.split_once(' ') {
            Some((id, name)) => Event::ToolCallStarted(ToolCallStart {
                id: id.to_string(),
                name: strip_tool_prefix(name),
            }),
            None => Event::Note(line),
        },
        "tprogress" => match rest.split_once(' ') {
            Some((id, bytes)) => match bytes.parse::<u64>() {
                Ok(input_bytes) => Event::ToolCallProgress(ToolCallProgress {
                    id: id.to_string(),
                    input_bytes,
                }),
                Err(_) => Event::Note(line),
            },
            None => Event::Note(line),
        },
        "result" => parse_tool_result(rest, &line),
        "retry" => match rest.split_once(' ') {
            Some((attempt, reason)) => match attempt.parse::<u32>() {
                Ok(attempt) => Event::Retry(RetryInfo {
                    attempt,
                    reason: reason.to_string(),
                }),
                Err(_) => Event::Note(line),
            },
            None => Event::Note(line),
        },
        "usage" if reports_usage() => parse_usage(rest, &line),
        "quota" => parse_quota(rest, &line),
        "suggest" => Event::SuggestedPrompt(rest.to_string()),
        "end" => Event::TurnEnd(rest.to_string()),
        "fail" => match rest.split_once(' ') {
            Some((kind, message)) => match failure_kind(kind) {
                Some(kind) => Event::TurnFailed(TurnFailure {
                    kind,
                    message: message.to_string(),
                }),
                None => Event::Note(line),
            },
            None => Event::Note(line),
        },
        _ => Event::Note(line),
    }
}

/// `usage <member>=<n> ...`, with `<member>` one of `in`, `out`, `cache-read`, `cache-creation`
/// or `thinking`. Every value is the cumulative total for the harness run so far, which is what
/// the interface asks a driver to report; members the line omits are left `none`.
fn parse_usage(rest: &str, line: &str) -> Event {
    let mut usage = Usage {
        input: None,
        output: None,
        cache_read: None,
        cache_creation: None,
        thinking: None,
    };
    let mut named = false;
    for field in rest.split_whitespace() {
        let Some((member, value)) = field.split_once('=') else {
            return Event::Note(line.to_string());
        };
        let Ok(value) = value.parse::<u64>() else {
            return Event::Note(line.to_string());
        };
        let slot = match member {
            "in" => &mut usage.input,
            "out" => &mut usage.output,
            "cache-read" => &mut usage.cache_read,
            "cache-creation" => &mut usage.cache_creation,
            "thinking" => &mut usage.thinking,
            _ => return Event::Note(line.to_string()),
        };
        *slot = Some(value);
        named = true;
    }
    if named {
        Event::Usage(usage)
    } else {
        Event::Note(line.to_string())
    }
}

/// `quota <window> [<window> ...]`, each window
/// `<name>[,used=<f64>][,resets=<ms>][,minutes=<n>][,state=ok|warning|exhausted]`. Values are
/// passed through as written, with no range check, so a test can drive the runtime's own
/// validation; a member that does not parse makes the whole line a note.
fn parse_quota(rest: &str, line: &str) -> Event {
    let mut windows = Vec::new();
    for spec in rest.split_whitespace() {
        let mut fields = spec.split(',');
        let name = fields.next().unwrap_or_default();
        let mut window = QuotaWindow {
            name: name.to_string(),
            used: None,
            resets_at: None,
            window_minutes: None,
            state: None,
        };
        for field in fields {
            let Some((member, value)) = field.split_once('=') else {
                return Event::Note(line.to_string());
            };
            let parsed = match member {
                "used" => value.parse::<f64>().ok().map(|v| window.used = Some(v)),
                "resets" => value
                    .parse::<u64>()
                    .ok()
                    .map(|v| window.resets_at = Some(v)),
                "minutes" => value
                    .parse::<u64>()
                    .ok()
                    .map(|v| window.window_minutes = Some(v)),
                "state" => quota_state(value).map(|v| window.state = Some(v)),
                _ => None,
            };
            if parsed.is_none() {
                return Event::Note(line.to_string());
            }
        }
        windows.push(window);
    }
    if windows.is_empty() {
        Event::Note(line.to_string())
    } else {
        Event::Quota(windows)
    }
}

fn quota_state(word: &str) -> Option<QuotaState> {
    match word {
        "ok" => Some(QuotaState::Ok),
        "warning" => Some(QuotaState::Warning),
        "exhausted" => Some(QuotaState::Exhausted),
        _ => None,
    }
}

/// `tool <id> <name> <json>`. The name arrives the way this driver told its harness to spell it,
/// so the prefix `launch` added comes back off here.
fn parse_tool_call(rest: &str, line: &str) -> Event {
    let mut parts = rest.splitn(3, ' ');
    let (Some(id), Some(name), Some(input)) = (parts.next(), parts.next(), parts.next()) else {
        return Event::Note(line.to_string());
    };
    Event::ToolCall(ToolCallInfo {
        id: id.to_string(),
        name: strip_tool_prefix(name),
        input: input.to_string(),
    })
}

/// A tool name as the harness spells it, with the prefix `launch` added taken back off.
fn strip_tool_prefix(name: &str) -> String {
    TOOL_PREFIX.with(|slot| match slot.borrow().as_deref() {
        Some(prefix) => name.strip_prefix(prefix).unwrap_or(name).to_string(),
        None => name.to_string(),
    })
}

/// `result <id> ok|error <output>`.
fn parse_tool_result(rest: &str, line: &str) -> Event {
    let mut parts = rest.splitn(3, ' ');
    let (Some(id), Some(status), Some(output)) = (parts.next(), parts.next(), parts.next()) else {
        return Event::Note(line.to_string());
    };
    let is_error = match status {
        "ok" => false,
        "error" => true,
        _ => return Event::Note(line.to_string()),
    };
    Event::ToolResult(ToolResultInfo {
        id: id.to_string(),
        output: output.to_string(),
        is_error,
    })
}

fn failure_kind(word: &str) -> Option<FailureKind> {
    match word {
        "auth" => Some(FailureKind::Auth),
        "quota" => Some(FailureKind::Quota),
        "max-turns" => Some(FailureKind::MaxTurns),
        "canceled" => Some(FailureKind::Canceled),
        "harness-error" => Some(FailureKind::HarnessError),
        "other" => Some(FailureKind::Other),
        _ => None,
    }
}

export!(Fixture);
