use super::stream::{ParsedStreamEvent, StreamEvents, parse_json_line, usage_event_from_keys};
use super::types::{ExecuteResult, ExecutionRequest, LlmExecutor, LlmExecutorCapabilities};
use super::{
    append_file_refs, build_extra_dir_args, prepare_cli_request, run_cli_executor_with_env,
};
pub struct CodexCliExecutor {
    capabilities: LlmExecutorCapabilities,
    codex_reasoning_effort: String,
    extra_args: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
}

impl CodexCliExecutor {
    pub fn new(
        codex_reasoning_effort: String,
        extra_args: Vec<String>,
        env: std::collections::BTreeMap<String, String>,
    ) -> Self {
        Self {
            capabilities: LlmExecutorCapabilities {
                is_cli: true,
                supports_threads: true,
                supports_file_refs: true,
            },
            codex_reasoning_effort,
            extra_args,
            env,
        }
    }

    fn build_args(
        &self,
        model: &str,
        file_paths: Option<&[std::path::PathBuf]>,
        thread_id: Option<&str>,
    ) -> Vec<String> {
        let mut args: Vec<String> = vec!["exec".to_string()];
        if thread_id.is_some() {
            args.push("resume".to_string());
        }
        args.extend(["--json".to_string(), "--skip-git-repo-check".to_string()]);
        args.push("-c".to_string());
        args.push(format!(
            "model_reasoning_effort=\"{}\"",
            self.codex_reasoning_effort
        ));
        // Consultations are reviews, so pin a read-only sandbox instead of
        // inheriting `sandbox_mode` from ~/.codex/config.toml. `codex exec
        // resume` has no `-s` flag, but a `-c sandbox_mode` override also
        // replaces the sandbox persisted with a resumed thread. Headless exec
        // already defaults to the `never` approval policy, so commands the
        // sandbox blocks fail instead of waiting for approval. A later
        // `sandbox_mode` override or sandbox flag in `extra_args` wins.
        args.push("-c".to_string());
        args.push("sandbox_mode=\"read-only\"".to_string());

        // --add-dir is not supported by `codex exec resume`
        if thread_id.is_none() {
            args.extend(build_extra_dir_args(file_paths, "--add-dir"));
        }

        args.push("-m".to_string());
        args.push(model.to_string());
        args.extend(self.extra_args.iter().cloned());
        if let Some(t) = thread_id {
            args.push(t.to_string());
        }
        args
    }
}

pub fn parse_codex_line(line: &str) -> StreamEvents {
    use smallvec::smallvec;

    let Some(event) = parse_json_line(line) else {
        return smallvec![];
    };
    let event_type = event.get("type").and_then(|t| t.as_str());

    match event_type {
        Some("thread.started") => {
            if let Some(tid) = event.get("thread_id").and_then(|t| t.as_str()) {
                smallvec![ParsedStreamEvent::SessionStarted {
                    id: tid.to_string(),
                }]
            } else {
                smallvec![]
            }
        }
        Some("turn.started") => smallvec![ParsedStreamEvent::Thinking {
            text: String::new(),
        }],
        Some("item.started") => {
            if let Some(item) = event.get("item")
                && item.get("type").and_then(|t| t.as_str()) == Some("command_execution")
            {
                let cmd = item
                    .get("command")
                    .and_then(|c| c.as_str())
                    .unwrap_or("command");
                smallvec![ParsedStreamEvent::ToolStarted {
                    call_id: item
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string(),
                    label: extract_shell_command(cmd),
                }]
            } else {
                smallvec![]
            }
        }
        Some("item.completed") => {
            if let Some(item) = event.get("item") {
                match item.get("type").and_then(|t| t.as_str()) {
                    Some("command_execution") => {
                        let status = item.get("status").and_then(|s| s.as_str());
                        let success = status == Some("completed");
                        let error = if success {
                            None
                        } else {
                            status.map(|s| s.to_string())
                        };
                        smallvec![ParsedStreamEvent::ToolFinished {
                            call_id: item
                                .get("id")
                                .and_then(|i| i.as_str())
                                .unwrap_or("")
                                .to_string(),
                            success,
                            error,
                        }]
                    }
                    Some("agent_message") => {
                        if let Some(text) = item.get("text").and_then(|t| t.as_str())
                            && !text.is_empty()
                        {
                            smallvec![ParsedStreamEvent::AssistantText {
                                text: format!("{text}\n"),
                            }]
                        } else {
                            smallvec![]
                        }
                    }
                    _ => smallvec![],
                }
            } else {
                smallvec![]
            }
        }
        Some("turn.completed") => {
            if let Some(u) = event.get("usage") {
                smallvec![usage_event_from_keys(u, "input_tokens", "output_tokens")]
            } else {
                smallvec![]
            }
        }
        _ => smallvec![],
    }
}

/// Extract the inner command from Codex's `/bin/zsh -lc "actual command"` wrapper.
fn extract_shell_command(cmd: &str) -> String {
    if let Some(start) = cmd.find("-lc") {
        let rest = &cmd[start + 3..].trim_start();
        rest.trim_start_matches('"')
            .trim_start_matches('\'')
            .trim_end_matches('"')
            .trim_end_matches('\'')
            .to_string()
    } else {
        cmd.to_string()
    }
}

impl LlmExecutor for CodexCliExecutor {
    fn capabilities(&self) -> &LlmExecutorCapabilities {
        &self.capabilities
    }

    fn backend_name(&self) -> &'static str {
        "codex_cli"
    }

    fn reasoning_effort(&self, _model: &str) -> Option<&str> {
        Some(&self.codex_reasoning_effort)
    }

    fn execute(&self, req: ExecutionRequest) -> anyhow::Result<ExecuteResult> {
        let prepared = prepare_cli_request(req, append_file_refs);
        let args = self.build_args(
            &prepared.model,
            prepared.file_paths.as_deref(),
            prepared.thread_id.as_deref(),
        );

        let mut parser = parse_codex_line;
        run_cli_executor_with_env(
            "codex",
            &args,
            Some(&self.env),
            Some(&prepared.stdin_prompt),
            &prepared.prompt,
            &prepared.system_prompt,
            prepared.spool,
            &mut parser,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::stream::StreamReducer;

    fn executor(extra_args: &[&str]) -> CodexCliExecutor {
        CodexCliExecutor::new(
            "high".to_string(),
            extra_args.iter().map(|s| s.to_string()).collect(),
            Default::default(),
        )
    }

    fn sandbox_override_index(args: &[String]) -> Option<usize> {
        args.windows(2)
            .position(|w| w[0] == "-c" && w[1] == "sandbox_mode=\"read-only\"")
    }

    #[test]
    fn new_thread_runs_in_read_only_sandbox() {
        let args = executor(&[]).build_args("gpt-6", None, None);
        assert_eq!(args[0], "exec");
        assert_ne!(args[1], "resume");
        assert!(sandbox_override_index(&args).is_some(), "{args:?}");
        assert!(!args.iter().any(|a| a == "-s" || a == "--sandbox"));
    }

    #[test]
    fn resumed_thread_runs_in_read_only_sandbox() {
        let args = executor(&[]).build_args("gpt-6", None, Some("thread-1"));
        assert_eq!(&args[..2], ["exec", "resume"]);
        assert!(sandbox_override_index(&args).is_some(), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("thread-1"));
    }

    #[test]
    fn extra_args_follow_read_only_sandbox_override() {
        let args = executor(&["-c", "sandbox_mode=\"workspace-write\""]).build_args(
            "gpt-6",
            None,
            Some("thread-1"),
        );
        let pinned = sandbox_override_index(&args).unwrap();
        let user = args
            .iter()
            .position(|a| a == "sandbox_mode=\"workspace-write\"")
            .unwrap();
        assert!(pinned < user, "{args:?}");
    }

    #[test]
    fn test_parse_codex_line_thread_started() {
        let events = parse_codex_line(r#"{"type":"thread.started","thread_id":"thread_abc123"}"#);
        assert_eq!(events.len(), 1);
        assert!(
            matches!(&events[0], ParsedStreamEvent::SessionStarted { id } if id == "thread_abc123")
        );
    }

    #[test]
    fn test_parse_codex_line_agent_message() {
        let events = parse_codex_line(
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Hello world"}}"#,
        );
        assert_eq!(events.len(), 1);
        assert!(
            matches!(&events[0], ParsedStreamEvent::AssistantText { text } if text == "Hello world\n")
        );
    }

    #[test]
    fn test_parse_codex_line_usage() {
        let events = parse_codex_line(
            r#"{"type":"turn.completed","usage":{"input_tokens":1000,"output_tokens":200}}"#,
        );
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            ParsedStreamEvent::Usage {
                prompt_tokens: 1000,
                completion_tokens: 200,
                ..
            }
        ));
    }

    #[test]
    fn test_parse_codex_line_empty() {
        assert!(parse_codex_line("").is_empty());
        assert!(parse_codex_line("  ").is_empty());
        assert!(parse_codex_line("not json").is_empty());
    }

    #[test]
    fn test_reducer_joins_messages() {
        let mut reducer = StreamReducer::new(
            std::sync::Arc::new(std::sync::Mutex::new(
                consult_llm_core::monitoring::RunSpool::disabled(),
            )),
            None,
            None,
        );
        reducer.process(parse_codex_line(
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Hello"}}"#,
        ));
        reducer.process(parse_codex_line(
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"World"}}"#,
        ));
        assert_eq!(reducer.response.trim_end(), "Hello\nWorld");
    }

    #[test]
    fn test_extract_shell_command() {
        assert_eq!(
            extract_shell_command(r#"/bin/zsh -lc "wc -l src/server.rs""#),
            "wc -l src/server.rs"
        );
        assert_eq!(
            extract_shell_command(r#"/bin/zsh -lc 'rg --files src -g *.rs'"#),
            "rg --files src -g *.rs"
        );
        assert_eq!(extract_shell_command("echo hello"), "echo hello");
        assert_eq!(
            extract_shell_command(r#"/bin/zsh -lc "RUSTC_WRAPPER=sccache cargo check""#),
            "RUSTC_WRAPPER=sccache cargo check"
        );
    }
}
