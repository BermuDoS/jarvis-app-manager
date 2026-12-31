use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct Backend {
    pub id: &'static str,
    pub name: &'static str,
    pub status: String,
    pub path: Option<String>,
}

const CANDIDATES: &[(&str, &str, &[&str])] = &[
    ("opkg", "Entware / opkg", &["/opt/bin/opkg", "/opt/sbin/opkg", "/usr/bin/opkg", "/usr/sbin/opkg"]),
    ("yam", "YAM", &["/data/yam/bin/yam-run", "/data/yam/bin/yam", "/opt/bin/yam", "/opt/sbin/yam", "/usr/bin/yam", "/usr/local/bin/yam"]),
];

fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

pub fn scan() -> Vec<Backend> {
    CANDIDATES.iter().map(|(id, name, paths)| {
        let found = paths.iter().find(|path| is_executable(path));
        Backend {
            id,
            name,
            status: if found.is_some() { "обнаружен; проверь список пакетов" } else { "не обнаружен в стандартных путях" }.to_owned(),
            path: found.map(|path| (*path).to_owned()),
        }
    }).collect()
}

pub fn as_json() -> Value {
    json!({"backends": scan().into_iter().map(|backend| json!({
        "id": backend.id,
        "name": backend.name,
        "status": backend.status,
        "path": backend.path
    })).collect::<Vec<_>>()})
}

pub fn friendly_report() -> String {
    scan().into_iter().map(|backend| match backend.id {
        "yam" if backend.path.is_some() => "YAM — менеджер плагинов установлен и доступен.".to_owned(),
        "yam" => "YAM — не найден. Каталог приложений недоступен.".to_owned(),
        "opkg" if backend.path.is_some() => format!("Entware — найден {}. Список будет проверен отдельно.", backend.path.unwrap_or_default()),
        "opkg" => "Entware — не установлен или не настроен. Это необязательный дополнительный каталог программ.".to_owned(),
        _ => format!("{} — {}", backend.name, backend.status),
    }).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_both_package_managers_in_plain_language() {
        let report = friendly_report();
        assert!(report.contains("YAM"));
        assert!(report.contains("Entware"));
    }
}
