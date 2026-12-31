mod backends;
mod storage;
mod yam;

use jarvis_plugin_sdk::{json, process, Plugin, Response, Value};
use serde_json::Map;
use std::{sync::{Arc, Mutex}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use yam::{Operation, Plan};

struct Pending { plan: Plan, expires: Instant, step: String, armed: bool }
struct State { selected: String, running: bool, message: String, pending: Option<Pending> }
struct AppManager { state: Arc<Mutex<State>> }

fn selected(settings: &Map<String,Value>) -> String {
    settings.get("preferred_storage").and_then(Value::as_str).unwrap_or("auto").to_owned()
}
fn msg(text: &str) -> Value { json!({"message":text.chars().take(490).collect::<String>()}) }
fn nonce() -> String { format!("confirm-{:x}",SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()) }
fn finish(state: &Arc<Mutex<State>>, result: Result<String,String>) {
    let mut state = state.lock().unwrap();
    state.running = false;
    state.message = match result { Ok(v) => v, Err(e) => format!("Ошибка: {e}") };
}
impl AppManager {
    fn new(settings: &Map<String,Value>) -> Self {
        Self { state: Arc::new(Mutex::new(State {selected:selected(settings),running:false,message:"Готово к диагностике".into(),pending:None})) }
    }
    fn action(&self, params: &Value) -> Value {
        let action = params["action"].as_str().unwrap_or_default();
        let step = params["step"].as_str().unwrap_or_default();
        let value = params["value"].as_str().unwrap_or_default();
        if action == "scan-storage" {
            return msg(&storage::scan().iter().map(storage::describe).collect::<Vec<_>>().join("\n"));
        }
        if action == "detect-backends" {
            return msg(&backends::scan().iter().map(|b| format!("{}: {}",b.name,b.status)).collect::<Vec<_>>().join("\n"));
        }
        let mut state = self.state.lock().unwrap();
        if action == "job-status" { return msg(&state.message); }
        if state.running { return msg("Операция уже выполняется. Нажми «Статус»."); }
        if matches!(action,"list-yam" | "list-opkg" | "catalog-yam") && step.is_empty() {
            state.pending = None; state.running = true; state.message = "Читаю список пакетов…".into();
            let shared = self.state.clone(); let opkg = action == "list-opkg"; let catalog = action == "catalog-yam";
            tokio::spawn(async move { let result = if opkg { yam::opkg_list().await } else if catalog { yam::catalog().await } else { yam::list().await }; finish(&shared,result); });
            return msg("Запущена проверка. Нажми «Статус».");
        }
        if matches!(action,"yam-install" | "yam-remove") {
            if step.is_empty() {
                state.pending = None;
                return json!({"prompt":{"step":"package","type":"text","label":"Полное имя пакета YAM (namespace/package)"}})
            }
            if step != "package" { return msg("Неверный этап."); }
            let op = if action == "yam-install" {Operation::Install} else {Operation::Remove};
            state.pending = None; state.running = true; state.message = "Проверяю состояние, накопитель и план…".into();
            let shared = self.state.clone(); let name = value.to_owned(); let dest = state.selected.clone();
            tokio::spawn(async move {
                let result = yam::prepare(op,&name,&dest).await;
                let mut s = shared.lock().unwrap(); s.running = false;
                match result {
                    Ok(plan) if s.selected == dest => {
                        s.message = plan.summary();
                        s.pending = Some(Pending {plan,expires:Instant::now()+Duration::from_secs(300),step:nonce(),armed:false});
                    }
                    Ok(_) => s.message = "Накопитель изменился, сформируй новый план.".into(),
                    Err(e) => s.message = format!("План отклонён: {e}"),
                }
            });
            return msg("Готовлю план без установки. Нажми «Статус», затем «Подтвердить план».");
        }
        if action == "apply-plan" {
            let Some(p) = state.pending.as_mut() else { return msg("Нет подготовленного плана."); };
            if Instant::now() >= p.expires { state.pending = None; return msg("План просрочен, сформируй новый."); }
            if step.is_empty() {
                p.armed = true;
                return json!({"message":p.plan.summary(),"prompt":{"step":p.step,"type":"select","label":"Подтверди операцию штатным CLI YAM","options":[{"value":"cancel","label":"Отмена"},{"value":"approve","label":"Выполнить план"}]}});
            }
            if !p.armed || step != p.step { return msg("Неверное или устаревшее подтверждение."); }
            if value != "approve" { state.pending = None; state.message = "Операция отменена".into(); return msg(&state.message); }
            let plan = state.pending.take().unwrap().plan;
            let dest = state.selected.clone(); let shared = self.state.clone();
            state.running = true; state.message = "Повторная проверка и выполнение. Не отключай питание и не обновляй Jarvis.".into();
            tokio::spawn(async move { let result = yam::apply(plan,&dest).await; finish(&shared,result); });
            return msg("Операция запущена. Результат — кнопка «Статус».");
        }
        msg("Неизвестное действие.")
    }
    fn page_render(&self) -> Value {
        let mounts = storage::scan();
        let mut options = vec![json!({"value":"auto","label":"Автоматически (текущий корень YAM)"})];
        for mount in &mounts {
            options.push(json!({"value":mount.mount_point,"label":storage::describe(mount)}));
        }
        let backend_hint = backends::scan().iter().map(|b| format!("{}: {}",b.name,b.status)).collect::<Vec<_>>().join("\n");
        let status = self.state.lock().unwrap().message.clone();
        json!({"fields":{"preferred_storage":{"options":options,"hint":format!("Статус: {}\n\n{}\nВыбранный накопитель должен совпасть с корнем YAM.",status,backend_hint)}},"refresh_s":10})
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
    fn configure(&self, settings: Map<String,Value>) {
        let mut s = self.state.lock().unwrap();
        let choice = selected(&settings);
        if s.selected != choice { s.selected = choice; s.pending = None; }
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
        assert_eq!(app.action(&json!({"action":"apply-plan","step":"confirm-fake","value":"approve"}))["message"],"Нет подготовленного плана.");
        assert_eq!(app.action(&json!({"action":"yam-install"}))["prompt"]["step"],"package");
        assert_eq!(app.action(&json!({"action":"yam-install","step":"confirm-fake","value":"approve"}))["message"],"Неверный этап.");
    }
}
