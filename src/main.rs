mod backends;
mod glossary;
mod journal;
mod storage;
mod yam;

use jarvis_plugin_sdk::{json, process, Plugin, Response, Value};
use serde_json::Map;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use yam::{Operation, PackageOption, Plan};

struct Pending {
    plan: Plan,
    expires: Instant,
    step: String,
    armed: bool,
}

struct State {
    selected: String,
    running: bool,
    message: String,
    pending: Option<Pending>,
    clear_step: Option<String>,
    installed_info: String,
    catalog_info: String,
    entware_info: String,
    installed_options: Vec<PackageOption>,
    catalog_options: Vec<PackageOption>,
}

struct AppManager {
    state: Arc<Mutex<State>>,
}

fn selected(settings: &Map<String, Value>) -> String {
    settings
        .get("preferred_storage")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_owned()
}

fn msg(text: &str) -> Value {
    json!({ "message": text.chars().take(490).collect::<String>() })
}

fn nonce() -> String {
    format!(
        "confirm-{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

fn finish(state: &Arc<Mutex<State>>, slot: &'static str, result: Result<String, String>) {
    let (result_name, detail, shown) = match result {
        Ok(value) => ("Готово", value.clone(), value),
        Err(error) => ("Ошибка", error.clone(), format!("Не получилось: {error}")),
    };
    {
        let mut state = state.lock().unwrap();
        state.running = false;
        state.message = shown.clone();
        match slot {
            "installed" => state.installed_info = shown.clone(),
            "catalog" => state.catalog_info = shown.clone(),
            "entware" => state.entware_info = shown.clone(),
            "operation" => {}
            _ => {}
        }
    }
    journal::record("Менеджер", slot, result_name, &detail);
}

impl AppManager {
    fn new(settings: &Map<String, Value>) -> Self {
        journal::record(
            "Менеджер",
            "Запуск",
            "Готово",
            "Менеджер приложений запущен. Журнал хранится отдельно от файлов Jarvis.",
        );
        Self {
            state: Arc::new(Mutex::new(State {
                selected: selected(settings),
                running: false,
                message: "Готов к работе. Состояние обновляется автоматически.".into(),
                pending: None,
                clear_step: None,
                installed_info: "Нажми «Проверить установленные приложения».".into(),
                catalog_info: "Нажми «Найти приложение в каталоге» и введи поисковое слово.".into(),
                entware_info: backends::friendly_report(),
                installed_options: Vec::new(),
                catalog_options: Vec::new(),
            })),
        }
    }

    fn action(&self, params: &Value) -> Value {
        let action = params["action"].as_str().unwrap_or_default();
        let step = params["step"].as_str().unwrap_or_default();
        let value = params["value"].as_str().unwrap_or_default();

        if action == "scan-storage" {
            let report = storage::friendly_report();
            journal::record("Память", "Проверка накопителей", "Готово", &report);
            return msg(&report);
        }
        if action == "detect-backends" {
            let report = backends::friendly_report();
            journal::record("Программы", "Проверка менеджеров", "Готово", &report);
            return msg(&report);
        }
        if action == "show-journal" {
            journal::record("Журнал", "Просмотр", "Готово", "Пользователь открыл журнал событий.");
            return msg(&journal::preview());
        }
        if action == "clear-journal" {
            if step.is_empty() {
                let step_id = nonce();
                self.state.lock().unwrap().clear_step = Some(step_id.clone());
                return json!({
                    "prompt": {
                        "step": step_id,
                        "type": "select",
                        "label": "Очистить только журнал менеджера? Системный журнал Jarvis не изменится.",
                        "options": [
                            {"value":"cancel","label":"Оставить как есть"},
                            {"value":"clear","label":"Очистить журнал менеджера"}
                        ]
                    }
                });
            }
            let mut state = self.state.lock().unwrap();
            if state.clear_step.take().as_deref() != Some(step) {
                return msg("Подтверждение устарело. Нажми «Очистить журнал» ещё раз.");
            }
            drop(state);
            if value != "clear" {
                journal::record("Журнал", "Очистка", "Отменено", "Пользователь отменил очистку.");
                return msg("Очистка отменена. Записи сохранены.");
            }
            return match journal::clear() {
                Ok(()) => {
                    journal::record("Журнал", "Очистка", "Готово", "Журнал менеджера очищен по запросу пользователя.");
                    msg("Журнал менеджера очищен. Системные журналы Jarvis не затронуты.")
                }
                Err(error) => msg(&error),
            };
        }
        if action == "job-status" {
            let state = self.state.lock().unwrap();
            let status = if state.running {
                format!("Выполняется: {}", state.message)
            } else {
                state.message.clone()
            };
            journal::record("Операция", "Проверка результата", "Готово", &status);
            return msg(&status);
        }

        if action == "catalog-yam" {
            if step.is_empty() {
                return json!({
                    "prompt": {
                        "step": "catalog-query",
                        "type": "text",
                        "label": "Что ищем? Например: music, home, network"
                    }
                });
            }
            if step != "catalog-query" {
                return msg("Неверный шаг поиска. Нажми «Найти приложение в каталоге» ещё раз.");
            }
            let mut state = self.state.lock().unwrap();
            if state.running {
                return msg("Другая проверка уже выполняется. Дождись её завершения.");
            }
            let query = value.trim().to_owned();
            state.running = true;
            state.message = format!("Ищу приложения по запросу «{query}»…");
            state.catalog_info = state.message.clone();
            drop(state);
            journal::record("Каталог", "Поиск", "Начато", &query);
            let shared = self.state.clone();
            tokio::spawn(async move {
                match yam::catalog(&query).await {
                    Ok(report) => {
                        shared.lock().unwrap().catalog_options = report.options;
                        finish(&shared, "catalog", Ok(report.summary));
                    }
                    Err(error) => finish(&shared, "catalog", Err(error)),
                }
            });
            return msg("Поиск запущен. Результаты появятся в разделе «Каталог приложений».");
        }

        if matches!(action, "list-yam" | "list-opkg") && step.is_empty() {
            let mut state = self.state.lock().unwrap();
            if state.running {
                return msg("Другая проверка уже выполняется. Дождись её завершения.");
            }
            state.pending = None;
            state.running = true;
            let is_opkg = action == "list-opkg";
            let slot = if is_opkg { "entware" } else { "installed" };
            state.message = if is_opkg {
                "Проверяю дополнительный каталог программ…".into()
            } else {
                "Проверяю установленные приложения и целостность YAM…".into()
            };
            drop(state);
            journal::record(
                "Программы",
                if is_opkg { "Проверка Entware" } else { "Проверка установленных приложений" },
                "Начато",
                "Запрошена проверка через штатный менеджер пакетов.",
            );
            let shared = self.state.clone();
            tokio::spawn(async move {
                if is_opkg {
                    let result = yam::opkg_list().await;
                    finish(&shared, "entware", result);
                } else {
                    match yam::list().await {
                        Ok(report) => {
                            shared.lock().unwrap().installed_options = report.options;
                            finish(&shared, slot, Ok(report.summary));
                        }
                        Err(error) => finish(&shared, slot, Err(error)),
                    }
                }
            });
            return msg("Проверка запущена. Результат появится на этой странице.");
        }

        if matches!(action, "yam-install" | "yam-remove") {
            if step.is_empty() {
                let state = self.state.lock().unwrap();
                let options = if action == "yam-install" { &state.catalog_options } else { &state.installed_options };
                if options.is_empty() {
                    return msg(if action == "yam-install" {
                        "Сначала найди приложение в каталоге. Затем вернись сюда и выбери его из списка."
                    } else {
                        "Сейчас нет приложений, которые можно безопасно удалить. Системные компоненты и Full Music защищены."
                    });
                }
                return json!({
                    "prompt": {
                        "step": "package",
                        "type": "select",
                        "label": if action == "yam-install" { "Выбери приложение для установки" } else { "Выбери приложение для удаления" },
                        "options": options.iter().map(|item| json!({"value":item.value,"label":item.label})).collect::<Vec<_>>()
                    }
                });
            }
            if step != "package" {
                return msg("Неверный шаг. Начни подготовку операции заново.");
            }
            let op = if action == "yam-install" {
                Operation::Install
            } else {
                Operation::Remove
            };
            let mut state = self.state.lock().unwrap();
            if state.running {
                return msg("Другая операция уже выполняется. Дождись её завершения.");
            }
            state.pending = None;
            state.running = true;
            state.message = "Проверяю приложение, свободное место и зависимости. Установка пока не началась…".into();
            let shared = self.state.clone();
            let name = value.trim().to_owned();
            let dest = state.selected.clone();
            drop(state);
            journal::record("План", op.label(), "Проверка", &name);
            tokio::spawn(async move {
                let result = yam::prepare(op, &name, &dest).await;
                let mut state = shared.lock().unwrap();
                state.running = false;
                match result {
                    Ok(plan) if state.selected == dest => {
                        let summary = plan.summary();
                        state.message = summary.clone();
                        state.pending = Some(Pending {
                            plan,
                            expires: Instant::now() + Duration::from_secs(300),
                            step: nonce(),
                            armed: false,
                        });
                        journal::record("План", op.label(), "Готово к подтверждению", &summary);
                    }
                    Ok(_) => {
                        state.message = "Выбранное место хранения изменилось. Подготовь план заново.".into();
                        journal::record("План", op.label(), "Отменено", &state.message);
                    }
                    Err(error) => {
                        state.message = format!("План не создан: {error}");
                        journal::record("План", op.label(), "Отклонено", &error);
                    }
                }
            });
            return msg("Проверка запущена. Подробный результат появится в поле «Состояние операции».");
        }

        if action == "apply-plan" {
            let mut state = self.state.lock().unwrap();
            let Some(pending) = state.pending.as_mut() else {
                return msg("Нет подготовленной операции. Сначала подготовь установку или удаление.");
            };
            if Instant::now() >= pending.expires {
                state.pending = None;
                state.message = "Срок действия плана истёк. Подготовь его заново.".into();
                return msg(&state.message);
            }
            if step.is_empty() {
                pending.armed = true;
                let summary = pending.plan.summary();
                journal::record("Подтверждение", "Показ плана", "Ожидает решения", &summary);
                return json!({
                    "message": summary,
                    "prompt": {
                        "step": pending.step,
                        "type": "select",
                        "label": "Выполнить именно эту операцию?",
                        "options": [
                            {"value":"cancel","label":"Отмена"},
                            {"value":"approve","label":"Да, выполнить"}
                        ]
                    }
                });
            }
            if !pending.armed || step != pending.step {
                return msg("Подтверждение не совпало с планом. Подготовь новую операцию.");
            }
            if value != "approve" {
                state.pending = None;
                state.message = "Операция отменена. Приложения не изменены.".into();
                journal::record("Подтверждение", "Операция", "Отменено", &state.message);
                return msg(&state.message);
            }
            let plan = state.pending.take().unwrap().plan;
            let summary = plan.summary();
            let dest = state.selected.clone();
            state.running = true;
            state.message = "Выполняю подтверждённую операцию. Не отключай питание и не перезапускай Jarvis…".into();
            drop(state);
            journal::record("Подтверждение", "Операция", "Подтверждено", &summary);
            let shared = self.state.clone();
            tokio::spawn(async move {
                let result = yam::apply(plan, &dest).await;
                let inventory = if result.is_ok() { yam::list().await.ok() } else { None };
                finish(&shared, "operation", result);
                if let Some(inventory) = inventory {
                    let mut state = shared.lock().unwrap();
                    state.installed_info = inventory.summary;
                    state.installed_options = inventory.options;
                }
            });
            return msg("Операция запущена. Следи за полем «Состояние операции».");
        }

        journal::record("Менеджер", "Неизвестная команда", "Отклонено", action);
        msg("Не удалось распознать действие. Обнови страницу плагина.")
    }

    fn page_render(&self) -> Value {
        let state = self.state.lock().unwrap();
        let mut options = vec![json!({
            "value": "auto",
            "label": "Автоматически — использовать место, где установлен YAM"
        })];
        if let Ok(path) = std::fs::canonicalize("/data/yam") {
            if let Some(path) = path.to_str() {
                let mounts = storage::all_mounts();
                if let Ok(mount) = storage::install_mount(&mounts, path) {
                    options.push(json!({"value": mount.mount_point, "label": "Внутренняя память — текущее место установки YAM"}));
                }
            }
        }
        json!({
            "fields": {
                "preferred_storage": {
                    "options": options,
                    "hint": "Сейчас YAM установлен во внутренней памяти. USB и microSD отображаются ниже; перенос туда пока не поддерживается."
                },
                "status_view": {
                    "hint": state.message
                },
                "storage_view": {
                    "hint": storage::friendly_report()
                },
                "installed_view": {
                    "hint": state.installed_info
                },
                "catalog_view": {
                    "hint": state.catalog_info
                },
                "entware_view": {
                    "hint": state.entware_info
                },
                "journal_view": {
                    "hint": journal::recent(30)
                },
                "system_view": {
                    "hint": journal::station_recent(20)
                },
                "glossary_view": {
                    "hint": glossary::text()
                }
            }
        })
    }
}

impl Plugin for AppManager {
    fn request(&self, method: &str, params: Value) -> Response<'_> {
        let result = match method {
            "panel.page.render" => Ok(self.page_render()),
            "panel.action" => Ok(self.action(&params)),
            "storage.snapshot" => Ok(storage::as_json()),
            "backends.detect" => Ok(backends::as_json()),
            _ => Ok(Value::Null),
        };
        Box::pin(async move { result })
    }

    fn configure(&self, settings: Map<String, Value>) {
        let mut state = self.state.lock().unwrap();
        let choice = selected(&settings);
        if state.selected != choice {
            state.selected = choice;
            state.pending = None;
            journal::record("Настройки", "Место установки", "Изменено", &state.selected);
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    process::serve(|init| Ok(Box::new(AppManager::new(&init.settings)))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn confirmation_cannot_execute_without_a_plan() {
        let app = AppManager::new(&Map::new());
        assert_eq!(
            app.action(&json!({"action":"apply-plan","step":"confirm-fake","value":"approve"}))["message"],
            "Нет подготовленной операции. Сначала подготовь установку или удаление."
        );
        assert!(app.action(&json!({"action":"yam-install"}))["message"].as_str().unwrap().contains("Сначала найди"));
        assert_eq!(
            app.action(&json!({"action":"yam-install","step":"confirm-fake","value":"approve"}))["message"],
            "Неверный шаг. Начни подготовку операции заново."
        );
    }

    #[test]
    fn clear_journal_requires_a_separate_confirmation() {
        let app = AppManager::new(&Map::new());
        let prompt = app.action(&json!({"action":"clear-journal"}));
        assert_eq!(prompt["prompt"]["type"], "select");
        assert_eq!(prompt["prompt"]["options"][0]["value"], "cancel");
        let step = prompt["prompt"]["step"].as_str().unwrap();
        let result = app.action(&json!({"action":"clear-journal","step":step,"value":"clear"}));
        assert!(result["message"].as_str().unwrap().contains("очищен"));
    }

    #[test]
    fn catalog_requires_a_search_term() {
        let app = AppManager::new(&Map::new());
        assert_eq!(
            app.action(&json!({"action":"catalog-yam"}))["prompt"]["step"],
            "catalog-query"
        );
    }

    #[test]
    fn install_uses_friendly_select_options_from_catalog() {
        let app = AppManager::new(&Map::new());
        app.state.lock().unwrap().catalog_options.push(PackageOption {
            value: "airplay/airplay-luna".into(),
            label: "AirPlay для станции — версия 2.1.22".into(),
        });
        let prompt = app.action(&json!({"action":"yam-install"}));
        assert_eq!(prompt["prompt"]["type"], "select");
        assert_eq!(prompt["prompt"]["options"][0]["value"], "airplay/airplay-luna");
    }

    #[test]
    fn live_page_exposes_storage_packages_logs_and_glossary() {
        let app = AppManager::new(&Map::new());
        let page = app.page_render();
        for field in ["status_view", "storage_view", "installed_view", "catalog_view", "entware_view", "journal_view", "system_view", "glossary_view"] {
            assert!(page["fields"][field].is_object(), "missing {field}");
        }
    }
}
