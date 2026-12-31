//! Adapter for the station-side YAM registry CLI (Plum).
use crate::storage;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, process::Stdio, time::Duration};
use tokio::{io::{AsyncRead, AsyncReadExt}, process::Command, time::timeout};

const ROOT: &str = "/data/yam";
const BIN: &str = "/data/yam/bin/yam";
const LIMIT: usize = 128 * 1024;
type Inventory = BTreeMap<String, String>;

#[derive(Debug, Clone)]
pub struct PackageOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct PackageReport {
    pub summary: String,
    pub options: Vec<PackageOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation { Install, Remove }
impl Operation {
    pub fn label(self) -> &'static str { match self { Self::Install => "Установка", Self::Remove => "Удаление" } }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub op: Operation,
    pub name: String,
    pub version: String,
    pub mount: String,
    source: String,
    pub archive: u64,
    hash: String,
    inventory: Inventory,
    resolved: String,
}
impl Plan {
    pub fn summary(&self) -> String {
        format!("{}: {} — версия {}. Место: {}. {}. Подтверди отдельной кнопкой.",
            self.op.label(), friendly_package_name(&self.name), self.version, storage::friendly_mount_label(&self.mount),
            if self.op == Operation::Install {
                format!("Загрузка около {:.1} МБ; нужен дополнительный запас 16 МБ. Новых зависимостей нет", self.archive as f64 / 1_048_576.0)
            } else { "YAM проверит зависимости; без принудительного удаления".to_owned() })
    }
}

fn friendly_package_name(name: &str) -> String {
    match name {
        "airplay/airplay-luna" => "AirPlay для станции".into(),
        "airplay/music-light" => "Full Music".into(),
        "duowave/gateway" => "Gateway — ИИ-ассистент".into(),
        "tangenx/wakeword" => "Свои слова активации".into(),
        "yam/luna" => "Luna — среда расширений".into(),
        _ => name.to_owned(),
    }
}

fn segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}
fn valid_name(s: &str) -> bool {
    s.split_once('/').is_some_and(|(a,b)| segment(a) && segment(b))
}
fn valid_version(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
}
fn protected(name: &str) -> bool { matches!(name, "yam/luna" | "yam/yam" | "airplay/music-light") }

fn parse_inventory(s: &str) -> Result<Inventory, String> {
    let mut items = Inventory::new();
    for line in s.lines().filter(|l| !l.is_empty()) {
        let v: Vec<_> = line.split('\t').collect();
        if v.len() != 3 || !valid_name(v[0]) || !valid_version(v[1])
            || items.insert(v[0].to_owned(),v[1].to_owned()).is_some() {
            return Err("Неизвестный формат списка YAM".into());
        }
    }
    Ok(items)
}
fn parse_plan(s: &str, name: &str, inventory: &Inventory) -> Result<(String,String), String> {
    let mut selected = None;
    for line in s.lines().filter(|l| !l.is_empty()) {
        let v: Vec<_> = line.split('\t').collect();
        if v.len() != 3 || !valid_name(v[0]) || !valid_version(v[1]) || v[2].is_empty() {
            return Err("Неизвестный формат плана YAM".into());
        }
        if v[0] == name {
            if selected.is_some() { return Err("Дублирование пакета в плане".into()); }
            selected = Some((v[1].to_owned(),v[2].to_owned()));
        } else if inventory.get(v[0]).map(String::as_str) != Some(v[1]) {
            return Err(format!("План требует новой зависимости или обновления: {}. Пока не разрешено.", v[0]));
        }
    }
    selected.ok_or("Запрошенный пакет отсутствует в плане".into())
}
fn inspect_index(raw: &str, name: &str, version: &str, url: &str, inventory: &Inventory) -> Result<(u64,String),String> {
    let index: Value = serde_json::from_str(raw).map_err(|_| "Неверный индекс YAM")?;
    if index["format"] != 2 || index["name"] != name { return Err("Неизвестный формат индекса".into()); }
    let ver = &index["versions"][version];
    if !ver.is_object() {
        return Err("Не найдены сведения о выбранной версии приложения".into());
    }
    for field in ["conflicts", "replaces"] {
        let entries = ver[field].as_array().ok_or("Каталог не содержит полный список конфликтов и замен")?;
        for entry in entries {
            let related = entry.as_str().filter(|name| valid_name(name))
                .ok_or("Каталог содержит некорректное имя конфликтующего приложения")?;
            if inventory.contains_key(related) {
                return Err(format!("Установка небезопасна: приложение конфликтует с уже установленным компонентом {}.", friendly_package_name(related)));
            }
        }
    }
    let artifact = ver["artifacts"].get("plum").or_else(|| ver["artifacts"].get("any")).ok_or("Нет артефакта Plum")?;
    if artifact["arch"] != "aarch64" || artifact["url"] != url { return Err("Артефакт не совпадает с планом".into()); }
    let size = artifact["size"].as_u64().filter(|n| *n > 0).ok_or("Размер архива неизвестен")?;
    let hash = artifact["sha256"].as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("SHA-256 отсутствует")?.to_owned();
    Ok((size,hash))
}
fn target(selected: &str) -> Result<storage::MountInfo,String> {
    let path = std::fs::canonicalize(ROOT).map_err(|_| "YAM root недоступен")?;
    let path = path.to_str().ok_or("Некорректный путь YAM")?;
    let mounts = storage::all_mounts();
    let mount = storage::install_mount(&mounts, path)?;
    if selected != "auto" && selected != mount.mount_point {
        return Err(format!("YAM уже настроен на {}. Выбранный накопитель {} не используется; перенос пока не поддержан.", mount.mount_point, selected));
    }
    Ok(mount.clone())
}
fn available() -> Result<(),String> {
    if !Path::new(BIN).is_file() || !Path::new("/data/yam/platforms/plum.yaml").is_file()
        || !Path::new("/data/yam/db/state.sqlite3").is_file() {
        return Err("Не найден установленный YAM с профилем Plum и существующей БД".into());
    }
    Ok(())
}
async fn read_bounded<R: AsyncRead + Unpin>(mut r: R) -> std::io::Result<(Vec<u8>,bool)> {
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    let mut overflow = false;
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 { break; }
        let take = n.min(LIMIT.saturating_sub(data.len()));
        data.extend_from_slice(&buf[..take]);
        overflow |= take != n;
    }
    Ok((data,overflow))
}
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n').take(240).collect()
}
async fn execute(mut cmd: Command, seconds: u64) -> Result<String,String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("CLI не запущен: {e}"))?;
    let stdout = child.stdout.take().ok_or("Нет stdout")?;
    let stderr = child.stderr.take().ok_or("Нет stderr")?;
    let result = timeout(Duration::from_secs(seconds), async {
        tokio::try_join!(child.wait(), read_bounded(stdout), read_bounded(stderr))
    }).await;
    let (status,(out,overflow),(err,_)) = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(format!("Ошибка процесса: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            return Err("Таймаут CLI. Состояние неизвестно; проверь список/doctor, не повторяй вслепую.".into());
        }
    };
    if !status.success() { return Err(format!("CLI: {} — {}", status, clean(&String::from_utf8_lossy(&err)))); }
    if overflow { return Err("CLI вернул слишком много данных".into()); }
    String::from_utf8(out).map_err(|_| "CLI вернул не UTF-8".into())
}
fn command(bin: &str) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear().env("PATH", "/data/yam/bin:/opt/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        .env("NO_COLOR","1").current_dir("/");
    cmd
}
async fn run(args: &[&str], seconds: u64) -> Result<String,String> {
    available()?;
    let mut cmd = command(BIN);
    cmd.args(["--platform","plum","--profiles","/data/yam/platforms","--root",ROOT,"--registry","official"]);
    cmd.args(args);
    execute(cmd,seconds).await
}
trait Cli {
    fn available(&self) -> Result<(),String>;
    fn target(&self, selected: &str) -> Result<storage::MountInfo,String>;
    async fn run(&self,args: &[&str],seconds:u64) -> Result<String,String>;
    fn local_collision(&self,pinned: &str) -> bool;
}
struct Live;
impl Cli for Live {
    fn available(&self) -> Result<(),String> { available() }
    fn target(&self,selected:&str) -> Result<storage::MountInfo,String> { target(selected) }
    async fn run(&self,args:&[&str],seconds:u64) -> Result<String,String> { run(args,seconds).await }
    fn local_collision(&self,pinned:&str) -> bool { Path::new("/").join(pinned).exists() }
}
async fn inventory(cli: &impl Cli) -> Result<Inventory,String> {
    parse_inventory(&cli.run(&["list"],15).await?)
}
pub async fn list() -> Result<PackageReport,String> {
    let items = inventory(&Live).await?;
    let doctor = run(&["doctor"],15).await?;
    if items.is_empty() {
        return Ok(PackageReport { summary: format!("Установленных приложений нет.\nПроверка состояния: {}",clean(&doctor)), options: Vec::new() });
    }
    let names = items.iter().map(|(n,v)| format!("{} — версия {v}",friendly_package_name(n))).collect::<Vec<_>>().join("\n");
    let options = items.iter().filter(|(name,_)| !protected(name)).map(|(name,version)| PackageOption {
        value: name.clone(),
        label: format!("{} — версия {version}",friendly_package_name(name)),
    }).collect();
    Ok(PackageReport { summary: format!("Установленные приложения:\n{names}\n\nПроверка состояния: {}",clean(&doctor)), options })
}
fn parse_catalog(output: &str) -> Result<Vec<(String,String,String)>,String> {
    let mut items = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.splitn(3,'\t');
        let name = fields.next().unwrap_or_default();
        let version = fields.next().unwrap_or_default();
        let description = fields.next().unwrap_or_default();
        if !valid_name(name) || !valid_version(version) || description.is_empty() {
            return Err("Каталог вернул строку в неизвестном формате. Обнови YAM и повтори проверку.".into());
        }
        items.push((name.to_owned(),version.to_owned(),clean(description)));
        if items.len() >= 20 { break; }
    }
    Ok(items)
}
pub async fn catalog(query: &str) -> Result<PackageReport,String> {
    let query = query.trim();
    if query.is_empty() || query.len() > 64 || query.chars().any(char::is_control) {
        return Err("Введи короткое слово для поиска (до 64 символов).".into());
    }
    let output = run(&["search",query],45).await?;
    let items = parse_catalog(&output)?;
    let query = query.chars().filter(|c| !c.is_control()).take(64).collect::<String>();
    if items.is_empty() {
        return Ok(PackageReport { summary: format!("По запросу «{query}» ничего не найдено. Попробуй другое слово."), options: Vec::new() });
    }
    let options = items.iter().map(|(name,version,_)| PackageOption {
        value: name.clone(),
        label: format!("{} — версия {version} ({name})",friendly_package_name(name)),
    }).collect();
    let summary = format!("Результаты поиска: {query}\n\n{}",items.iter().map(|(name,version,description)|
        format!("{} — версия {version}\n{description}\nИмя для установки: {name}",friendly_package_name(name))
    ).collect::<Vec<_>>().join("\n\n"));
    Ok(PackageReport { summary, options })
}
pub async fn opkg_list() -> Result<String,String> {
    let status = run(&["entware","status"],10).await?;
    if status.trim() != "available" {
        return Ok("Дополнительный каталог Entware не установлен или не настроен. Основной менеджер YAM продолжает работать.".into());
    }
    let items = run(&["entware","list"],20).await?;
    Ok(if items.trim().is_empty() { "В Entware пока нет установленных программ.".into() }
        else { format!("Установленные Linux-программы Entware:\n{}",clean(&items)) })
}
pub async fn prepare(op: Operation, name: &str, selected: &str) -> Result<Plan,String> {
    prepare_with(&Live,op,name,selected).await
}
async fn prepare_with(cli: &impl Cli, op: Operation, name: &str, selected: &str) -> Result<Plan,String> {
    if !valid_name(name) { return Err("Не удалось распознать приложение. Выбери его из списка каталога.".into()); }
    if protected(name) { return Err("Это важный компонент станции или Full Music. Его нельзя удалить или заменить через этот менеджер.".into()); }
    cli.available()?;
    let mount = cli.target(selected)?;
    let inv = inventory(cli).await?;
    // The existing installation must be healthy before any changes.
    cli.run(&["doctor"],15).await?;
    let (version,archive,hash,resolved) = match op {
        Operation::Remove => (inv.get(name).ok_or("Пакет не установлен")?.clone(),0,String::new(),String::new()),
        Operation::Install => {
            if inv.contains_key(name) { return Err("Это приложение уже установлено. Обновление через менеджер пока не поддерживается.".into()); }
            let registry = cli.run(&["registry","list"],15).await?;
            if !registry.lines().any(|l| l.starts_with("official\thttps://")) { return Err("Подписанный HTTPS-реестр official не настроен".into()); }
            let resolved = cli.run(&["plan",name],45).await?;
            let (version,url) = parse_plan(&resolved,name,&inv)?;
            let raw = cli.run(&["info",name],45).await?;
            let (archive,hash) = inspect_index(&raw,name,&version,&url,&inv)
                .map_err(|error| format!("Не удалось безопасно проверить приложение: {error}"))?;
            storage::check_budget(&mount,archive)?;
            (version,archive,hash,resolved)
        }
    };
    Ok(Plan {op,name:name.into(),version,mount:mount.mount_point,source:mount.source,archive,hash,inventory:inv,resolved})
}
pub async fn apply(plan: Plan, selected: &str) -> Result<String,String> {
    apply_with(&Live,plan,selected).await
}
async fn apply_with(cli:&impl Cli, plan: Plan, selected: &str) -> Result<String,String> {
    // Re-resolve the signed plan and inventory immediately before mutation.
    if prepare_with(cli,plan.op,&plan.name,selected).await? != plan {
        return Err("План или состояние изменились. Сформируй новый план.".into());
    }
    let pinned = format!("{}@{}",plan.name,plan.version);
    if plan.op == Operation::Install {
        // YAM overloads the argument for local files. Never permit that path
        // interpretation; cwd is fixed to / and no local package is accepted.
        if cli.local_collision(&pinned) { return Err("Имя совпало с локальным файлом; операция отменена".into()); }
        cli.run(&["install",&pinned],300).await?;
    } else {
        cli.run(&["remove",&plan.name],120).await?;
    }
    let after = inventory(cli).await?;
    let mut expected = plan.inventory.clone();
    if plan.op == Operation::Install { expected.insert(plan.name.clone(),plan.version.clone()); }
    else { expected.remove(&plan.name); }
    if after != expected { return Err("CLI завершился, но состав пакетов отличается от плана; проверь YAM.".into()); }
    cli.run(&["doctor"],15).await?;
    Ok(format!("{} {} @ {} завершено. Список пакетов и doctor проверены.",plan.op.label(),plan.name,plan.version))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn rejects_injection_and_local_packages() {
        for s in ["-y","foo","../x","foo/../x","a/b;id","https://a/b","a/b.yampkg","foo/bar@1","a/b\n"] {
            assert!(!valid_name(s),"{s}");
        }
        assert!(valid_name("yam/test-tool"));
        assert!(protected("yam/luna"));
        assert!(protected("airplay/music-light"));
    }
    #[test] fn validates_plan_and_dependencies() {
        let inv = parse_inventory("yam/luna\t0.2.43\tplum\n").unwrap();
        let data = "yam/luna\t0.2.43\tp1\na/test\t1.0.0\tp2\n";
        assert_eq!(parse_plan(data,"a/test",&inv).unwrap(),("1.0.0".into(),"p2".into()));
        assert!(parse_plan("yam/luna\t0.3.0\tp1\na/test\t1.0.0\tp2\n","a/test",&inv).is_err());
        assert!(parse_plan("a/dep\t1.0.0\tp1\na/test\t1.0.0\tp2\n","a/test",&inv).is_err());
        assert!(parse_inventory("unexpected text").is_err());
    }
    #[test] fn validates_signed_index_shape() {
        let hash = "a".repeat(64);
        let inventory = parse_inventory("yam/luna\t0.2.43\tplum\n").unwrap();
        let mut v = serde_json::json!({"format":2,"name":"a/test","versions":{"1.0.0":{"conflicts":[],"replaces":[],"artifacts":{"plum":{"arch":"aarch64","url":"p2","size":50,"sha256":hash}}}}});
        assert_eq!(inspect_index(&v.to_string(),"a/test","1.0.0","p2",&inventory).unwrap().0,50);
        v["versions"]["1.0.0"]["replaces"] = serde_json::json!(["legacy/old"]);
        assert_eq!(inspect_index(&v.to_string(),"a/test","1.0.0","p2",&inventory).unwrap().0,50);
        let with_replaced = parse_inventory("yam/luna\t0.2.43\tplum\nlegacy/old\t1.0.0\tplum\n").unwrap();
        assert!(inspect_index(&v.to_string(),"a/test","1.0.0","p2",&with_replaced).is_err());
        v["versions"]["1.0.0"]["conflicts"] = serde_json::json!(["yam/luna"]);
        assert!(inspect_index(&v.to_string(),"a/test","1.0.0","p2",&inventory).is_err());
        v["versions"]["1.0.0"]["conflicts"] = serde_json::json!("not-an-array");
        assert!(inspect_index(&v.to_string(),"a/test","1.0.0","p2",&inventory).is_err());
    }
    #[test] fn parses_catalog_search_results_and_rejects_unknown_rows() {
        let rows = parse_catalog("author/tool\t1.2.0\tПростая утилита\nauthor/other\t2.0.0\tЕщё одна утилита\n").unwrap();
        assert_eq!(rows.len(),2);
        assert_eq!(rows[0].0, "author/tool");
        assert_eq!(rows[0].1, "1.2.0");
        assert!(rows[0].2.contains("Простая утилита"));
        assert!(parse_catalog("unexpected output").is_err());
    }
    #[tokio::test] async fn command_runner_handles_exit_output_and_timeout() {
        let mut cmd=command("/bin/echo");cmd.arg("fixture");
        assert_eq!(execute(cmd,2).await.unwrap(),"fixture\n");
        assert!(execute(command("/bin/false"),2).await.is_err());
        let mut cmd=command("/bin/sleep");cmd.arg("2");
        assert!(execute(cmd,1).await.is_err());
    }

    struct Fake {
        items: std::sync::Mutex<Inventory>,
        calls: std::sync::Mutex<Vec<String>>,
        mismatch: bool,
    }
    impl Fake {
        fn new() -> Self { Self { items: std::sync::Mutex::new(parse_inventory("yam/luna\t0.2.43\tplum\n").unwrap()), calls:std::sync::Mutex::new(Vec::new()), mismatch:false } }
    }
    impl Cli for Fake {
        fn available(&self) -> Result<(),String> { Ok(()) }
        fn target(&self, selected:&str) -> Result<storage::MountInfo,String> {
            if selected != "auto" { return Err("wrong storage".into()); }
            let mut m = storage::parse_mountinfo("1 0 8:1 / /data rw - ubifs /dev/ubi rw").pop().unwrap();
            m.free_bytes = Some(30*1_048_576); Ok(m)
        }
        fn local_collision(&self,_:&str) -> bool { false }
        async fn run(&self,args:&[&str],_:u64) -> Result<String,String> {
            self.calls.lock().unwrap().push(args.join(" "));
            let mut items = self.items.lock().unwrap();
            match args {
                ["list"] => Ok(items.iter().map(|(n,v)| format!("{n}\t{v}\tplum\n")).collect::<String>()),
                ["doctor"] => Ok("OK".into()),
                ["registry","list"] => Ok("official\thttps://fixture.invalid\n".into()),
                ["plan","a/test"] => Ok("yam/luna\t0.2.43\tp1\na/test\t1.0.0\tp2\n".into()),
                ["info","a/test"] => Ok(serde_json::json!({"format":2,"name":"a/test","versions":{"1.0.0":{"conflicts":[],"replaces":[],"artifacts":{"plum":{"arch":"aarch64","url":"p2","size":50,"sha256":"a".repeat(64)}}}}}).to_string()),
                ["install","a/test@1.0.0"] => { if !self.mismatch { items.insert("a/test".into(),"1.0.0".into()); } Ok("Installed".into()) },
                ["remove","a/test"] => {items.remove("a/test"); Ok("Removed".into())},
                _ => Err("unexpected CLI".into())
            }
        }
    }
    #[tokio::test] async fn fixture_install_then_remove_verifies_real_inventory_transition() {
        let cli = Fake::new();
        let p = prepare_with(&cli,Operation::Install,"a/test","auto").await.unwrap();
        assert!(!cli.calls.lock().unwrap().iter().any(|s| s.starts_with("install")));
        assert!(apply_with(&cli,p,"auto").await.is_ok());
        assert_eq!(cli.items.lock().unwrap().get("a/test").unwrap(),"1.0.0");
        let p = prepare_with(&cli,Operation::Remove,"a/test","auto").await.unwrap();
        assert!(apply_with(&cli,p,"auto").await.is_ok());
        assert!(!cli.items.lock().unwrap().contains_key("a/test"));
        assert!(cli.items.lock().unwrap().contains_key("yam/luna"));
    }
    #[tokio::test] async fn fixture_rejects_changed_plan_and_false_success() {
        let mut cli = Fake::new();
        let p = prepare_with(&cli,Operation::Install,"a/test","auto").await.unwrap();
        cli.items.lock().unwrap().insert("a/other".into(),"1.0.0".into());
        assert!(apply_with(&cli,p,"auto").await.is_err());
        assert!(!cli.calls.lock().unwrap().iter().any(|s| s.starts_with("install")));
        let p = prepare_with(&cli,Operation::Install,"a/test","auto").await.unwrap();
        cli.mismatch = true;
        assert!(apply_with(&cli,p,"auto").await.is_err());
        assert!(prepare_with(&cli,Operation::Install,"a/test","/tmp/usb").await.is_err());
    }
}
