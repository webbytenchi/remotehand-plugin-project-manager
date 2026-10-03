use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const PLUGIN_ID: &str = "remotehand.project-manager";
const PLUGIN_VERSION: &str = "0.1.0";
const API_VERSION: u32 = 1;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const STATE_KEY: &str = "project-state-v1";
const MAX_RECENT_PROJECTS: usize = 12;
const MAX_EXPANDED_PATHS: usize = 512;
const MAX_FILTER_RESULTS: usize = 500;
const MAX_FILTER_VISITED: usize = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct StoredState {
    last_project_path: Option<String>,
    recent_projects: Vec<String>,
    project_ui: BTreeMap<String, ProjectUiState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
struct ProjectUiState {
    expanded_paths: Vec<String>,
    selected_path: Option<String>,
    scroll_top: u64,
}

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

fn load_state(
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<StoredState, String> {
    let result = host_call("storage.get", json!({ "key": STATE_KEY }))?;
    match result.get("value") {
        None | Some(Value::Null) => Ok(StoredState::default()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| format!("invalid Project Manager state: {error}")),
    }
}

fn save_state(
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
    state: &StoredState,
) -> Result<(), String> {
    host_call(
        "storage.set",
        json!({ "key": STATE_KEY, "value": state }),
    )?;
    Ok(())
}

fn saved_project_path(
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<Option<String>, String> {
    Ok(load_state(host_call)?.last_project_path)
}

fn project_display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| path.to_string())
}

fn touch_recent_project(state: &mut StoredState, path: &str) {
    state.recent_projects.retain(|value| value != path);
    state.recent_projects.insert(0, path.to_string());
    state.recent_projects.truncate(MAX_RECENT_PROJECTS);
    state.last_project_path = Some(path.to_string());
}

fn open_project_path(
    path: &str,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let canonical = validate_project_path(path)?;
    let mut state = load_state(host_call)?;
    touch_recent_project(&mut state, &canonical);
    save_state(host_call, &state)?;
    Ok(json!({ "opened": true, "path": canonical }))
}

fn recent_projects(
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let state = load_state(host_call)?;
    let entries: Vec<Value> = state
        .recent_projects
        .iter()
        .map(|path| {
            let available = fs::metadata(path).map(|metadata| metadata.is_dir()).unwrap_or(false);
            json!({
                "path": path,
                "name": project_display_name(path),
                "available": available
            })
        })
        .collect();
    Ok(json!({ "projects": entries }))
}

fn normalize_project_ui_state(root: &str, state: ProjectUiState) -> Result<ProjectUiState, String> {
    let root = canonical_project_root(root)?;
    let mut expanded_paths = Vec::new();

    for path in state.expanded_paths.into_iter().take(MAX_EXPANDED_PATHS) {
        if path.len() > 32768 {
            continue;
        }
        let Ok(canonical) = dunce::canonicalize(Path::new(&path)) else {
            continue;
        };
        if canonical.starts_with(&root) && canonical.is_dir() {
            let text = canonical.to_string_lossy().into_owned();
            if !expanded_paths.contains(&text) {
                expanded_paths.push(text);
            }
        }
    }

    let selected_path = state.selected_path.and_then(|path| {
        if path.len() > 32768 {
            return None;
        }
        resolve_project_entry(&root.to_string_lossy(), &path)
            .ok()
            .map(|value| value.to_string_lossy().into_owned())
    });

    Ok(ProjectUiState {
        expanded_paths,
        selected_path,
        scroll_top: state.scroll_top.min(10_000_000),
    })
}

fn filter_project_entries(root: &str, query: &str) -> Result<Value, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(json!({ "matches": [] }));
    }
    if query.len() > 256 {
        return Err("filter text is too long".to_string());
    }

    let root = canonical_project_root(root)?;
    let needle = query.to_ascii_lowercase();
    let mut matches = Vec::new();
    let mut stack = vec![root.clone()];
    let mut visited = 0usize;
    let mut truncated = false;

    while let Some(directory) = stack.pop() {
        let read_dir = match fs::read_dir(&directory) {
            Ok(value) => value,
            Err(_) => continue,
        };

        for item in read_dir {
            visited = visited.saturating_add(1);
            if visited > MAX_FILTER_VISITED {
                truncated = true;
                break;
            }
            let Ok(item) = item else { continue };
            let path = item.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else { continue };
            let file_type = metadata.file_type();
            let kind = if file_type.is_symlink() {
                "symlink"
            } else if file_type.is_dir() {
                "directory"
            } else if file_type.is_file() {
                "file"
            } else {
                "other"
            };

            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();

            if relative.to_ascii_lowercase().contains(&needle) {
                matches.push(json!({
                    "name": item.file_name().to_string_lossy(),
                    "path": path.to_string_lossy(),
                    "relativePath": relative,
                    "kind": kind
                }));
                if matches.len() >= MAX_FILTER_RESULTS {
                    truncated = true;
                    break;
                }
            }

            if file_type.is_dir() && !file_type.is_symlink() {
                stack.push(path);
            }
        }

        if truncated {
            break;
        }
    }

    matches.sort_by(|left, right| {
        left.get("relativePath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase()
            .cmp(
                &right
                    .get("relativePath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            )
    });

    Ok(json!({
        "matches": matches,
        "truncated": truncated
    }))
}

fn list_project_directory(root: &str, requested: Option<&str>) -> Result<Value, String> {
    let root = dunce::canonicalize(Path::new(root))
        .map_err(|error| format!("cannot open project {root}: {error}"))?;
    if !root.is_dir() {
        return Err("saved project path is not a directory".to_string());
    }

    let requested = requested.unwrap_or_else(|| root.to_str().unwrap_or(""));
    let directory = dunce::canonicalize(Path::new(requested))
        .map_err(|error| format!("cannot open project folder {requested}: {error}"))?;
    if !directory.starts_with(&root) {
        return Err("requested folder is outside the open project".to_string());
    }
    if !directory.is_dir() {
        return Err("requested project path is not a directory".to_string());
    }

    let mut entries = Vec::new();
    let read_dir = fs::read_dir(&directory)
        .map_err(|error| format!("cannot list project folder {}: {error}", directory.display()))?;

    for entry in read_dir {
        let entry = entry.map_err(|error| format!("cannot read project entry: {error}"))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("cannot inspect project entry {}: {error}", path.display()))?;
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink() {
            "symlink"
        } else if file_type.is_dir() {
            "directory"
        } else if file_type.is_file() {
            "file"
        } else {
            "other"
        };

        entries.push(json!({
            "name": entry.file_name().to_string_lossy(),
            "path": path.to_string_lossy(),
            "kind": kind
        }));
    }

    entries.sort_by(|left, right| {
        let left_dir = left.get("kind").and_then(Value::as_str) == Some("directory");
        let right_dir = right.get("kind").and_then(Value::as_str) == Some("directory");
        right_dir.cmp(&left_dir).then_with(|| {
            let left_name = left.get("name").and_then(Value::as_str).unwrap_or("");
            let right_name = right.get("name").and_then(Value::as_str).unwrap_or("");
            left_name
                .to_ascii_lowercase()
                .cmp(&right_name.to_ascii_lowercase())
                .then_with(|| left_name.cmp(right_name))
        })
    });

    Ok(json!({
        "rootPath": root.to_string_lossy(),
        "path": directory.to_string_lossy(),
        "entries": entries
    }))
}

fn resolve_project_file(root: &str, requested: &str) -> Result<String, String> {
    if requested.trim().is_empty() {
        return Err("file path is required".to_string());
    }

    let root = dunce::canonicalize(Path::new(root))
        .map_err(|error| format!("cannot open project {root}: {error}"))?;
    if !root.is_dir() {
        return Err("saved project path is not a directory".to_string());
    }

    let file = dunce::canonicalize(Path::new(requested))
        .map_err(|error| format!("cannot open {requested}: {error}"))?;
    if !file.starts_with(&root) {
        return Err("requested file is outside the open project".to_string());
    }

    let metadata = fs::metadata(&file)
        .map_err(|error| format!("cannot inspect {}: {error}", file.display()))?;
    if !metadata.is_file() {
        return Err("Open in Editor requires a regular file".to_string());
    }

    Ok(file.to_string_lossy().into_owned())
}

fn validate_leaf_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() { return Err("name is required".to_string()); }
    if trimmed == "." || trimmed == ".." || trimmed.len() > 255 {
        return Err("invalid file or folder name".to_string());
    }
    let path = Path::new(trimmed);
    if path.is_absolute() || path.components().count() != 1 {
        return Err("name must not contain a path".to_string());
    }
    Ok(trimmed)
}

fn canonical_project_root(root: &str) -> Result<PathBuf, String> {
    let root = dunce::canonicalize(Path::new(root))
        .map_err(|error| format!("cannot open project {root}: {error}"))?;
    if !root.is_dir() { return Err("saved project path is not a directory".to_string()); }
    Ok(root)
}

fn resolve_project_directory(root: &str, requested: &str) -> Result<PathBuf, String> {
    let root = canonical_project_root(root)?;
    let directory = dunce::canonicalize(Path::new(requested))
        .map_err(|error| format!("cannot open project folder {requested}: {error}"))?;
    if !directory.starts_with(&root) { return Err("requested folder is outside the open project".to_string()); }
    if !directory.is_dir() { return Err("requested project path is not a directory".to_string()); }
    Ok(directory)
}

fn resolve_project_entry(root: &str, requested: &str) -> Result<PathBuf, String> {
    if requested.trim().is_empty() { return Err("path is required".to_string()); }
    let root = canonical_project_root(root)?;
    let requested = Path::new(requested);
    let name = requested.file_name().ok_or_else(|| "operation is not supported on the project root".to_string())?;
    let parent = requested.parent().ok_or_else(|| "cannot resolve project entry parent".to_string())?;
    let parent = dunce::canonicalize(parent)
        .map_err(|error| format!("cannot open {}: {error}", parent.display()))?;
    if !parent.starts_with(&root) { return Err("requested path is outside the open project".to_string()); }
    let resolved = parent.join(name);
    fs::symlink_metadata(&resolved)
        .map_err(|error| format!("cannot inspect {}: {error}", resolved.display()))?;
    Ok(resolved)
}

fn create_project_entry(root: &str, parent: &str, name: &str, directory: bool) -> Result<Value, String> {
    let parent = resolve_project_directory(root, parent)?;
    let name = validate_leaf_name(name)?;
    let target = parent.join(name);
    if target.exists() { return Err(format!("already exists: {}", target.display())); }
    if directory {
        fs::create_dir(&target).map_err(|error| format!("cannot create {}: {error}", target.display()))?;
    } else {
        fs::OpenOptions::new().write(true).create_new(true).open(&target)
            .map_err(|error| format!("cannot create {}: {error}", target.display()))?;
    }
    Ok(json!({ "path": target.to_string_lossy() }))
}

fn rename_project_entry(root: &str, requested: &str, name: &str) -> Result<Value, String> {
    let source = resolve_project_entry(root, requested)?;
    let name = validate_leaf_name(name)?;
    let parent = source.parent().ok_or_else(|| "cannot rename the project root".to_string())?;
    let target = parent.join(name);
    if target == source { return Ok(json!({ "path": source.to_string_lossy() })); }
    if target.exists() { return Err(format!("already exists: {}", target.display())); }
    fs::rename(&source, &target)
        .map_err(|error| format!("cannot rename {}: {error}", source.display()))?;
    Ok(json!({ "path": target.to_string_lossy() }))
}

fn delete_project_entry(root: &str, requested: &str) -> Result<Value, String> {
    let target = resolve_project_entry(root, requested)?;
    trash::delete(&target)
        .map_err(|error| format!("cannot move {} to Recycle Bin/Trash: {error}", target.display()))?;
    Ok(json!({ "deleted": true }))
}

fn normalize_project_sources(root: &str, requested: &[String]) -> Result<Vec<PathBuf>, String> {
    if requested.is_empty() {
        return Err("at least one project item is required".to_string());
    }
    if requested.len() > 500 {
        return Err("too many project items selected".to_string());
    }

    let mut sources = Vec::<PathBuf>::new();
    for path in requested {
        let resolved = resolve_project_entry(root, path)?;
        let metadata = fs::symlink_metadata(&resolved)
            .map_err(|error| format!("cannot inspect {}: {error}", resolved.display()))?;
        if metadata.file_type().is_symlink() || (!metadata.is_file() && !metadata.is_dir()) {
            return Err(format!(
                "copy, cut, and batch delete support regular files and folders only: {}",
                resolved.display()
            ));
        }
        if !sources.contains(&resolved) {
            sources.push(resolved);
        }
    }

    sources.sort_by_key(|path| path.components().count());
    let mut normalized = Vec::<PathBuf>::new();
    for source in sources {
        if normalized.iter().any(|parent| source.starts_with(parent)) {
            continue;
        }
        normalized.push(source);
    }
    Ok(normalized)
}

fn copy_directory_recursive(source: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir(target)
        .map_err(|error| format!("cannot create {}: {error}", target.display()))?;

    for entry in fs::read_dir(source)
        .map_err(|error| format!("cannot read {}: {error}", source.display()))?
    {
        let entry = entry.map_err(|error| format!("cannot read folder entry: {error}"))?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        let metadata = fs::symlink_metadata(&source_path)
            .map_err(|error| format!("cannot inspect {}: {error}", source_path.display()))?;

        if metadata.file_type().is_symlink() {
            return Err(format!(
                "copying symbolic links is not supported: {}",
                source_path.display()
            ));
        } else if metadata.is_dir() {
            copy_directory_recursive(&source_path, &target_path)?;
        } else if metadata.is_file() {
            fs::copy(&source_path, &target_path)
                .map_err(|error| format!("cannot copy {}: {error}", source_path.display()))?;
        } else {
            return Err(format!("unsupported project item: {}", source_path.display()));
        }
    }
    Ok(())
}

fn paste_project_entries(
    root: &str,
    requested: &[String],
    destination: &str,
    cut: bool,
) -> Result<Value, String> {
    let root_path = canonical_project_root(root)?;
    let destination = resolve_project_directory(root, destination)?;
    let sources = normalize_project_sources(root, requested)?;

    let mut operations = Vec::<(PathBuf, PathBuf, bool)>::new();
    for source in sources {
        let name = source
            .file_name()
            .ok_or_else(|| "cannot paste the project root".to_string())?;
        let target = destination.join(name);
        if target.exists() {
            return Err(format!("already exists: {}", target.display()));
        }

        let metadata = fs::symlink_metadata(&source)
            .map_err(|error| format!("cannot inspect {}: {error}", source.display()))?;
        let is_dir = metadata.is_dir();
        if is_dir && destination.starts_with(&source) {
            return Err("cannot paste a folder into itself or one of its descendants".to_string());
        }
        if !target.starts_with(&root_path) {
            return Err("paste destination is outside the open project".to_string());
        }
        operations.push((source, target, is_dir));
    }

    let mut pasted = Vec::<Value>::new();
    for (source, target, is_dir) in operations {
        if cut {
            fs::rename(&source, &target)
                .map_err(|error| format!("cannot move {}: {error}", source.display()))?;
        } else if is_dir {
            copy_directory_recursive(&source, &target)?;
        } else {
            fs::copy(&source, &target)
                .map_err(|error| format!("cannot copy {}: {error}", source.display()))?;
        }
        pasted.push(json!({
            "sourcePath": source.to_string_lossy(),
            "path": target.to_string_lossy(),
            "kind": if is_dir { "directory" } else { "file" }
        }));
    }

    Ok(json!({ "items": pasted, "cut": cut }))
}

fn delete_project_entries(root: &str, requested: &[String]) -> Result<Value, String> {
    let sources = normalize_project_sources(root, requested)?;
    let count = sources.len();
    for source in sources {
        trash::delete(&source)
            .map_err(|error| format!("cannot move {} to Recycle Bin/Trash: {error}", source.display()))?;
    }
    Ok(json!({ "deleted": count }))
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
            open_project_path(path, host_call)
        }
        "project.restore" => {
            let state = load_state(host_call)?;
            let Some(path) = state.last_project_path else {
                return Ok(json!({ "available": false }));
            };
            match validate_project_path(&path) {
                Ok(canonical) => Ok(json!({ "available": true, "path": canonical })),
                Err(_) => Ok(json!({ "available": false, "path": path })),
            }
        }
        "project.open-path" => {
            #[derive(Deserialize)]
            struct Params { path: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid open-project request: {error}"))?;
            open_project_path(&params.path, host_call)
        }
        "project.recent" => recent_projects(host_call),
        "project.remove-recent" => {
            #[derive(Deserialize)]
            struct Params { path: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid remove-recent request: {error}"))?;
            let mut state = load_state(host_call)?;
            state.recent_projects.retain(|value| value != &params.path);
            save_state(host_call, &state)?;
            Ok(json!({ "removed": true }))
        }
        "project.ui-state.get" => {
            let state = load_state(host_call)?;
            let Some(root) = state.last_project_path else {
                return Ok(json!({ "state": ProjectUiState::default() }));
            };
            let ui_state = state.project_ui.get(&root).cloned().unwrap_or_default();
            Ok(json!({ "state": ui_state }))
        }
        "project.ui-state.set" => {
            let parsed: ProjectUiState = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid project UI state: {error}"))?;
            let mut state = load_state(host_call)?;
            let Some(root) = state.last_project_path.clone() else {
                return Err("no project is open".to_string());
            };
            let normalized = normalize_project_ui_state(&root, parsed)?;
            state.project_ui.insert(root, normalized);
            save_state(host_call, &state)?;
            Ok(json!({ "stored": true }))
        }
        "project.filter" => {
            #[derive(Deserialize)]
            struct Params { query: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid project filter request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else {
                return Err("no project is open".to_string());
            };
            filter_project_entries(&root, &params.query)
        }
        "project.list" => {
            let Some(root) = saved_project_path(host_call)? else {
                return Err("no project is open".to_string());
            };
            let requested = request.params.get("path").and_then(Value::as_str);
            list_project_directory(&root, requested)
        }
        "project.create-file" => {
            #[derive(Deserialize)]
            struct Params { parent: String, name: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid create-file request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            create_project_entry(&root, &params.parent, &params.name, false)
        }
        "project.create-folder" => {
            #[derive(Deserialize)]
            struct Params { parent: String, name: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid create-folder request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            create_project_entry(&root, &params.parent, &params.name, true)
        }
        "project.rename" => {
            #[derive(Deserialize)]
            struct Params { path: String, name: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid rename request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            rename_project_entry(&root, &params.path, &params.name)
        }
        "project.delete" => {
            #[derive(Deserialize)]
            struct Params { path: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid delete request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            delete_project_entry(&root, &params.path)
        }
        "project.delete-many" => {
            #[derive(Deserialize)]
            struct Params { paths: Vec<String> }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid batch delete request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            delete_project_entries(&root, &params.paths)
        }
        "project.paste" => {
            #[derive(Deserialize)]
            struct Params {
                paths: Vec<String>,
                destination: String,
                cut: bool,
            }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid paste request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            paste_project_entries(&root, &params.paths, &params.destination, params.cut)
        }
        "project.copy-path" => {
            #[derive(Deserialize)]
            struct Params { path: String }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid copy-path request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else { return Err("no project is open".to_string()); };
            let path = resolve_project_entry(&root, &params.path)?;
            host_call("clipboard.write", json!({ "text": path.to_string_lossy() }))?;
            Ok(json!({ "copied": true }))
        }
        "integration.status" => {
            let result = host_call(
                "plugin.available",
                json!({ "pluginId": "remotehand.editor" }),
            )?;
            Ok(json!({
                "editorAvailable": result
                    .get("available")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            }))
        }
        "integration.open-editor" => {
            #[derive(Deserialize)]
            struct Params {
                path: String,
            }
            let params: Params = serde_json::from_value(request.params.clone())
                .map_err(|error| format!("invalid Open in Editor request: {error}"))?;
            let Some(root) = saved_project_path(host_call)? else {
                return Err("no project is open".to_string());
            };
            let canonical = resolve_project_file(&root, &params.path)?;
            let available = host_call(
                "plugin.available",
                json!({ "pluginId": "remotehand.editor" }),
            )?
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
            if !available {
                return Err("RemoteHand Editor is not installed or enabled".to_string());
            }

            host_call(
                "plugin.open_panel",
                json!({
                    "pluginId": "remotehand.editor",
                    "panelId": "editor",
                    "context": { "path": canonical }
                }),
            )?;
            Ok(json!({ "opened": true }))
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


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn request(method: &str) -> HostRequest {
        HostRequest {
            message_type: "host.request".to_string(),
            request_id: 1,
            method: method.to_string(),
            params: Value::Null,
        }
    }

    fn test_directory(name: &str) -> std::path::PathBuf {
        let suffix = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "remotehand-project-manager-{name}-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test directory");
        path
    }

    #[test]
    fn project_open_cancellation_does_not_write_state() {
        let mut calls = Vec::<String>::new();
        let mut host_call = |method: &str, _params: Value| {
            calls.push(method.to_string());
            Ok(json!({ "opened": false }))
        };

        let result = dispatch(&request("project.open"), &mut host_call).expect("project.open");

        assert_eq!(result, json!({ "opened": false }));
        assert_eq!(calls, vec!["folder.open"]);
    }

    #[test]
    fn project_open_validates_and_persists_selected_directory() {
        let directory = test_directory("open");
        let selected = directory.to_string_lossy().into_owned();
        let expected = dunce::canonicalize(&directory)
            .expect("canonicalize test directory")
            .to_string_lossy()
            .into_owned();
        let mut storage_payload = None;

        let mut host_call = |method: &str, params: Value| match method {
            "folder.open" => Ok(json!({ "opened": true, "path": selected })),
            "storage.get" => Ok(json!({ "value": null })),
            "storage.set" => {
                storage_payload = Some(params);
                Ok(json!({ "stored": true }))
            }
            other => Err(format!("unexpected host method: {other}")),
        };

        let result = dispatch(&request("project.open"), &mut host_call).expect("project.open");

        assert_eq!(result, json!({ "opened": true, "path": expected }));
        let stored = storage_payload.expect("stored state");
        assert_eq!(stored["key"], STATE_KEY);
        assert_eq!(stored["value"]["lastProjectPath"], expected);
        assert_eq!(stored["value"]["recentProjects"][0], expected);
        assert_eq!(stored["value"]["projectUi"], json!({}));

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn project_restore_returns_saved_directory_when_available() {
        let directory = test_directory("restore");
        let saved = directory.to_string_lossy().into_owned();
        let expected = dunce::canonicalize(&directory)
            .expect("canonicalize test directory")
            .to_string_lossy()
            .into_owned();

        let mut host_call = |method: &str, params: Value| {
            assert_eq!(method, "storage.get");
            assert_eq!(params, json!({ "key": STATE_KEY }));
            Ok(json!({
                "value": {
                    "lastProjectPath": saved
                }
            }))
        };

        let result =
            dispatch(&request("project.restore"), &mut host_call).expect("project.restore");

        assert_eq!(result, json!({ "available": true, "path": expected }));

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn project_restore_handles_missing_directory_gracefully() {
        let missing = std::env::temp_dir().join(format!(
            "remotehand-project-manager-missing-{}-{}",
            std::process::id(),
            TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let saved = missing.to_string_lossy().into_owned();

        let mut host_call = |_method: &str, _params: Value| {
            Ok(json!({
                "value": {
                    "lastProjectPath": saved
                }
            }))
        };

        let result =
            dispatch(&request("project.restore"), &mut host_call).expect("project.restore");

        assert_eq!(result, json!({ "available": false, "path": saved }));
    }
    #[test]
    fn project_list_sorts_directories_before_files() {
        let root = test_directory("list");
        fs::create_dir_all(root.join("z-folder")).expect("create folder");
        fs::create_dir_all(root.join("a-folder")).expect("create folder");
        fs::write(root.join("b.txt"), "b").expect("write file");
        fs::write(root.join("a.txt"), "a").expect("write file");

        let saved = root.to_string_lossy().into_owned();
        let mut host_call = |_method: &str, _params: Value| {
            Ok(json!({
                "value": {
                    "lastProjectPath": saved
                }
            }))
        };

        let result = dispatch(&request("project.list"), &mut host_call).expect("project.list");
        let names: Vec<&str> = result["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["name"].as_str().expect("name"))
            .collect();

        assert_eq!(names, vec!["a-folder", "z-folder", "a.txt", "b.txt"]);

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn project_list_rejects_paths_outside_project_root() {
        let root = test_directory("boundary-root");
        let outside = test_directory("boundary-outside");
        let saved = root.to_string_lossy().into_owned();
        let outside_path = outside.to_string_lossy().into_owned();

        let mut req = request("project.list");
        req.params = json!({ "path": outside_path });

        let mut host_call = |_method: &str, _params: Value| {
            Ok(json!({
                "value": {
                    "lastProjectPath": saved
                }
            }))
        };

        let error = dispatch(&req, &mut host_call).expect_err("outside path must fail");
        assert_eq!(error, "requested folder is outside the open project");

        fs::remove_dir_all(root).expect("remove root test directory");
        fs::remove_dir_all(outside).expect("remove outside test directory");
    }

    #[test]
    fn integration_status_reflects_editor_availability() {
        let mut available_call = |method: &str, params: Value| {
            assert_eq!(method, "plugin.available");
            assert_eq!(params, json!({ "pluginId": "remotehand.editor" }));
            Ok(json!({ "available": true }))
        };

        let result =
            dispatch(&request("integration.status"), &mut available_call).expect("status");
        assert_eq!(result, json!({ "editorAvailable": true }));
    }

    #[test]
    fn open_editor_revalidates_project_file_and_routes_context() {
        let root = test_directory("open-editor");
        let file = root.join("README.md");
        fs::write(&file, "# Project").expect("write file");

        let saved = root.to_string_lossy().into_owned();
        let requested = file.to_string_lossy().into_owned();
        let expected = dunce::canonicalize(&file)
            .expect("canonicalize file")
            .to_string_lossy()
            .into_owned();

        let mut req = request("integration.open-editor");
        req.params = json!({ "path": requested });

        let mut calls = Vec::<String>::new();
        let mut host_call = |method: &str, params: Value| {
            calls.push(method.to_string());
            match method {
                "storage.get" => Ok(json!({
                    "value": {
                        "lastProjectPath": saved
                    }
                })),
                "plugin.available" => {
                    assert_eq!(params, json!({ "pluginId": "remotehand.editor" }));
                    Ok(json!({ "available": true }))
                }
                "plugin.open_panel" => {
                    assert_eq!(params["pluginId"], "remotehand.editor");
                    assert_eq!(params["panelId"], "editor");
                    assert_eq!(params["context"]["path"], expected);
                    Ok(json!({ "opened": true }))
                }
                other => Err(format!("unexpected host method: {other}")),
            }
        };

        let result = dispatch(&req, &mut host_call).expect("open editor");
        assert_eq!(result, json!({ "opened": true }));
        assert_eq!(
            calls,
            vec!["storage.get", "plugin.available", "plugin.open_panel"]
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn open_editor_rejects_file_outside_project_root() {
        let root = test_directory("editor-boundary-root");
        let outside = test_directory("editor-boundary-outside");
        let outside_file = outside.join("outside.bin");
        fs::write(&outside_file, [1u8, 2, 3]).expect("write outside file");

        let saved = root.to_string_lossy().into_owned();
        let requested = outside_file.to_string_lossy().into_owned();

        let mut req = request("integration.open-editor");
        req.params = json!({ "path": requested });

        let mut host_call = |method: &str, _params: Value| {
            assert_eq!(method, "storage.get");
            Ok(json!({
                "value": {
                    "lastProjectPath": saved
                }
            }))
        };

        let error = dispatch(&req, &mut host_call).expect_err("outside file must fail");
        assert_eq!(error, "requested file is outside the open project");

        fs::remove_dir_all(root).expect("remove root test directory");
        fs::remove_dir_all(outside).expect("remove outside test directory");
    }

    #[test]
    fn create_and_rename_project_entries_stay_inside_root() {
        let root = test_directory("actions");
        let root_text = root.to_string_lossy().into_owned();
        let file = create_project_entry(&root_text, &root_text, "hello.txt", false).expect("create file");
        assert!(Path::new(file["path"].as_str().unwrap()).is_file());
        let folder = create_project_entry(&root_text, &root_text, "src", true).expect("create folder");
        assert!(Path::new(folder["path"].as_str().unwrap()).is_dir());
        let renamed = rename_project_entry(&root_text, file["path"].as_str().unwrap(), "renamed.txt").expect("rename file");
        assert!(Path::new(renamed["path"].as_str().unwrap()).is_file());
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn project_actions_reject_parent_outside_project_root() {
        let root = test_directory("action-boundary-root");
        let outside = test_directory("action-boundary-outside");
        let error = create_project_entry(&root.to_string_lossy(), &outside.to_string_lossy(), "bad.txt", false)
            .expect_err("outside parent must fail");
        assert_eq!(error, "requested folder is outside the open project");
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn copy_path_revalidates_entry_and_uses_host_clipboard() {
        let root = test_directory("copy-path");
        let file = root.join("README.md");
        fs::write(&file, "# Project").unwrap();
        let saved = root.to_string_lossy().into_owned();
        let requested = file.to_string_lossy().into_owned();
        let mut req = request("project.copy-path");
        req.params = json!({ "path": requested });
        let mut copied = None;
        let mut host_call = |method: &str, params: Value| match method {
            "storage.get" => Ok(json!({ "value": { "lastProjectPath": saved } })),
            "clipboard.write" => {
                copied = params.get("text").and_then(Value::as_str).map(str::to_owned);
                Ok(json!({ "written": true }))
            }
            other => Err(format!("unexpected host method: {other}")),
        };
        let result = dispatch(&req, &mut host_call).expect("copy path");
        assert_eq!(result, json!({ "copied": true }));
        assert_eq!(copied.as_deref(), Some(file.to_string_lossy().as_ref()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_rejects_path_outside_project_root() {
        let root = test_directory("rename-boundary-root");
        let outside = test_directory("rename-boundary-outside");
        let outside_file = outside.join("outside.txt");
        fs::write(&outside_file, "outside").unwrap();
        let error = rename_project_entry(&root.to_string_lossy(), &outside_file.to_string_lossy(), "renamed.txt")
            .expect_err("outside rename must fail");
        assert_eq!(error, "requested path is outside the open project");
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn touch_recent_project_deduplicates_and_caps_history() {
        let mut state = StoredState::default();
        for index in 0..20 {
            touch_recent_project(&mut state, &format!("project-{index}"));
        }
        assert_eq!(state.recent_projects.len(), MAX_RECENT_PROJECTS);
        assert_eq!(state.recent_projects[0], "project-19");

        touch_recent_project(&mut state, "project-15");
        assert_eq!(state.recent_projects[0], "project-15");
        assert_eq!(
            state.recent_projects.iter().filter(|value| value.as_str() == "project-15").count(),
            1
        );
    }

    #[test]
    fn project_ui_state_keeps_valid_paths_and_drops_stale_paths() {
        let root = test_directory("ui-state");
        let folder = root.join("src");
        let file = folder.join("main.rs");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, "fn main() {}").unwrap();

        let state = ProjectUiState {
            expanded_paths: vec![
                folder.to_string_lossy().into_owned(),
                root.join("missing").to_string_lossy().into_owned(),
            ],
            selected_path: Some(file.to_string_lossy().into_owned()),
            scroll_top: 12_000_000,
        };

        let normalized =
            normalize_project_ui_state(&root.to_string_lossy(), state).expect("normalize state");
        assert_eq!(normalized.expanded_paths.len(), 1);
        assert_eq!(
            normalized.selected_path.as_deref(),
            Some(file.to_string_lossy().as_ref())
        );
        assert_eq!(normalized.scroll_top, 10_000_000);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn filename_filter_matches_nested_relative_paths() {
        let root = test_directory("filter");
        let nested = root.join("src").join("components");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("Sidebar.tsx"), "x").unwrap();
        fs::write(root.join("README.md"), "x").unwrap();

        let result =
            filter_project_entries(&root.to_string_lossy(), "components").expect("filter project");
        let matches = result["matches"].as_array().unwrap();
        assert!(matches.iter().any(|entry| {
            entry["relativePath"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("components")
        }));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_state_with_only_last_project_path_still_parses() {
        let value = json!({ "lastProjectPath": "C:\\Projects\\demo" });
        let state: StoredState = serde_json::from_value(value).expect("parse legacy state");
        assert_eq!(state.last_project_path.as_deref(), Some("C:\\Projects\\demo"));
        assert!(state.recent_projects.is_empty());
        assert!(state.project_ui.is_empty());
    }

    #[test]
    fn normalize_sources_drops_children_when_parent_is_selected() {
        let root = test_directory("normalize-sources");
        let folder = root.join("folder");
        let child = folder.join("child.txt");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&child, "x").unwrap();

        let requested = vec![
            child.to_string_lossy().into_owned(),
            folder.to_string_lossy().into_owned(),
        ];
        let normalized =
            normalize_project_sources(&root.to_string_lossy(), &requested).expect("normalize");
        assert_eq!(normalized, vec![folder]);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_paste_recursively_copies_folder_inside_project() {
        let root = test_directory("copy-paste");
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("nested").join("file.txt"), "hello").unwrap();

        let result = paste_project_entries(
            &root.to_string_lossy(),
            &[source.to_string_lossy().into_owned()],
            &destination.to_string_lossy(),
            false,
        )
        .expect("copy paste");

        assert_eq!(result["cut"], false);
        assert_eq!(
            fs::read_to_string(destination.join("source").join("nested").join("file.txt")).unwrap(),
            "hello"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cut_paste_moves_multiple_entries_inside_project() {
        let root = test_directory("cut-paste");
        let destination = root.join("destination");
        let file = root.join("file.txt");
        let folder = root.join("folder");
        fs::create_dir_all(&destination).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, "hello").unwrap();

        let result = paste_project_entries(
            &root.to_string_lossy(),
            &[
                file.to_string_lossy().into_owned(),
                folder.to_string_lossy().into_owned(),
            ],
            &destination.to_string_lossy(),
            true,
        )
        .expect("cut paste");

        assert_eq!(result["cut"], true);
        assert!(!file.exists());
        assert!(!folder.exists());
        assert!(destination.join("file.txt").is_file());
        assert!(destination.join("folder").is_dir());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paste_rejects_conflicts_before_mutating_sources() {
        let root = test_directory("paste-conflict");
        let destination = root.join("destination");
        let source = root.join("same.txt");
        fs::create_dir_all(&destination).unwrap();
        fs::write(&source, "source").unwrap();
        fs::write(destination.join("same.txt"), "existing").unwrap();

        let error = paste_project_entries(
            &root.to_string_lossy(),
            &[source.to_string_lossy().into_owned()],
            &destination.to_string_lossy(),
            true,
        )
        .expect_err("conflict must fail");

        assert!(error.contains("already exists"));
        assert!(source.is_file());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paste_rejects_folder_into_its_descendant() {
        let root = test_directory("paste-descendant");
        let folder = root.join("folder");
        let child = folder.join("child");
        fs::create_dir_all(&child).unwrap();

        let error = paste_project_entries(
            &root.to_string_lossy(),
            &[folder.to_string_lossy().into_owned()],
            &child.to_string_lossy(),
            false,
        )
        .expect_err("self descendant paste must fail");

        assert_eq!(
            error,
            "cannot paste a folder into itself or one of its descendants"
        );

        fs::remove_dir_all(root).unwrap();
    }

}
