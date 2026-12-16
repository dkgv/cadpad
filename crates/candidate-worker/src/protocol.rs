//! JSON-RPC 2.0 private protocol v1 envelope handling.
use crate::model::{Outcome, WorkerState};
use crate::{MAX_REQUEST_BYTES, PRODUCER, PROTOCOL, WorkerError};
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Worker {
    state: WorkerState,
    generation: String,
}

impl Worker {
    pub fn new(cache: PathBuf, generation: String) -> Self {
        Self {
            state: WorkerState::new(cache, generation.clone()),
            generation,
        }
    }

    pub fn generation(&self) -> &str {
        &self.generation
    }

    pub fn oversized_response(&mut self) -> Value {
        self.error_response(
            Value::Null,
            "",
            WorkerError::simple("Request exceeds 64 MiB metadata capacity"),
        )
    }

    pub fn handle_line(&mut self, line: &[u8]) -> Value {
        if line.len() > MAX_REQUEST_BYTES {
            return self.oversized_response();
        }
        let request: Value = match serde_json::from_slice(line) {
            Ok(value) => value,
            Err(error) => {
                return self.error_response(
                    Value::Null,
                    "",
                    WorkerError::simple(format!("Invalid JSON request: {error}")),
                );
            }
        };
        self.handle_request(&request)
    }

    pub fn handle_request(&mut self, request: &Value) -> Value {
        let object = match request.as_object() {
            Some(object) => object,
            None => {
                return self.error_response(
                    Value::Null,
                    "",
                    WorkerError::simple("Expected a JSON-RPC request object"),
                );
            }
        };
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        let revision = object
            .get("revision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let method = object
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        let outcome: Result<Outcome, WorkerError> = (|| {
            if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err(WorkerError::simple("Unsupported JSON-RPC version"));
            }
            if !number_equals_one(object.get("protocol_version")) {
                return Err(WorkerError::simple("Unsupported private protocol version"));
            }
            if object.get("worker_generation").and_then(Value::as_str)
                != Some(self.generation.as_str())
            {
                return Err(WorkerError::simple("Worker generation mismatch"));
            }
            match object.get("producer") {
                None => {}
                Some(Value::String(producer)) if producer == PRODUCER => {}
                Some(_) => {
                    return Err(WorkerError::simple("Incompatible geometry producer"));
                }
            }
            if let Some(protocol) = object.get("producer_protocol") {
                if protocol.as_str() != Some(PROTOCOL) {
                    return Err(WorkerError::simple("Incompatible native protocol"));
                }
            }
            if revision.is_empty() || method.is_empty() {
                return Err(WorkerError::simple("Request requires revision and method"));
            }
            let params = match object.get("params") {
                None => json!({}),
                Some(value) if value.is_object() => value.clone(),
                Some(_) => {
                    return Err(WorkerError::new(
                        "INVALID_PARAMETER",
                        "Request params must be an object",
                    ));
                }
            };
            self.state.dispatch(&method, &params, &revision)
        })();

        match outcome {
            Ok(outcome) => self.success_response(id, &revision, outcome),
            Err(mut error) => {
                if matches!(method.as_str(), "inspect" | "export") {
                    error.code = "UNSUPPORTED_OPERATION".to_owned();
                    if error.corrective_action.as_deref() == Some("provide a valid parameter value")
                    {
                        error.corrective_action = None;
                    }
                }
                self.error_response(id, &revision, error)
            }
        }
    }

    fn success_response(&self, id: Value, revision: &str, outcome: Outcome) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "protocol_version": 1,
            "worker_generation": self.generation,
            "producer": PRODUCER,
            "producer_protocol": PROTOCOL,
            "revision": revision,
            "progress": Value::Null,
            "logs": outcome.logs,
            "logs_truncated": false,
            "result": outcome.result,
            "geometry_cache": Value::Null,
            "display_cache_policy": outcome
                .display_cache_policy
                .map(Value::String)
                .unwrap_or(Value::Null),
        })
    }

    fn error_response(&self, id: Value, revision: &str, error: WorkerError) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "protocol_version": 1,
            "worker_generation": self.generation,
            "producer": PRODUCER,
            "producer_protocol": PROTOCOL,
            "revision": revision,
            "progress": Value::Null,
            "logs": "",
            "logs_truncated": false,
            "error": {
                "code": -32000,
                "message": error.message,
                "data": error.data(),
            },
        })
    }
}

fn number_equals_one(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(number)) => {
            number.as_i64() == Some(1) || number.as_u64() == Some(1) || number.as_f64() == Some(1.0)
        }
        _ => false,
    }
}
