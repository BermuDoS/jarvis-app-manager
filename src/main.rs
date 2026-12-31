mod backends;
mod storage;

use jarvis_plugin_sdk::{json, process, Plugin, Response, Value};

struct AppManager;

impl Plugin for AppManager {
    fn request(&self, method: &str, params: Value) -> Response<'_> {
        let result = match method {
            "panel.page.render" => Ok(page_render()),
            "panel.action" => Ok(panel_action(&params)),
            "storage.snapshot" => Ok(storage::as_json()),
            "backends.detect" => Ok(backends::as_json()),
            _ => Ok(Value::Null),
        };
        Box::pin(async move { result })
    }
}

fn page_render() -> Value {
    let mounts = storage::scan();
    let mut options = vec![json!({"value": "auto", "label": "Автоматически"})];
    for mount in &mounts {
        options.push(json!({
            "value": mount.mount_point,
            "label": format!("{} ({})", mount.mount_point, mount.fs_type)
        }));
    }

    let storage_hint = if mounts.is_empty() {
        "Не удалось обнаружить доступные точки монтирования.".to_owned()
    } else {
        mounts.iter().map(storage::describe).collect::<Vec<_>>().join("\n")
    };
    let backend_hint = backends::scan()
        .iter()
        .map(|backend| format!("{}: {}", backend.name, backend.status))
        .collect::<Vec<_>>()
        .join("\n");

    json!({
        "fields": {
            "preferred_storage": {
                "options": options,
                "hint": format!("Обнаруженные накопители:\n{}\n\nПакетные менеджеры:\n{}", storage_hint, backend_hint)
            }
        },
        "refresh_s": 30
    })
}

fn panel_action(params: &Value) -> Value {
    match params["action"].as_str().unwrap_or_default() {
        "scan-storage" => {
            let mounts = storage::scan();
            let message = if mounts.is_empty() {
                "Накопители не обнаружены.".to_owned()
            } else {
                mounts.iter().map(storage::describe).collect::<Vec<_>>().join("\n")
            };
            json!({"message": message})
        }
        "detect-backends" => {
            let message = backends::scan()
                .iter()
                .map(|backend| format!("{}: {}", backend.name, backend.status))
                .collect::<Vec<_>>()
                .join("\n");
            json!({"message": message})
        }
        _ => json!({"message": "Неизвестное действие."}),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    process::serve(|_init| Ok(Box::new(AppManager))).await
}
