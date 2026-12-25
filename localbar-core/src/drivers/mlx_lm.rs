use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::process_match;
use crate::driver::{HealthStatus, LaunchPlan, ModelMetadata, ServerDriver, ShutdownPlan};
use crate::types::{
    CanonicalParam, ModelRef, ParamDescriptor, ParamValue, ParamValues, ServerInstanceConfig,
    ServerType,
};

const MLX_LM_SERVER_MODULE: &str = "mlx_lm.server";
const MLX_LM_PACKAGE_MODULE: &str = "mlx_lm";
const MLX_LM_SERVER_SUBCOMMAND: &str = "server";
const MLX_LM_DISTRIBUTION: &str = "mlx-lm";
const PYTHON_MODULE_FLAG: &str = "-m";
const UVX_FROM_FLAG: &str = "--from";
const PYTHON_EXECUTABLE_PREFIX: &str = "python";
const MACOS_FRAMEWORK_PYTHON_SUFFIX: &str = "/Python.app/Contents/MacOS/Python";

pub struct MLXLMDriver {
    pub search_paths: Vec<String>,
}

impl MLXLMDriver {
    pub fn new(search_paths: Vec<String>) -> Self {
        Self { search_paths }
    }
}

#[allow(clippy::derivable_impls)]
impl Default for MLXLMDriver {
    fn default() -> Self {
        Self { search_paths: Vec::new() }
    }
}

impl ServerDriver for MLXLMDriver {
    fn server_type(&self) -> ServerType {
        ServerType::MlxLm
    }

    fn param_schema(&self) -> Vec<ParamDescriptor> {
        vec![
            ParamDescriptor { param: CanonicalParam::ContextLength,   server_flag_name: "--max-kv-size",         modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::Temperature,     server_flag_name: "--temp",                modelfile_param_name: None, default_value: Some(ParamValue::Double(0.0)) },
            ParamDescriptor { param: CanonicalParam::MaxTokens,       server_flag_name: "--max-tokens",          modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::TopK,            server_flag_name: "--top-k",               modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::RepeatPenalty,   server_flag_name: "--repetition-penalty",  modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::PresencePenalty, server_flag_name: "--presence-penalty",    modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::TopP,            server_flag_name: "--top-p",               modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::MinP,            server_flag_name: "--min-p",               modelfile_param_name: None, default_value: None },
            ParamDescriptor { param: CanonicalParam::Seed,            server_flag_name: "--seed",                modelfile_param_name: None, default_value: None },
        ]
    }

    fn launch(
        &self,
        config: &ServerInstanceConfig,
        model: Option<&ModelRef>,
        params: &ParamValues,
    ) -> Result<LaunchPlan, String> {
        let model_key = model
            .map(|m| m.key.as_str())
            .or(config.selected_model_key.as_deref())
            .ok_or("mlx-lm requires a model to launch")?;
        let arguments = build_launch_args(config, model_key, params, &self.param_schema());
        Ok(LaunchPlan {
            executable: config.executable_path.clone(),
            arguments,
            environment: Vec::new(),
            working_directory: None,
        })
    }

    fn stop(&self, _config: &ServerInstanceConfig) -> ShutdownPlan {
        ShutdownPlan { grace_period_secs: 5.0 }
    }

    fn health_check(&self, config: &ServerInstanceConfig) -> HealthStatus {
        let url = format!("{}/health", super::http::base_url(config));
        match super::http::quick_agent().get(&url).call() {
            Ok(_) => HealthStatus::Healthy,
            Err(ureq::Error::Status(_, _)) => {
                HealthStatus::Unhealthy("unexpected status from /health".to_string())
            }
            Err(_) => HealthStatus::Unreachable,
        }
    }

    fn recognises_process(&self, command_line: &str) -> bool {
        let tokens = process_match::tokens(command_line);
        is_module_invocation(&tokens) || is_uvx_invocation(&tokens) || is_script_invocation(&tokens)
    }

    fn list_models(&self, _config: &ServerInstanceConfig) -> Result<Vec<ModelRef>, String> {
        let search_paths = effective_search_paths(&self.search_paths);
        let mut models = Vec::new();
        let mut seen_keys = std::collections::HashSet::new();
        for root in &search_paths {
            let p = Path::new(root);
            scan_hf_root(p, &mut models, &mut seen_keys);
            scan_flat_recursive(p, "", 3, &mut models, &mut seen_keys);
        }
        Ok(models)
    }

    fn switch_requires_restart(&self) -> bool {
        true
    }

    fn switch_model(
        &self,
        _model: &ModelRef,
        _params: &ParamValues,
        _config: &ServerInstanceConfig,
    ) -> Result<(), String> {
        Err("mlx-lm switches models via process restart — call switch_requires_restart first".to_string())
    }

    fn fetch_model_metadata(
        &self,
        model_key: &str,
        _config: &ServerInstanceConfig,
    ) -> Option<ModelMetadata> {
        let config_json = locate_config_json(model_key, &self.search_paths);
        let (parameter_count, quantization) = if let Some(path) = config_json {
            parse_metadata_from_config(model_key, &path)
        } else {
            (parse_parameter_count(model_key), parse_quantization(model_key))
        };
        Some(ModelMetadata { parameter_count, quantization })
    }
}

fn is_module_invocation(tokens: &[&str]) -> bool {
    process_match::has_adjacent_pair(tokens, PYTHON_MODULE_FLAG, MLX_LM_SERVER_MODULE)
        || tokens.windows(3).any(|w| w == [PYTHON_MODULE_FLAG, MLX_LM_PACKAGE_MODULE, MLX_LM_SERVER_SUBCOMMAND])
}

fn is_uvx_invocation(tokens: &[&str]) -> bool {
    tokens.windows(3).any(|w| w == [UVX_FROM_FLAG, MLX_LM_DISTRIBUTION, MLX_LM_SERVER_MODULE])
}

fn is_script_invocation(tokens: &[&str]) -> bool {
    let script = match tokens.first() {
        Some(first) if is_python_interpreter(first) => &tokens[1..],
        _ => tokens,
    };
    process_match::executable_is(script, MLX_LM_SERVER_MODULE)
        || (process_match::executable_is(script, MLX_LM_PACKAGE_MODULE) && script.get(1) == Some(&MLX_LM_SERVER_SUBCOMMAND))
}

fn is_python_interpreter(executable: &str) -> bool {
    process_match::basename(executable).starts_with(PYTHON_EXECUTABLE_PREFIX)
        || executable.ends_with(MACOS_FRAMEWORK_PYTHON_SUFFIX)
}

fn build_launch_args(
    config: &ServerInstanceConfig,
    model_key: &str,
    params: &ParamValues,
    schema: &[ParamDescriptor],
) -> Vec<String> {
    let mut args = crate::launcher::mlx_launch_prefix(&config.executable_path);
    args.extend(["--model".into(), model_key.to_string(), "--host".into(), config.host.clone(), "--port".into(), config.port.to_string()]);
    for desc in schema {
        let Some(value) = params.values.get(&desc.param) else { continue };
        append_param_arg(desc.server_flag_name, value, &mut args);
    }
    args
}

fn append_param_arg(flag: &str, value: &ParamValue, args: &mut Vec<String>) {
    match value {
        ParamValue::Bool(b) => { if *b { args.push(flag.to_string()); } }
        ParamValue::Double(d) => { args.push(flag.to_string()); args.push(d.to_string()); }
        ParamValue::Int(i) => { args.push(flag.to_string()); args.push(i.to_string()); }
        ParamValue::String(s) => { args.push(flag.to_string()); args.push(s.clone()); }
    }
}

fn read_architecture(config_json: &Path) -> Option<String> {
    let text = fs::read_to_string(config_json).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v["model_type"].as_str().map(str::to_owned)
}

fn dir_mtime_secs(path: &Path) -> Option<i64> {
    fs::metadata(path).ok()?.modified().ok()?
        .duration_since(std::time::UNIX_EPOCH).ok()
        .map(|d| d.as_secs() as i64)
}

fn dir_size_bytes(path: &Path) -> Option<i64> {
    let mut total: i64 = 0;
    for entry in fs::read_dir(path).ok()?.flatten() {
        total += entry.metadata().map(|m| m.len() as i64).unwrap_or(0);
    }
    Some(total)
}

fn push_model(
    key: &str,
    display_name: &str,
    publisher: Option<&str>,
    config_json: &Path,
    model_dir: &Path,
    models: &mut Vec<ModelRef>,
    seen_keys: &mut std::collections::HashSet<String>,
) {
    if seen_keys.contains(key) { return; }
    seen_keys.insert(key.to_string());
    models.push(ModelRef {
        key: key.to_string(),
        display_name: display_name.to_string(),
        publisher: publisher.map(str::to_owned),
        architecture: read_architecture(config_json),
        size_bytes: dir_size_bytes(model_dir),
        modified_secs: dir_mtime_secs(model_dir),
    });
}

fn split_display_publisher(rel: &str) -> (&str, Option<&str>) {
    match rel.rfind('/') {
        Some(pos) => {
            let model_name = &rel[pos + 1..];
            let parent = &rel[..pos];
            let publisher = parent.split('/').next_back();
            (model_name, publisher)
        }
        None => (rel, None),
    }
}

fn scan_hf_root(
    root_path: &Path,
    models: &mut Vec<ModelRef>,
    seen_keys: &mut std::collections::HashSet<String>,
) {
    if !root_path.is_dir() { return; }
    let Ok(entries) = fs::read_dir(root_path) else { return };
    for entry in entries.flatten() {
        let dir_name = entry.file_name();
        let dir_name_str = dir_name.to_string_lossy();
        if !dir_name_str.starts_with("models--") { continue; }
        let model_dir = entry.path();
        let snapshots_dir = model_dir.join("snapshots");
        if !snapshots_dir.is_dir() { continue; }
        let Some(snapshot_dir) = canonical_snapshot(&model_dir, &snapshots_dir) else { continue };
        let config_json = snapshot_dir.join("config.json");
        if !config_json.exists() { continue; }
        let model_key = hf_dir_to_model_key(&dir_name_str);
        let (display, publisher) = split_display_publisher(&model_key);
        push_model(&model_key, display, publisher, &config_json, &snapshot_dir, models, seen_keys);
    }
}

fn scan_flat_recursive(
    dir: &Path,
    rel: &str,
    depth: u8,
    models: &mut Vec<ModelRef>,
    seen_keys: &mut std::collections::HashSet<String>,
) {
    if !dir.is_dir() { return; }
    let config_json = dir.join("config.json");
    if !rel.is_empty() && config_json.exists() {
        let (display, publisher) = split_display_publisher(rel);
        push_model(&dir.to_string_lossy(), display, publisher, &config_json, dir, models, seen_keys);
        return;
    }
    if depth == 0 { return; }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("models--") || name_str.starts_with('.') { continue; }
        if !entry.path().is_dir() { continue; }
        let child_rel = if rel.is_empty() {
            name_str.into_owned()
        } else {
            format!("{}/{}", rel, name_str)
        };
        scan_flat_recursive(&entry.path(), &child_rel, depth - 1, models, seen_keys);
    }
}

pub fn hf_dir_to_model_key(dir_name: &str) -> String {
    dir_name
        .strip_prefix("models--")
        .unwrap_or(dir_name)
        .replacen("--", "/", 1)
        .replace("--", "/")
}

pub fn canonical_snapshot(model_dir: &Path, snapshots_dir: &Path) -> Option<PathBuf> {
    let refs_main = model_dir.join("refs").join("main");
    if refs_main.exists() {
        if let Ok(hash) = fs::read_to_string(&refs_main) {
            let hash = hash.trim();
            if !hash.is_empty() {
                let candidate = snapshots_dir.join(hash);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    fs::read_dir(snapshots_dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .max_by_key(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
        .map(|e| e.path())
}

fn effective_search_paths(configured: &[String]) -> Vec<String> {
    if !configured.is_empty() {
        return configured.to_vec();
    }
    hf_cache_default().into_iter().collect()
}

fn hf_cache_default() -> Option<String> {
    if let Ok(hf) = std::env::var("HF_HOME") {
        return Some(hf);
    }
    let home = std::env::var("HOME").ok()?;
    if home.is_empty() { return None; }
    Some(format!("{}/.cache/huggingface/hub", home))
}

fn hf_config_json(root: &Path, hf_dir_name: &str) -> Option<PathBuf> {
    let model_dir = root.join(hf_dir_name);
    let snapshots_dir = model_dir.join("snapshots");
    if !snapshots_dir.is_dir() { return None; }
    let snapshot = canonical_snapshot(&model_dir, &snapshots_dir)?;
    let p = snapshot.join("config.json");
    p.exists().then_some(p)
}

fn locate_config_json(model_key: &str, search_paths: &[String]) -> Option<PathBuf> {
    if Path::new(model_key).is_absolute() {
        let p = Path::new(model_key).join("config.json");
        return p.exists().then_some(p);
    }
    let hf_dir_name = format!("models--{}", model_key.replace('/', "--"));
    for root in effective_search_paths(search_paths) {
        if let Some(p) = hf_config_json(Path::new(&root), &hf_dir_name) { return Some(p); }
    }
    None
}

fn parse_metadata_from_config(model_key: &str, config_path: &Path) -> (Option<String>, Option<String>) {
    let Ok(data) = fs::read_to_string(config_path) else {
        return (parse_parameter_count(model_key), parse_quantization(model_key));
    };
    let json: Value = match serde_json::from_str(&data) {
        Ok(v) => v,
        Err(_) => return (parse_parameter_count(model_key), parse_quantization(model_key)),
    };
    let quantization = json["quantization_config"]["quant_type"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| parse_quantization(model_key));
    let parameter_count = parse_parameter_count(model_key);
    (parameter_count, quantization)
}

pub fn parse_parameter_count(text: &str) -> Option<String> {
    for token in split_tokens(text) {
        let lower = token.to_lowercase();
        if !lower.ends_with('b') || lower.len() < 2 {
            continue;
        }
        let digits = &lower[..lower.len() - 1];
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
            continue;
        }
        if digits.parse::<f64>().is_ok() {
            return Some(format!("{}B", digits.to_uppercase()));
        }
    }
    None
}

pub fn parse_quantization(text: &str) -> Option<String> {
    let lower = text.to_lowercase();

    for bits in ["4", "8", "2", "3", "5", "6"] {
        if lower.contains(&format!("{}bit", bits)) || lower.contains(&format!("{}-bit", bits)) {
            return Some(format!("{}bit", bits));
        }
    }

    let tokens: Vec<&str> = split_tokens(&lower).collect();
    for dtype in ["bf16", "fp16", "f16"] {
        if tokens.contains(&dtype) {
            return Some(dtype.to_string());
        }
    }

    for token in split_tokens(&lower) {
        if token.starts_with('q')
            && token.len() >= 2
            && token.chars().nth(1).is_some_and(|c| c.is_ascii_digit())
            && token.contains('_')
        {
            return Some(token.to_uppercase());
        }
    }

    None
}

fn split_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '.')
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn recognises_mlx_lm_server_processes() {
        for command_line in [
            "uvx --from mlx-lm mlx_lm.server --model mlx-community/Qwen3-4B-4bit --host 127.0.0.1 --port 8080",
            "/opt/homebrew/bin/uvx --from mlx-lm mlx_lm.server --model m --port 8080",
            "python -m mlx_lm.server --model m --port 8080",
            "/usr/bin/python3 -m mlx_lm.server --model m --port 8080",
            "python -m mlx_lm server --model m --port 8080",
            "/Users/me/.cache/uv/archive-v0/abc/bin/python /Users/me/.cache/uv/archive-v0/abc/bin/mlx_lm.server --model m",
            "/Users/me/.local/bin/mlx_lm.server --model m --port 8080",
            "mlx_lm server --model m --port 8080",
            "uv tool run --from mlx-lm mlx_lm.server --model m --host 127.0.0.1 --port 8080",
            "/opt/homebrew/bin/uv tool run --from mlx-lm mlx_lm.server --model m --port 8080",
            "mlx_lm.server --model m --host 127.0.0.1 --port 8080",
        ] {
            assert!(MLXLMDriver::default().recognises_process(command_line), "{command_line}");
        }
    }

    const HOMEBREW_FRAMEWORK_PYTHON: &str = "/opt/homebrew/Cellar/python@3.11/3.11.15_4/Frameworks/Python.framework/Versions/3.11/Resources/Python.app/Contents/MacOS/Python";

    #[test]
    fn recognises_a_homebrew_server_run_by_the_macos_framework_python() {
        for arguments in [
            "/opt/homebrew/bin/mlx_lm.server --model mlx-community/Qwen3-4B-4bit --host 127.0.0.1 --port 8080",
            "/opt/homebrew/bin/mlx_lm server --model m --port 8080",
        ] {
            let command_line = format!("{HOMEBREW_FRAMEWORK_PYTHON} {arguments}");
            assert!(MLXLMDriver::default().recognises_process(&command_line), "{command_line}");
        }
    }

    #[test]
    fn does_not_recognise_non_mlx_lm_server_processes() {
        for command_line in [
            "python3 -m http.server 8090",
            "grep mlx_lm.server",
            "python -m mlx_lm.generate --model m --prompt hi",
            "python -m mlx_lm convert --hf-path m",
            "vim mlx_lm/server.py",
            "tail -f mlx_lm.server.log",
            "ollama serve",
            "",
        ] {
            assert!(!MLXLMDriver::default().recognises_process(command_line), "{command_line}");
        }
    }

    #[test]
    fn does_not_recognise_a_program_that_only_resembles_the_macos_framework_python() {
        for executable in [
            "/Applications/PythonRunner.app/Contents/MacOS/PythonRunner",
            "/Library/Frameworks/Python.framework/Resources/Python.app/Contents/MacOS/PythonRunner",
            "/Applications/MyPython.app/Contents/MacOS/Python",
            "/Applications/Python.app/Contents/Resources/Python",
            "/usr/local/bin/Python",
        ] {
            let command_line = format!("{executable} /opt/homebrew/bin/mlx_lm.server --model m --port 8080");
            assert!(!MLXLMDriver::default().recognises_process(&command_line), "{command_line}");
        }
    }

    #[test]
    fn does_not_recognise_the_macos_framework_python_running_something_else() {
        for arguments in [
            "-m http.server 8090",
            "-m http.server --directory /opt/homebrew/bin/mlx_lm.server",
            "/tmp/other.py /opt/homebrew/bin/mlx_lm.server --model m",
            "/opt/homebrew/bin/mlx_lm.generate --model m",
            "/opt/homebrew/bin/mlx_lm generate --model m",
        ] {
            let command_line = format!("{HOMEBREW_FRAMEWORK_PYTHON} {arguments}");
            assert!(!MLXLMDriver::default().recognises_process(&command_line), "{command_line}");
        }
    }

    #[test]
    fn switch_requires_restart_is_true() {
        assert!(MLXLMDriver::default().switch_requires_restart());
    }

    #[test]
    fn hf_dir_to_key_standard_org_name() {
        assert_eq!(
            hf_dir_to_model_key("models--mlx-community--Qwen2.5-7B-Instruct-4bit"),
            "mlx-community/Qwen2.5-7B-Instruct-4bit"
        );
    }

    #[test]
    fn hf_dir_to_key_simple() {
        assert_eq!(hf_dir_to_model_key("models--org--name"), "org/name");
    }

    #[test]
    fn hf_dir_to_key_three_component_repo() {
        assert_eq!(hf_dir_to_model_key("models--a--b--c"), "a/b/c");
    }

    fn make_snapshot(root: &Path, hash: &str) -> PathBuf {
        let dir = root.join(hash);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.json"), r#"{"model_type":"llama"}"#).unwrap();
        dir
    }

    #[test]
    fn canonical_snapshot_prefers_refs_main() {
        let tmp = TempDir::new().unwrap();
        let model_dir = tmp.path().join("models--org--name");
        let snapshots_dir = model_dir.join("snapshots");
        let refs_dir = model_dir.join("refs");
        fs::create_dir_all(&snapshots_dir).unwrap();
        fs::create_dir_all(&refs_dir).unwrap();

        make_snapshot(&snapshots_dir, "aaa111");
        make_snapshot(&snapshots_dir, "bbb222");
        fs::write(refs_dir.join("main"), "bbb222\n").unwrap();

        let result = canonical_snapshot(&model_dir, &snapshots_dir).unwrap();
        assert_eq!(result.file_name().unwrap(), "bbb222");
    }

    #[test]
    fn canonical_snapshot_falls_back_when_no_refs_main() {
        let tmp = TempDir::new().unwrap();
        let model_dir = tmp.path().join("models--org--name");
        let snapshots_dir = model_dir.join("snapshots");
        fs::create_dir_all(&snapshots_dir).unwrap();

        make_snapshot(&snapshots_dir, "abc123");

        let result = canonical_snapshot(&model_dir, &snapshots_dir).unwrap();
        assert_eq!(result.file_name().unwrap(), "abc123");
    }

    #[test]
    fn list_models_two_snapshots_returns_one_entry() {
        let tmp = TempDir::new().unwrap();
        let hub_root = tmp.path().to_str().unwrap().to_string();

        let model_dir = tmp.path().join("models--mlx-community--Qwen2.5-7B-Instruct-4bit");
        let snapshots_dir = model_dir.join("snapshots");
        let refs_dir = model_dir.join("refs");
        fs::create_dir_all(&snapshots_dir).unwrap();
        fs::create_dir_all(&refs_dir).unwrap();
        make_snapshot(&snapshots_dir, "hash1111");
        make_snapshot(&snapshots_dir, "hash2222");
        fs::write(refs_dir.join("main"), "hash2222").unwrap();

        let driver = driver_for(hub_root);
        let config = dummy_config();
        let models = driver.list_models(&config).unwrap();
        assert_eq!(models.len(), 1, "two snapshots must yield one model entry");
        assert_eq!(models[0].key, "mlx-community/Qwen2.5-7B-Instruct-4bit");
        assert_eq!(models[0].display_name, "Qwen2.5-7B-Instruct-4bit");
        assert_eq!(models[0].publisher.as_deref(), Some("mlx-community"));
    }

    #[test]
    fn list_models_flat_excludes_hidden_dirs() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let hidden = root.join(".hidden-model");
        fs::create_dir_all(&hidden).unwrap();
        fs::write(hidden.join("config.json"), r#"{"model_type":"llama"}"#).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 0, "hidden dirs must be excluded");
    }

    #[test]
    fn list_models_depth1_flat_found_as_model() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let model_dir = root.join("my-local-model");
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("config.json"), r#"{"model_type":"llama"}"#).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].key, model_dir.to_str().unwrap());
        assert_eq!(models[0].display_name, "my-local-model");
        assert_eq!(models[0].publisher, None);
    }

    #[test]
    fn parse_parameter_count_standard_tokens() {
        assert_eq!(parse_parameter_count("Qwen2.5-7B-Instruct"), Some("7B".to_string()));
        assert_eq!(parse_parameter_count("Llama-3.1-70B"), Some("70B".to_string()));
        assert_eq!(parse_parameter_count("phi-1.5b"), Some("1.5B".to_string()));
    }

    #[test]
    fn parse_quantization_nbit() {
        assert_eq!(parse_quantization("Qwen2.5-7B-4bit"), Some("4bit".to_string()));
        assert_eq!(parse_quantization("model-8-bit"), Some("8bit".to_string()));
        assert_eq!(parse_quantization("model-bf16"), Some("bf16".to_string()));
    }

    #[test]
    fn parse_quantization_absent() {
        assert_eq!(parse_quantization("plain-model-7B"), None);
    }

    #[test]
    fn parse_quantization_prefers_longer_dtype_when_both_tokens_present() {
        assert_eq!(
            parse_quantization("model-bf16-f16"),
            Some("bf16".to_string()),
            "bf16 must win over f16 when both dtype tokens are present"
        );
    }

    #[test]
    fn metadata_from_config_falls_back_to_name_when_quant_field_absent() {
        let tmp = TempDir::new().unwrap();
        let config_path = tmp.path().join("config.json");
        fs::write(&config_path, r#"{"model_type":"llama"}"#).unwrap();

        let (parameter_count, quantization) =
            parse_metadata_from_config("Qwen2.5-7B-4bit", &config_path);
        assert_eq!(parameter_count, Some("7B".to_string()));
        assert_eq!(quantization, Some("4bit".to_string()));
    }

    #[test]
    fn metadata_from_config_prefers_quant_type_field_when_present() {
        let tmp = TempDir::new().unwrap();
        let config_path = tmp.path().join("config.json");
        fs::write(&config_path, r#"{"quantization_config":{"quant_type":"int4"}}"#).unwrap();

        let (_, quantization) = parse_metadata_from_config("model-name", &config_path);
        assert_eq!(quantization, Some("int4".to_string()));
    }

    #[test]
    fn list_models_flat_org_model_layout() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let model_dir = root.join("mlx-community").join("gemma-4-e4b-it-4bit");
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("config.json"), r#"{"model_type":"gemma"}"#).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].key, model_dir.to_str().unwrap());
        assert_eq!(models[0].display_name, "gemma-4-e4b-it-4bit");
        assert_eq!(models[0].publisher.as_deref(), Some("mlx-community"));
    }

    #[test]
    fn list_models_flat_and_hf_same_root_deduplicated() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        let model_dir = root.join("models--org--model");
        let snapshots_dir = model_dir.join("snapshots");
        let refs_dir = model_dir.join("refs");
        fs::create_dir_all(&snapshots_dir).unwrap();
        fs::create_dir_all(&refs_dir).unwrap();
        make_snapshot(&snapshots_dir, "abc123");
        fs::write(refs_dir.join("main"), "abc123").unwrap();

        let flat_dir = root.join("froggeric").join("Qwen3-35B-4bit");
        fs::create_dir_all(&flat_dir).unwrap();
        fs::write(flat_dir.join("config.json"), r#"{"model_type":"qwen"}"#).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 2);
        let keys: Vec<_> = models.iter().map(|m| m.key.as_str()).collect();
        assert!(keys.contains(&"org/model"));
        assert!(keys.contains(&flat_dir.to_str().unwrap()));
        let flat = models.iter().find(|m| m.key == flat_dir.to_str().unwrap()).unwrap();
        assert_eq!(flat.publisher.as_deref(), Some("froggeric"));
        assert_eq!(flat.display_name, "Qwen3-35B-4bit");
    }

    #[test]
    fn list_models_flat_ignores_dir_without_config_json() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let model_dir = root.join("someorg").join("incomplete-model");
        fs::create_dir_all(&model_dir).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 0);
    }

    #[test]
    fn list_models_flat_depth3_layout() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let deep_dir = root.join("quantized").join("mlx-community").join("Llama-3-8B-4bit");
        fs::create_dir_all(&deep_dir).unwrap();
        fs::write(deep_dir.join("config.json"), r#"{"model_type":"llama"}"#).unwrap();

        let driver = driver_for(root.to_str().unwrap().to_string());
        let models = driver.list_models(&dummy_config()).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].key, deep_dir.to_str().unwrap());
        assert_eq!(models[0].display_name, "Llama-3-8B-4bit");
        assert_eq!(models[0].publisher.as_deref(), Some("mlx-community"));
    }

    #[test]
    fn bare_and_absolute_uvx_both_launch_with_the_uvx_argument_form() {
        for exe in ["uvx", "/Users/me/.local/bin/uvx"] {
            let config = ServerInstanceConfig::new("t", ServerType::MlxLm, 8080, exe);
            let args = build_launch_args(&config, "m", &ParamValues::default(), &[]);
            assert_eq!(&args[..3], [UVX_FROM_FLAG, MLX_LM_DISTRIBUTION, MLX_LM_SERVER_MODULE], "{exe}");
        }
    }

    #[test]
    fn each_launcher_launches_mlx_lm_server_with_its_own_argument_form() {
        for (exe, prefix) in [
            ("mlx_lm.server", vec![]),
            ("/Users/me/.local/bin/mlx_lm.server", vec![]),
            ("uv", vec!["tool", "run", UVX_FROM_FLAG, MLX_LM_DISTRIBUTION, MLX_LM_SERVER_MODULE]),
            ("/opt/homebrew/bin/python3", vec![PYTHON_MODULE_FLAG, MLX_LM_SERVER_MODULE]),
        ] {
            let config = ServerInstanceConfig::new("t", ServerType::MlxLm, 8080, exe);
            let args = build_launch_args(&config, "m", &ParamValues::default(), &[]);
            assert_eq!(&args[..prefix.len()], prefix.as_slice(), "{exe}");
            assert_eq!(&args[prefix.len()..prefix.len() + 2], ["--model", "m"], "{exe}");
        }
    }

    #[test]
    fn every_launch_form_is_recognised_as_an_mlx_lm_server_process() {
        for exe in ["mlx_lm.server", "/Users/me/.local/bin/mlx_lm.server", "uv", "uvx", "/opt/homebrew/bin/python3"] {
            let config = ServerInstanceConfig::new("t", ServerType::MlxLm, 8080, exe);
            let args = build_launch_args(&config, "m", &ParamValues::default(), &[]);
            let command_line = format!("{exe} {}", args.join(" "));
            assert!(MLXLMDriver::default().recognises_process(&command_line), "{command_line}");
        }
    }

    fn driver_for(search_path: String) -> MLXLMDriver {
        MLXLMDriver::new(vec![search_path])
    }

    fn dummy_config() -> ServerInstanceConfig {
        ServerInstanceConfig::new("test", ServerType::MlxLm, 8080, "/usr/bin/mlx")
    }
}
