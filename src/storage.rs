use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfo {
    pub mount_point: String,
    pub fs_type: String,
    pub source: String,
    pub read_only: bool,
    pub noexec: bool,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

const PSEUDO_FILESYSTEMS: &[&str] = &[
    "proc", "sysfs", "tmpfs", "devtmpfs", "devpts", "cgroup", "cgroup2",
    "securityfs", "pstore", "debugfs", "tracefs", "configfs", "fusectl",
    "mqueue", "bpf", "rpc_pipefs", "autofs", "nsfs", "efivarfs", "hugetlbfs",
    "binfmt_misc", "selinuxfs", "ramfs", "rootfs", "sockfs", "bdev", "pipefs",
];

fn is_storage_mount(mount: &MountInfo) -> bool {
    !PSEUDO_FILESYSTEMS.contains(&mount.fs_type.as_str())
        && (mount.mount_point == "/bkupgrade"
            || mount.mount_point == "/tmp/usbhost-ro-disk"
            || mount.mount_point == "/tmp/usbhost-ro-card-disk"
            || mount.mount_point.starts_with("/mnt/")
            || mount.mount_point.starts_with("/media/")
            || mount.mount_point == "/opt")
}

pub fn unescape_mount_field(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            let oct = ((bytes[i + 1] - b'0') as u16) * 64
                + ((bytes[i + 2] - b'0') as u16) * 8
                + (bytes[i + 3] - b'0') as u16;
            out.push(oct as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_mountinfo(input: &str) -> Vec<MountInfo> {
    input.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let separator = fields.iter().position(|field| *field == "-")?;
        if separator < 6 || fields.len() <= separator + 3 {
            return None;
        }
        let super_options = fields[separator + 3..].join(",");
        let all_options = format!("{},{}", fields[5], super_options);
        Some(MountInfo {
            mount_point: unescape_mount_field(fields[4]),
            fs_type: fields[separator + 1].to_owned(),
            source: unescape_mount_field(fields[separator + 2]),
            read_only: all_options.split(',').any(|option| option == "ro"),
            noexec: all_options.split(',').any(|option| option == "noexec"),
            used_bytes: None,
            free_bytes: None,
            total_bytes: None,
        })
    }).collect()
}

#[cfg(target_os = "linux")]
fn capacity(path: &str) -> Option<(u64,u64,u64)> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};
    let path = Path::new(path);
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    (result == 0).then(|| (
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64),
        (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64),
        (stat.f_blocks.saturating_sub(stat.f_bfree) as u64).saturating_mul(stat.f_frsize as u64),
    ))
}

#[cfg(not(target_os = "linux"))]
fn capacity(_path: &str) -> Option<(u64,u64,u64)> { None }

pub fn scan() -> Vec<MountInfo> {
    let mut mounts:Vec<_> = all_mounts().into_iter().filter(is_storage_mount).collect();
    mounts.sort_by_key(|m| {
        if m.mount_point == "/bkupgrade" { 0 }
        else if m.mount_point == "/tmp/usbhost-ro-disk" { 1 }
        else if m.mount_point == "/tmp/usbhost-ro-card-disk" { 2 }
        else if m.mount_point.starts_with("/media") || m.mount_point.starts_with("/mnt") { 3 }
        else { 3 }
    });
    mounts
}

pub fn friendly_mount_label(path: &str) -> String {
    match path {
        "/bkupgrade" | "/data" => "Внутренняя память станции".into(),
        "/tmp/usbhost-ro-disk" => "USB-флешка".into(),
        "/tmp/usbhost-ro-card-disk" => "Карта microSD".into(),
        path if path.starts_with("/media/") || path.starts_with("/mnt/") => format!("Внешний накопитель ({path})"),
        path => format!("Системный раздел ({path})"),
    }
}

fn friendly_name(mount: &MountInfo) -> String { friendly_mount_label(&mount.mount_point) }

fn human_size(bytes: u64) -> String {
    const MB: f64 = 1_048_576.0;
    const GB: f64 = 1_073_741_824.0;
    if bytes >= 1024 * 1024 * 1024 { format!("{:.2} ГБ", bytes as f64 / GB) }
    else if bytes < 1024 * 1024 { format!("{} КБ", bytes / 1024) }
    else { format!("{:.1} МБ", bytes as f64 / MB) }
}

fn progress_bar(used: u64, total: u64) -> String {
    if total == 0 { return "[нет данных]".into(); }
    let percent = ((used.saturating_mul(100) / total).min(100)) as usize;
    let filled = (percent * 12 / 100).min(12);
    format!("[{}{}] {percent}% занято", "█".repeat(filled), "░".repeat(12 - filled))
}

fn friendly_mount(mount: &MountInfo) -> String {
    let label = friendly_name(mount);
    let (capacity, usage) = match (mount.free_bytes, mount.total_bytes) {
        (Some(free), Some(total)) if total > 0 => {
            let used = mount.used_bytes.unwrap_or_else(|| total.saturating_sub(free));
            (format!("Занято {} из {}; свободно {}", human_size(used), human_size(total), human_size(free)), progress_bar(used, total))
        }
        (Some(free), _) => (format!("Свободно {}", human_size(free)), "".into()),
        _ => ("Размер накопителя пока неизвестен".into(), "".into()),
    };
    let status = if mount.read_only {
        "Только просмотр: записывать и устанавливать программы нельзя."
    } else if mount.noexec {
        "Файлы хранить можно, но запускать программы с этого накопителя система не разрешает."
    } else if matches!(mount.fs_type.as_str(), "ubifs" | "ext2" | "ext3" | "ext4" | "f2fs" | "btrfs" | "xfs" | "jffs2") {
        "Подходит для запуска программ."
    } else {
        "Подходит для хранения файлов; пригодность для установки программ не подтверждена."
    };
    if usage.is_empty() { format!("{label}\n{capacity}\n{status}") }
    else { format!("{label}\n{capacity}\n{usage}\n{status}") }
}

pub fn friendly_report() -> String {
    let mounts = scan();
    if mounts.is_empty() { return "Не удалось прочитать сведения о накопителях.".into(); }
    let mut report = mounts.iter().map(friendly_mount).collect::<Vec<_>>().join("\n\n");
    if mounts.iter().any(|m| m.mount_point == "/bkupgrade") {
        report.push_str("\n\nСейчас приложения YAM устанавливаются во внутреннюю память. Перенос на USB или microSD пока не включён.");
    }
    report
}

pub fn as_json() -> Value {
    json!({"mounts": scan().into_iter().map(|m| json!({
        "mount_point": m.mount_point,
        "filesystem": m.fs_type,
        "source": m.source,
        "read_only": m.read_only,
        "noexec": m.noexec,
        "used_bytes": m.used_bytes,
        "free_bytes": m.free_bytes,
        "total_bytes": m.total_bytes
    })).collect::<Vec<_>>()})
}


pub const RESERVE: u64 = 16 * 1_048_576;

// Resolve the deepest actual mount, including pseudo mounts: never fall back
// to the parent if a nested mount is not compatible.
pub fn install_mount<'a>(mounts: &'a [MountInfo], path: &str) -> Result<&'a MountInfo, String> {
    let path = std::path::Path::new(path);
    let mount = mounts.iter().filter(|m| path.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.len()).ok_or("Точка монтирования не найдена")?;
    if mount.read_only || mount.noexec || !matches!(mount.fs_type.as_str(),
        "ubifs" | "ext2" | "ext3" | "ext4" | "f2fs" | "btrfs" | "xfs" | "jffs2") {
        let reason = if mount.read_only {
            "он доступен только для чтения"
        } else if mount.noexec {
            "система запрещает запускать с него программы"
        } else {
            "его формат не подходит для запуска Linux-программ"
        };
        return Err(format!("{} нельзя использовать для установки: {reason}.", friendly_mount_label(&mount.mount_point)));
    }
    Ok(mount)
}

pub fn all_mounts() -> Vec<MountInfo> {
    let Ok(input) = std::fs::read_to_string("/proc/self/mountinfo") else { return Vec::new() };
    parse_mountinfo(&input).into_iter().map(|mut mount| {
        if let Some((free,total,used)) = capacity(&mount.mount_point) {
            mount.free_bytes = Some(free);
            mount.total_bytes = Some(total);
            mount.used_bytes = Some(used);
        }
        mount
    }).collect()
}

// The index exposes compressed archive size only. This is a conservative
// estimate, NOT a bound on unpacked data. Do not promise transactional rollback.
pub fn check_budget(mount: &MountInfo, archive_bytes: u64) -> Result<(), String> {
    let required = archive_bytes.checked_mul(8).and_then(|n| n.checked_add(RESERVE))
        .ok_or("Переполнение размера пакета")?;
    if mount.free_bytes.unwrap_or(0) < required {
        return Err(format!("Во внутренней памяти мало места: свободно {:.1} МБ, требуется ориентировочно {:.1} МБ с учётом запаса 16 МБ. USB и microSD сейчас нельзя использовать для запуска приложений.",
            mount.free_bytes.unwrap_or(0) as f64 / 1_048_576.0,
            required as f64 / 1_048_576.0));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "36 25 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n37 25 8:2 / /mnt/USB\\040Drive rw,nosuid,nodev,noexec,relatime - vfat /dev/sdb1 rw,uid=1000,gid=1000\n38 25 179:1 / /media/card ro,relatime - vfat /dev/mmcblk0p1 ro";

    #[test]
    fn parses_mount_points_filesystems_and_safety_flags() {
        let mounts = parse_mountinfo(SAMPLE);
        assert_eq!(mounts.len(), 3);
        assert_eq!(mounts[1].mount_point, "/mnt/USB Drive");
        assert_eq!(mounts[1].fs_type, "vfat");
        assert!(mounts[1].noexec);
        assert!(!mounts[1].read_only);
        assert!(mounts[2].read_only);
    }

    #[test]
    fn does_not_treat_rw_as_ro_or_exec_as_noexec() {
        let mounts = parse_mountinfo("1 0 0:1 / /mnt/data rw,relatime - ext4 /dev/sda rw");
        assert_eq!(mounts.len(), 1);
        assert!(!mounts[0].read_only);
        assert!(!mounts[0].noexec);
    }

    #[test]
    fn ignores_malformed_mountinfo_lines() {
        assert!(parse_mountinfo("not a mount record\n1 2 3:4 / / rw").is_empty());
    }

    #[test]
    fn excludes_kernel_pseudo_filesystems_from_storage_inventory() {
        let mounts = parse_mountinfo("1 0 0:1 / /proc rw - proc proc rw\n2 0 8:1 / /mnt/usb rw - vfat /dev/sda1 rw");
        let visible = mounts.into_iter().filter(is_storage_mount).collect::<Vec<_>>();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].mount_point, "/mnt/usb");
    }

    #[test]
    fn rejects_read_only_noexec_and_non_posix() {
        let fixtures = parse_mountinfo(SAMPLE);
        assert!(install_mount(&fixtures, "/mnt/USB Drive").unwrap_err().contains("запускать с него программы"));
        assert!(install_mount(&fixtures, "/media/card").unwrap_err().contains("только для чтения"));
        let fat = parse_mountinfo("1 0 8:1 / /mnt/fat rw - vfat /dev/sda rw");
        assert!(install_mount(&fat, "/mnt/fat").is_err());
    }

    #[test]
    fn uses_most_specific_mount_and_checks_reserve() {
        let mut fixtures = parse_mountinfo("1 0 8:1 / / rw - ext4 /dev/sda rw\n2 1 8:2 / /data rw - ubifs /dev/ubi rw");
        fixtures[1].free_bytes = Some(30 * 1_048_576);
        assert_eq!(install_mount(&fixtures, "/data/yam").unwrap().mount_point, "/data");
        assert!(check_budget(&fixtures[1], 2 * 1_048_576).is_err());
        assert!(check_budget(&fixtures[1], 1024).is_ok());
        let error = check_budget(&fixtures[1], 2 * 1_048_576).unwrap_err();
        assert!(error.contains("мало места"));
        assert!(error.contains("МБ"));
    }

    #[test]
    fn friendly_report_explains_read_only_and_noexec_in_plain_russian() {
        let mounts = parse_mountinfo("1 0 8:1 / /bkupgrade rw - ubifs /dev/ubi rw\n2 0 7:0 / /tmp/usbhost-ro-disk rw,noexec - vfat /dev/loop0 rw\n3 0 7:8 / /tmp/usbhost-ro-card-disk ro,noexec - vfat /dev/loop1 ro");
        let usb = friendly_mount(&mounts[1]);
        let card = friendly_mount(&mounts[2]);
        assert!(usb.contains("USB-флешка"));
        assert!(usb.contains("запускать программы"));
        assert!(card.contains("Карта microSD"));
        assert!(card.contains("Только просмотр"));
    }

    #[test]
    fn hides_raw_fuse_mounts_from_user_storage_list() {
        let mounts = parse_mountinfo("1 0 0:24 / /tmp/usbhost-ro-raw rw - fuse usbhost-rw-primary rw\n2 0 7:0 / /tmp/usbhost-ro-disk rw,noexec - vfat /dev/loop0 rw");
        let visible = mounts.into_iter().filter(is_storage_mount).collect::<Vec<_>>();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].mount_point, "/tmp/usbhost-ro-disk");
    }

    #[test]
    fn hides_system_partitions_and_shows_only_user_storage() {
        let mounts = parse_mountinfo("1 0 0:1 / / rw - ubifs /dev/root rw\n2 1 0:2 / /bkupgrade rw - ubifs /dev/ubi rw\n3 0 7:0 / /tmp/usbhost-ro-disk rw,noexec - vfat /dev/loop0 rw");
        let visible = mounts.into_iter().filter(is_storage_mount).collect::<Vec<_>>();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].mount_point, "/bkupgrade");
    }
}
