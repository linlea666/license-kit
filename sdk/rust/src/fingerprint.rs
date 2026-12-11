//! 机器指纹（docs/INTEGRATION.md 第 3 节）。原始机器标识只在本机使用，不会发给服务端。
//!
//! - macOS：IOPlatformUUID
//! - Windows：MachineGuid、SMBIOS UUID、系统盘卷序列号，三项中两项和上次一致就视为同一台设备
//! - Linux：/etc/machine-id
//!
//! 指纹 = hex(sha256(产品盐 + ":" + 各项用 "|" 连接))。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 上一次计算的结果，存在本地状态里，用来容忍一项硬件变化。只保存各项的 hash，不保存原始标识。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintRecord {
    pub fingerprint: String,
    pub component_hashes: Vec<String>,
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    hex::encode(h.finalize())
}

/// 根据机器标识计算指纹。`previous` 是上次的结果：多数项（如三项中的两项）仍一致时沿用上次的指纹。
pub fn compute(
    salt: &str,
    components: &[String],
    previous: Option<&FingerprintRecord>,
) -> FingerprintRecord {
    let hashes: Vec<String> = components
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if c.is_empty() {
                String::new()
            } else {
                sha256_hex(&[
                    salt.as_bytes(),
                    b":",
                    i.to_string().as_bytes(),
                    b":",
                    c.as_bytes(),
                ])
            }
        })
        .collect();
    if let Some(prev) = previous {
        if prev.component_hashes.len() == hashes.len() {
            let same = hashes
                .iter()
                .zip(&prev.component_hashes)
                .filter(|(a, b)| !a.is_empty() && a == b)
                .count();
            if same * 2 > hashes.len() {
                return FingerprintRecord {
                    fingerprint: prev.fingerprint.clone(),
                    component_hashes: hashes,
                };
            }
        }
    }
    let joined = components.join("|");
    FingerprintRecord {
        fingerprint: sha256_hex(&[salt.as_bytes(), b":", joined.as_bytes()]),
        component_hashes: hashes,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("读取机器标识失败：{0}")]
pub struct FingerprintError(pub String);

/// 读取本机的原始标识。读不到的项为空字符串；全部读不到时返回错误。
pub fn machine_components() -> Result<Vec<String>, FingerprintError> {
    let comps = platform::components();
    if comps.iter().all(String::is_empty) {
        return Err(FingerprintError(
            "这台机器上读不到任何可用的机器标识".into(),
        ));
    }
    Ok(comps)
}

#[cfg(target_os = "macos")]
mod platform {
    pub fn components() -> Vec<String> {
        let out = std::process::Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output();
        let text = out
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let uuid = text
            .lines()
            .find(|l| l.contains("\"IOPlatformUUID\""))
            .and_then(|l| l.split('"').nth(3))
            .unwrap_or_default()
            .to_string();
        vec![uuid]
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::RegKey;

    fn reg(path: &str, name: &str) -> String {
        // 32 位程序也读 64 位视图，否则 MachineGuid 会读不到
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
            .and_then(|k| k.get_value::<String, _>(name))
            .unwrap_or_default()
            .trim_matches(|c| c == '{' || c == '}')
            .to_lowercase()
    }

    fn system_volume_serial() -> String {
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let root: Vec<u16> = format!("{drive}\\").encode_utf16().chain(Some(0)).collect();
        let mut serial = 0u32;
        // SAFETY：root 以 0 结尾；不需要的输出缓冲区传空指针和 0 长度，这是 API 允许的用法
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                &mut serial,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 {
            String::new()
        } else {
            format!("{serial:08x}")
        }
    }

    pub fn components() -> Vec<String> {
        vec![
            reg(r"SOFTWARE\Microsoft\Cryptography", "MachineGuid"),
            // HardwareConfig\LastConfig 的值就是 SMBIOS UUID，不用启动 WMI
            reg(r"SYSTEM\HardwareConfig", "LastConfig"),
            system_volume_serial(),
        ]
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    pub fn components() -> Vec<String> {
        let id = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        vec![id.trim().to_string()]
    }
}

/// 设备名和系统版本，用于后台展示和 R7 的「已在其他设备使用」提示。
pub fn device_name() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(o) = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            let n = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !n.is_empty() {
                return n;
            }
        }
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_default()
}

pub fn os_version() -> String {
    #[cfg(target_os = "macos")]
    {
        let v = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output();
        let v = v
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        format!("macos {v}").trim().to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::consts::OS.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comps(a: &str, b: &str, c: &str) -> Vec<String> {
        vec![a.into(), b.into(), c.into()]
    }

    #[test]
    fn deterministic_and_salted() {
        let a = compute("fs_1", &comps("g", "u", "d"), None);
        assert_eq!(a, compute("fs_1", &comps("g", "u", "d"), None));
        assert_eq!(a.fingerprint.len(), 64);
        assert_ne!(
            a.fingerprint,
            compute("fs_2", &comps("g", "u", "d"), None).fingerprint,
            "salt must matter"
        );
        assert!(
            !a.component_hashes.iter().any(|h| h.contains('g')),
            "raw ids must not be stored"
        );
    }

    #[test]
    fn two_of_three_keeps_identity() {
        let first = compute("fs", &comps("guid", "uuid", "disk-1"), None);
        // 换了系统盘：其余两项一致，指纹不变
        let after_disk = compute("fs", &comps("guid", "uuid", "disk-2"), Some(&first));
        assert_eq!(after_disk.fingerprint, first.fingerprint);
        // 再换主板：和上一次只剩一项一致，视为新设备
        let after_board = compute("fs", &comps("guid", "uuid-2", "disk-3"), Some(&after_disk));
        assert_ne!(after_board.fingerprint, first.fingerprint);
        // 读不到的项不算一致
        let missing = compute("fs", &comps("guid", "", ""), Some(&first));
        assert_ne!(missing.fingerprint, first.fingerprint);
    }

    #[test]
    fn single_component_platforms() {
        let a = compute("fs", &["mac-uuid".to_string()], None);
        assert_eq!(
            compute("fs", &["mac-uuid".to_string()], Some(&a)).fingerprint,
            a.fingerprint
        );
        assert_ne!(
            compute("fs", &["other".to_string()], Some(&a)).fingerprint,
            a.fingerprint
        );
    }

    /// 在真实机器上能读到标识（CI 会在 macOS、Windows、Linux 上各跑一次）
    #[test]
    fn reads_this_machine() {
        let c = machine_components().expect("machine id");
        let filled = c.iter().filter(|s| !s.is_empty()).count();
        println!(
            "platform={} components={} filled={}",
            std::env::consts::OS,
            c.len(),
            filled
        );
        if cfg!(target_os = "windows") {
            assert_eq!(c.len(), 3);
            assert!(
                filled >= 2,
                "windows should expose at least two identifiers"
            );
        }
        // 同一台机器连续读两次结果一致
        assert_eq!(c, machine_components().unwrap());
    }
}
