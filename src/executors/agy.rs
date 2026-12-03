use std::collections::BTreeMap;

use super::stream::{ParsedStreamEvent, StreamEvents, parse_json_line, usage_event_from_keys};
use super::types::{ExecuteResult, ExecutionRequest, LlmExecutor, LlmExecutorCapabilities};
use super::{
    CliOutputParser, append_file_refs, build_extra_dir_args, prepare_cli_request,
    run_cli_executor_with_env,
};

pub struct AgyExecutor {
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
}

struct AgyParser;

impl CliOutputParser for AgyParser {
    fn on_line(&mut self, line: &str) -> anyhow::Result<StreamEvents> {
        let mut events = StreamEvents::new();
        let Some(event) = parse_json_line(line) else {
            return Ok(events);
        };
        match event["event"].as_str() {
            Some("init") => {
                if let Some(id) = event["conversation_id"].as_str() {
                    events.push(ParsedStreamEvent::SessionStarted { id: id.into() });
                }
            }
            Some("result") => {
                let result = &event["result"];
                if result["status"] != "SUCCESS" {
                    anyhow::bail!(
                        "agy: {}",
                        result["error"].as_str().unwrap_or("unsuccessful result")
                    );
                }
                // The result contains the complete response, including text from prior step updates.
                if let Some(text) = result["response"].as_str() {
                    events.push(ParsedStreamEvent::AssistantText { text: text.into() });
                }
                if let Some(usage) = result.get("usage") {
                    events.push(usage_event_from_keys(
                        usage,
                        "input_tokens",
                        "output_tokens",
                    ));
                }
            }
            _ => {}
        }
        Ok(events)
    }
}

impl LlmExecutor for AgyExecutor {
    fn capabilities(&self) -> &LlmExecutorCapabilities {
        &LlmExecutorCapabilities {
            is_cli: true,
            supports_file_refs: true,
            supports_threads: true,
        }
    }

    fn backend_name(&self) -> &'static str {
        "agy"
    }

    fn execute(&self, req: ExecutionRequest) -> anyhow::Result<ExecuteResult> {
        let req = prepare_cli_request(req, append_file_refs);
        let mut args = vec![
            "--model".into(),
            req.model,
            "--mode=plan".into(),
            "--input-format=stream-json".into(),
            "--output-format=stream-json".into(),
            "--disable-slash-commands".into(),
            "--print=".into(),
        ];
        args.extend(build_extra_dir_args(req.file_paths.as_deref(), "--add-dir"));
        if let Some(id) = req.thread_id {
            args.extend(["--conversation".into(), id]);
        }
        args.extend(self.extra_args.iter().cloned());
        let input = serde_json::json!({"event": "user", "message": {"content": req.stdin_prompt}});
        run_cli_executor_with_env(
            "agy",
            &args,
            Some(&self.env),
            Some(&format!("{input}\n")),
            &req.prompt,
            &req.system_prompt,
            req.spool,
            &mut AgyParser,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_conversation_response_and_usage_without_repeating_deltas() {
        assert!(
            matches!(&AgyParser.on_line(r#"{"event":"init","conversation_id":"abc"}"#).unwrap()[..], [ParsedStreamEvent::SessionStarted { id }] if id == "abc")
        );
        assert!(
            AgyParser
                .on_line(r#"{"event":"step_update","step_update":{"text_delta":"OK"}}"#)
                .unwrap()
                .is_empty()
        );
        assert!(
            matches!(&AgyParser.on_line(r#"{"event":"result","result":{"status":"SUCCESS","response":"OK","usage":{"input_tokens":12,"output_tokens":3}}}"#).unwrap()[..], [ParsedStreamEvent::AssistantText { text }, ParsedStreamEvent::Usage { prompt_tokens:12, completion_tokens:3, .. }] if text == "OK")
        );
    }

    #[test]
    fn rejects_partial_response_on_error() {
        assert!(AgyParser.on_line(r#"{"event":"result","result":{"status":"ERROR","response":"partial","error":"no capacity"}}"#).unwrap_err().to_string().contains("no capacity"));
    }
}
