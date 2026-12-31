use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfo {
    pub mount_point: String,
    pub fs_type: String,
    pub source: String,
    pub read_only: bool,
    pub noexec: bool,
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
            free_bytes: None,
            total_bytes: None,
        })
    }).collect()
}

#[cfg(target_os = "linux")]
fn capacity(path: &str) -> Option<(u64,u64)> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};
    let path = Path::new(path);
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    (result == 0).then(|| ((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64), (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64)))
}

#[cfg(not(target_os = "linux"))]
fn capacity(_path: &str) -> Option<(u64,u64)> { None }

pub fn scan() -> Vec<MountInfo> {
    let mut mounts:Vec<_> = all_mounts().into_iter().filter(is_storage_mount).collect();
    mounts.sort_by_key(|m| {
        if m.mount_point.contains("usbhost") && m.fs_type != "fuse" { 0 }
        else if m.mount_point.starts_with("/media") || m.mount_point.starts_with("/mnt") { 1 }
        else if matches!(m.mount_point.as_str(),"/bkupgrade"|"/data"|"/opt") { 2 }
        else { 3 }
    });
    mounts
}

pub fn describe(mount: &MountInfo) -> String {
    let mut flags = Vec::new();
    if mount.read_only { flags.push("только чтение"); }
    if mount.noexec { flags.push("noexec — запуск запрещён"); }
    let free = mount.free_bytes.map(|n| match mount.total_bytes {
        Some(total) => format!("свободно {:.1}/{:.1} MiB", n as f64 / 1_048_576.0,total as f64 / 1_048_576.0),
        None => format!("свободно {:.1} MiB",n as f64 / 1_048_576.0)
    })
        .unwrap_or_else(|| "свободное место неизвестно".to_owned());
    let suffix = if flags.is_empty() { String::new() } else { format!("; {}", flags.join(", ")) };
    format!("{} — {} ({}, {}{})", mount.mount_point, mount.fs_type, mount.source, free, suffix)
}

pub fn as_json() -> Value {
    json!({"mounts": scan().into_iter().map(|m| json!({
        "mount_point": m.mount_point,
        "filesystem": m.fs_type,
        "source": m.source,
        "read_only": m.read_only,
        "noexec": m.noexec,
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
        return Err(format!("Накопитель {} не подходит для программ: {}", mount.mount_point, describe(mount)));
    }
    Ok(mount)
}

pub fn all_mounts() -> Vec<MountInfo> {
    let Ok(input) = std::fs::read_to_string("/proc/self/mountinfo") else { return Vec::new() };
    parse_mountinfo(&input).into_iter().map(|mut mount| {
        if let Some((free,total)) = capacity(&mount.mount_point) { mount.free_bytes = Some(free); mount.total_bytes = Some(total); }
        mount
    }).collect()
}

// The index exposes compressed archive size only. This is a conservative
// estimate, NOT a bound on unpacked data. Do not promise transactional rollback.
pub fn check_budget(mount: &MountInfo, archive_bytes: u64) -> Result<(), String> {
    let required = archive_bytes.checked_mul(8).and_then(|n| n.checked_add(RESERVE))
        .ok_or("Переполнение размера пакета")?;
    if mount.free_bytes.unwrap_or(0) < required {
        return Err(format!("Недостаточно места: нужно ориентировочно {} MiB (включая резерв 16 MiB)", required.div_ceil(1_048_576)));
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
        assert!(install_mount(&fixtures, "/mnt/USB Drive").is_err());
        assert!(install_mount(&fixtures, "/media/card").is_err());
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
    }
}
