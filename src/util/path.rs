//! パス変換ユーティリティ（WSL ↔ Windows）。

use std::path::{Path, PathBuf};

/// Windows パスを WSL `/mnt/<drive>/...` 形式へ変換する。
pub fn windows_to_wsl(path: &Path) -> Option<PathBuf> {
    let original = path.to_str()?;
    let raw = if original.starts_with('/')
        && original.chars().nth(2).map(|ch| ch == ':').unwrap_or(false)
    {
        &original[1..]
    } else {
        original
    };
    let mut chars = raw.chars();
    let drive_letter = chars.next()?.to_ascii_lowercase();
    if chars.next()? != ':' {
        return None;
    }
    let mut result = PathBuf::from("/mnt");
    result.push(drive_letter.to_string());
    let mut current_segment = String::new();
    for ch in raw[2..].chars() {
        match ch {
            '\\' | '/' => {
                if !current_segment.is_empty() {
                    result.push(current_segment.clone());
                    current_segment.clear();
                }
            }
            _ => current_segment.push(ch),
        }
    }
    if !current_segment.is_empty() {
        result.push(current_segment);
    }
    Some(result)
}

/// WSL `/mnt/<drive>/...` 形式を Windows パスに変換する。
pub fn wsl_to_windows(path: &Path) -> Option<PathBuf> {
    let raw = path.to_str()?;
    let prefix = raw.strip_prefix("/mnt/")?;
    let mut parts = prefix.split('/');
    let drive = parts.next()?;
    if drive.len() != 1 {
        return None;
    }
    let mut result = String::new();
    result.push(drive.chars().next()?.to_ascii_uppercase());
    result.push(':');
    for part in parts {
        if part.is_empty() {
            continue;
        }
        result.push('\\');
        result.push_str(part);
    }
    Some(PathBuf::from(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_windows_to_wsl() {
        let path = Path::new(r"C:\dev\project\src\main.rs");
        let converted = windows_to_wsl(path).expect("conversion");
        assert_eq!(converted, PathBuf::from("/mnt/c/dev/project/src/main.rs"));
    }

    #[test]
    fn convert_windows_to_wsl_with_leading_slash() {
        let path = Path::new("/d:/workspace/src/lib.rs");
        let converted = windows_to_wsl(path).expect("conversion");
        assert_eq!(converted, PathBuf::from("/mnt/d/workspace/src/lib.rs"));
    }

    #[test]
    fn convert_wsl_to_windows() {
        let path = Path::new("/mnt/d/rust/game/lib.rs");
        let converted = wsl_to_windows(path).expect("conversion");
        assert_eq!(converted, PathBuf::from(r"D:\rust\game\lib.rs"));
    }

    #[test]
    fn invalid_wsl_path_returns_none() {
        let path = Path::new("/home/user");
        assert!(wsl_to_windows(path).is_none());
    }
}
