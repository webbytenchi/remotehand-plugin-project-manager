use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

const PLUGIN_ID: &str = "remotehand.project-manager";
const PLUGIN_VERSION: &str = "0.1.0";
const API_VERSION: u32 = 1;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const STATE_KEY: &str = "project-state-v1";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginHello<'a> {
    #[serde(rename = "type")]
    message_type: &'static str,
    plugin_id: &'a str,
    api_version: u32,
    plugin_version: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostReady {
    #[serde(rename = "type")]
    message_type: String,
    plugin_id: String,
    api_version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostRequest {
    #[serde(rename = "type")]
    message_type: String,
    request_id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginResponse {
    #[serde(rename = "type")]
    message_type: &'static str,
    request_id: u64,
    ok: bool,
    result: Value,
    error: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginHostRequest<'a> {
    #[serde(rename = "type")]
    message_type: &'static str,
    request_id: u64,
    method: &'a str,
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostResponse {
    #[serde(rename = "type")]
    message_type: String,
    request_id: u64,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: String,
}

fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), String> {
    let payload = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err("frame exceeds Project Manager Plugin API limit".to_string());
    }
    writer
        .write_all(&(payload.len() as u32).to_le_bytes())
        .map_err(|error| error.to_string())?;
    writer.write_all(&payload).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())
}

fn read_frame<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>, String> {
    let mut length = [0u8; 4];
    match reader.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(format!("invalid frame length: {length}"));
    }
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .map_err(|error| error.to_string())?;
    Ok(Some(payload))
}

fn call_host<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    next_request_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    *next_request_id = next_request_id.wrapping_add(1).max(1);
    let request_id = *next_request_id;
    write_frame(
        writer,
        &PluginHostRequest {
            message_type: "plugin.request",
            request_id,
            method,
            params,
        },
    )?;

    let payload = read_frame(reader)?
        .ok_or_else(|| "host closed stream while awaiting host.response".to_string())?;
    let response: HostResponse =
        serde_json::from_slice(&payload).map_err(|error| format!("invalid host.response: {error}"))?;

    if response.message_type != "host.response" || response.request_id != request_id {
        return Err("unexpected host response".to_string());
    }
    if response.ok {
        Ok(response.result)
    } else if response.error.trim().is_empty() {
        Err(format!("host API method {method} failed"))
    } else {
        Err(response.error)
    }
}

fn validate_project_path(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("project path is required".to_string());
    }
    let canonical = dunce::canonicalize(Path::new(path))
        .map_err(|error| format!("cannot open project {path}: {error}"))?;
    let metadata = fs::metadata(&canonical)
        .map_err(|error| format!("cannot inspect project {}: {error}", canonical.display()))?;
    if !metadata.is_dir() {
        return Err("selected project path is not a directory".to_string());
    }
    Ok(canonical.to_string_lossy().into_owned())
}

fn dispatch(
    request: &HostRequest,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    match request.method.as_str() {
        "runtime.ping" => Ok(json!({
            "pluginId": PLUGIN_ID,
            "pluginVersion": PLUGIN_VERSION,
            "apiVersion": API_VERSION,
            "status": "ok"
        })),
        "project.open" => {
            let result = host_call("folder.open", json!({}))?;
            if result.get("opened") == Some(&Value::Bool(false)) {
                return Ok(json!({ "opened": false }));
            }
            let path = result
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "host folder.open did not return a path".to_string())?;
            let canonical = validate_project_path(path)?;
            host_call(
                "storage.set",
                json!({
                    "key": STATE_KEY,
                    "value": { "lastProjectPath": canonical }
                }),
            )?;
            Ok(json!({ "opened": true, "path": canonical }))
        }
        "project.restore" => {
            let result = host_call("storage.get", json!({ "key": STATE_KEY }))?;
            let path = result
                .get("value")
                .and_then(|value| value.get("lastProjectPath"))
                .and_then(Value::as_str);
            let Some(path) = path else {
                return Ok(json!({ "available": false }));
            };
            match validate_project_path(path) {
                Ok(canonical) => Ok(json!({ "available": true, "path": canonical })),
                Err(_) => Ok(json!({ "available": false })),
            }
        }
        method => Err(format!("unsupported plugin method: {method}")),
    }
}

fn run() -> Result<(), String> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();

    write_frame(
        &mut stdout,
        &PluginHello {
            message_type: "plugin.hello",
            plugin_id: PLUGIN_ID,
            api_version: API_VERSION,
            plugin_version: PLUGIN_VERSION,
        },
    )?;

    let payload =
        read_frame(&mut stdin)?.ok_or_else(|| "host closed stream before host.ready".to_string())?;
    let ready: HostReady =
        serde_json::from_slice(&payload).map_err(|error| format!("invalid host.ready: {error}"))?;

    if ready.message_type != "host.ready"
        || ready.plugin_id != PLUGIN_ID
        || ready.api_version != API_VERSION
    {
        return Err("invalid host.ready".to_string());
    }

    let mut next_host_request_id = 0u64;
    while let Some(payload) = read_frame(&mut stdin)? {
        let request: HostRequest =
            serde_json::from_slice(&payload).map_err(|error| format!("invalid host.request: {error}"))?;
        if request.message_type != "host.request" {
            return Err("unexpected Plugin API v1 message".to_string());
        }

        let mut host_call = |method: &str, params: Value| {
            call_host(
                &mut stdin,
                &mut stdout,
                &mut next_host_request_id,
                method,
                params,
            )
        };
        let outcome = dispatch(&request, &mut host_call);
        let response = match outcome {
            Ok(result) => PluginResponse {
                message_type: "plugin.response",
                request_id: request.request_id,
                ok: true,
                result,
                error: String::new(),
            },
            Err(error) => PluginResponse {
                message_type: "plugin.response",
                request_id: request.request_id,
                ok: false,
                result: Value::Null,
                error,
            },
        };
        write_frame(&mut stdout, &response)?;
    }

    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("RemoteHand Project Manager error: {error}");
        std::process::exit(1);
    }
}
