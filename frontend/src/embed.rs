use std::cell::RefCell;
use std::rc::Rc;

use gloo_utils::window;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::warn;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;
use web_sys::{MessageEvent, UrlSearchParams};

use crate::config::{Config, WorkspaceDir};
use crate::editor_dir::valid_filename;
use crate::workspace::valid_workspace_name;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoreBadge {
    pub current: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedUiState {
    pub show_workspace_selector: bool,
    pub show_settings: bool,
    pub show_submit: Option<bool>,
    pub handle_submit: bool,
    pub submit_disabled: bool,
    pub score: Option<ScoreBadge>,
    pub statement_url: Option<String>,
    pub show_statement: bool,
}

impl Default for EmbedUiState {
    fn default() -> Self {
        Self {
            show_workspace_selector: true,
            show_settings: true,
            show_submit: None,
            handle_submit: false,
            submit_disabled: false,
            score: None,
            statement_url: None,
            show_statement: false,
        }
    }
}

impl EmbedUiState {
    pub fn apply_patch(&mut self, patch: Value) -> anyhow::Result<()> {
        let mut val = serde_json::to_value(&*self)?;
        merge_json(&mut val, patch);
        *self = serde_json::from_value(val)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum HostMessage {
    Init {
        #[serde(default)]
        config: Option<Value>,
        #[serde(default)]
        namespace: Option<String>,
        #[serde(default)]
        workspace: Option<String>,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        files: Option<WorkspaceDir>,
        #[serde(default)]
        stdin: Option<WorkspaceDir>,
        #[serde(default)]
        overwrite_files: bool,
        #[serde(default)]
        ui: Option<Value>,
    },
    SetFiles {
        #[serde(default)]
        files: Option<WorkspaceDir>,
        #[serde(default)]
        stdin: Option<WorkspaceDir>,
        #[serde(default)]
        replace: bool,
        #[serde(default)]
        open_file: Option<String>,
    },
    GetFiles,
    SetWorkspace {
        name: String,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        files: Option<WorkspaceDir>,
        #[serde(default)]
        stdin: Option<WorkspaceDir>,
        #[serde(default)]
        overwrite_files: bool,
    },
    SetUi {
        #[serde(flatten)]
        ui: Map<String, Value>,
    },
    Run,
    Stop,
    SubmitResult {
        ok: bool,
        #[serde(default)]
        score: Option<f64>,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum IdeMessage {
    EmbedReady,
    Ready {
        workspace: Option<String>,
        language: String,
        languages: Vec<String>,
    },
    Files {
        workspace: Option<String>,
        language: String,
        primary_file: Option<String>,
        open_file: Option<String>,
        files: WorkspaceDir,
        stdin: WorkspaceDir,
    },
    RunFinished {
        workspace: Option<String>,
        language: String,
        ok: bool,
        error: Option<String>,
        stdout: String,
        stderr: String,
        compile_stderr: String,
    },
    Submit {
        workspace: String,
        task: Option<String>,
        language: String,
        primary_file: String,
        files: WorkspaceDir,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct EmbedInit {
    pub config: Config,
    pub namespace: Option<String>,
    pub workspace: Option<String>,
    pub language: Option<String>,
    pub files: Option<WorkspaceDir>,
    pub stdin: Option<WorkspaceDir>,
    pub overwrite_files: bool,
    pub ui: EmbedUiState,
}

pub fn merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                match base_map.get_mut(&k) {
                    Some(existing) => merge_json(existing, v),
                    None => {
                        base_map.insert(k, v);
                    }
                }
            }
        }
        (base, patch) => *base = patch,
    }
}

pub fn is_framed() -> bool {
    let win = window();
    win.parent()
        .ok()
        .flatten()
        .is_some_and(|parent| !js_sys::Object::is(&parent, &win))
}

pub fn has_embed_query_param() -> bool {
    let Ok(search) = window().location().search() else {
        return false;
    };
    let Ok(params) = UrlSearchParams::new_with_str(&search) else {
        return false;
    };
    params.get("embed").is_some_and(|v| {
        let trimmed = v.trim();
        !trimmed.eq_ignore_ascii_case("0") && !trimmed.eq_ignore_ascii_case("false")
    })
}

pub(crate) fn accept_event(ev: &MessageEvent) -> Option<Result<HostMessage, String>> {
    let win = window();
    let parent = win.parent().ok().flatten()?;
    if js_sys::Object::is(&parent, &win) {
        return None;
    }
    let source = ev.source()?;
    if !js_sys::Object::is(&source, &parent) {
        return None;
    }
    let own_origin = win
        .location()
        .origin()
        .ok()
        .filter(|o| !o.is_empty() && o != "null")?;
    if ev.origin() != own_origin {
        return None;
    }
    let data = ev.data();
    if !data.is_object() || data.is_null() {
        return None;
    }
    if !js_sys::Reflect::get(&data, &"type".into())
        .ok()
        .is_some_and(|t| t.is_string())
    {
        return None;
    }
    let json_str = js_sys::JSON::stringify(&data).ok()?.as_string()?;
    Some(
        serde_json::from_str::<HostMessage>(&json_str)
            .map_err(|err| format!("Invalid message: {err}")),
    )
}

pub(crate) fn post(msg: &IdeMessage) {
    let win = window();
    let Ok(Some(parent)) = win.parent() else {
        return;
    };
    if js_sys::Object::is(&parent, &win) {
        return;
    }
    let Ok(own_origin) = win.location().origin() else {
        return;
    };
    if own_origin.is_empty() || own_origin == "null" {
        return;
    }
    let Ok(json_str) = serde_json::to_string(msg) else {
        return;
    };
    let Ok(js_val) = js_sys::JSON::parse(&json_str) else {
        return;
    };
    if let Err(err) = parent.post_message(&js_val, &own_origin) {
        warn!("postMessage failed: {err:?}");
    }
}

pub(crate) fn post_error(message: impl Into<String>) {
    post(&IdeMessage::Error {
        message: message.into(),
    });
}

fn build_embed_init(base_config_json: &Value, msg: HostMessage) -> anyhow::Result<EmbedInit> {
    let HostMessage::Init {
        config: config_patch,
        namespace,
        workspace,
        language,
        files,
        stdin,
        overwrite_files,
        ui: ui_patch,
    } = msg
    else {
        anyhow::bail!("IDE is waiting for 'init' message");
    };

    let mut merged = base_config_json.clone();
    if let Some(mut patch) = config_patch {
        if let Some(obj) = patch.as_object_mut() {
            obj.remove("compilers");
        }
        merge_json(&mut merged, patch);
    }
    let config: Config = serde_json::from_value(merged)?;
    config.validate()?;

    if let Some(ref ns) = namespace {
        anyhow::ensure!(
            valid_workspace_name(ns),
            "Invalid workspace namespace: {ns:?}"
        );
    }
    if let Some(ref ws) = workspace {
        anyhow::ensure!(valid_workspace_name(ws), "Invalid workspace name: {ws:?}");
    }
    for filename in files.iter().chain(stdin.iter()).flat_map(|d| d.keys()) {
        anyhow::ensure!(valid_filename(filename), "Invalid filename: {filename:?}");
    }

    let mut ui = EmbedUiState::default();
    if let Some(patch) = ui_patch {
        ui.apply_patch(patch)?;
    }

    Ok(EmbedInit {
        config,
        namespace,
        workspace,
        language,
        files,
        stdin,
        overwrite_files,
        ui,
    })
}

pub async fn wait_for_init(base_config_json: &Value) -> EmbedInit {
    let (tx, rx) = futures_channel::oneshot::channel::<EmbedInit>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let listener = Rc::new(RefCell::new(None::<Closure<dyn FnMut(MessageEvent)>>));
    let win = window();

    let cb = Closure::<dyn FnMut(MessageEvent)>::new({
        let base_config_json = base_config_json.clone();
        let tx = tx.clone();
        let listener = listener.clone();
        let win = win.clone();
        move |ev: MessageEvent| {
            if tx.borrow().is_none() {
                return;
            }
            let Some(res) = accept_event(&ev) else {
                return;
            };
            let init = match res
                .and_then(|msg| build_embed_init(&base_config_json, msg).map_err(|e| e.to_string()))
            {
                Ok(init) => init,
                Err(err) => {
                    post_error(err);
                    return;
                }
            };
            if let Some(cb) = listener.borrow_mut().take() {
                let _ =
                    win.remove_event_listener_with_callback("message", cb.as_ref().unchecked_ref());
            }
            if let Some(sender) = tx.borrow_mut().take() {
                let _ = sender.send(init);
            }
        }
    });

    win.add_event_listener_with_callback("message", cb.as_ref().unchecked_ref())
        .expect("failed to attach message listener");
    *listener.borrow_mut() = Some(cb);

    post(&IdeMessage::EmbedReady);
    rx.await.expect("embed init channel closed unexpectedly")
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::{EmbedUiState, HostMessage, IdeMessage, ScoreBadge, merge_json};
    use crate::config::Content;

    #[wasm_bindgen_test]
    fn json_merge_updates_and_clears_fields() {
        let mut base = json!({
            "title": "Base",
            "contest": { "type": "cms", "endpoint": "https://cms.example" },
            "default_settings": { "tab_size": 4, "theme": "dark" }
        });
        merge_json(
            &mut base,
            json!({
                "contest": null,
                "default_settings": { "tab_size": 2 }
            }),
        );
        assert!(base["contest"].is_null());
        assert_eq!(base["title"], "Base");
        assert_eq!(base["default_settings"]["tab_size"], 2);
        assert_eq!(base["default_settings"]["theme"], "dark");
    }

    #[wasm_bindgen_test]
    fn ui_patch_and_protocol_roundtrip() {
        let mut ui = EmbedUiState::default();
        ui.apply_patch(json!({
            "handle_submit": true,
            "score": { "current": 40.0, "max": 100.0 },
            "show_statement": true
        }))
        .unwrap();
        assert!(ui.handle_submit);
        assert!(ui.show_statement);
        assert_eq!(
            ui.score,
            Some(ScoreBadge {
                current: 40.0,
                max: 100.0
            })
        );

        let set_files: HostMessage = serde_json::from_value(json!({
            "type": "set_files",
            "files": { "main.cpp": "int main() {}\n" },
            "replace": true
        }))
        .unwrap();
        assert!(matches!(
            set_files,
            HostMessage::SetFiles { files: Some(f), replace: true, .. }
            if matches!(f.get("main.cpp"), Some(Content::String(s)) if s == "int main() {}\n")
        ));

        let ready = serde_json::to_value(IdeMessage::Ready {
            workspace: Some("default".to_owned()),
            language: "C++".to_owned(),
            languages: vec!["C++".to_owned()],
        })
        .unwrap();
        assert_eq!(ready["type"], "ready");
        assert_eq!(ready["languages"][0], "C++");
    }
}
