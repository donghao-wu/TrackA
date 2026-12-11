use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

// ---------------------------------------------------------------------------
// Secure Custom Pill Avatar Storage (Zero-Dep Base64 + Magic Byte Allowlist)
// ---------------------------------------------------------------------------

pub const MAX_CUSTOM_AVATAR_BYTES: usize = 2 * 1024 * 1024;

pub fn sanitize_avatar_filename(raw: &str) -> Option<String> {
    match raw.trim() {
        "custom.png" => Some("custom.png".to_string()),
        "custom.jpg" => Some("custom.jpg".to_string()),
        "custom.gif" => Some("custom.gif".to_string()),
        "custom.webp" => Some("custom.webp".to_string()),
        _ => None,
    }
}

/// Sniffs magic bytes for safe raster image formats only (PNG, JPEG, GIF, WebP).
/// Explicitly rejects SVG/HTML/arbitrary payloads to prevent XSS inside WKWebView/WebView2.
pub fn sniff_safe_raster_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() < 12 || bytes.len() > MAX_CUSTOM_AVATAR_BYTES {
        return None;
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(("custom.png", "image/png"));
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(("custom.jpg", "image/jpeg"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("custom.gif", "image/gif"));
    }
    if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("custom.webp", "image/webp"));
    }
    None
}

fn decode_base64_clean(raw: &str) -> Result<Vec<u8>, String> {
    // Strip optional `data:image/...;base64,` prefix if supplied by FileReader.readAsDataURL
    let payload = match raw.trim().split_once(";base64,") {
        Some((_, b64)) => b64,
        None => raw.trim(),
    };
    let mut clean: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 == 1 {
        return Err("无效的 Base64 图片数据".to_string());
    }
    while clean.len() % 4 != 0 {
        clean.push(b'=');
    }
    // Pre-check max decoded length before allocating
    let approx_len = (clean.len() / 4) * 3;
    if approx_len > MAX_CUSTOM_AVATAR_BYTES + 4 {
        return Err("自定义头像大小不能超过 2 MB".to_string());
    }
    let val = |c: u8| -> Result<u8, String> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'+' | b'-' => Ok(62),
            b'/' | b'_' => Ok(63),
            _ => Err("图片 Base64 包含非法字符".to_string()),
        }
    };
    let mut out = Vec::with_capacity(approx_len);
    let chunk_count = clean.len() / 4;
    for (idx, chunk) in clean.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == chunk_count;
        if !is_last && (chunk[2] == b'=' || chunk[3] == b'=') {
            return Err("无效的 Base64 中途填充".to_string());
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err("无效的 Base64 填充".to_string());
        }
    }
    Ok(out)
}

fn encode_base64_standard(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn save_custom_pill_avatar_in(data_dir: &Path, data_base64: &str) -> Result<String, String> {
    static AVATAR_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let bytes = decode_base64_clean(data_base64)?;
    if bytes.len() > MAX_CUSTOM_AVATAR_BYTES {
        return Err("自定义头像大小不能超过 2 MB".to_string());
    }
    let Some((filename, _mime)) = sniff_safe_raster_image(&bytes) else {
        return Err("仅支持 PNG / JPG / GIF / WebP 格式图片（出于安全限制不支持 SVG）".to_string());
    };
    let avatars_dir = data_dir.join("avatars");
    fs::create_dir_all(&avatars_dir).map_err(|e| format!("创建头像目录失败: {e}"))?;
    let final_path = avatars_dir.join(filename);
    let nonce = AVATAR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = avatars_dir.join(format!(".{}.{}.{}.tmp", filename, std::process::id(), nonce));
    fs::write(&tmp_path, &bytes).map_err(|e| format!("写入头像临时文件失败: {e}"))?;
    if let Err(e) = tracka_protocol::atomic_replace_file(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("落盘自定义头像失败: {e}"));
    }
    // Remove only stale sibling avatar files with a different extension AFTER atomic replacement succeeds
    for candidate in ["custom.png", "custom.jpg", "custom.gif", "custom.webp"] {
        if candidate != filename {
            let _ = fs::remove_file(avatars_dir.join(candidate));
        }
    }
    Ok(filename.to_string())
}

pub fn load_custom_pill_avatar_data_url_in(
    data_dir: &Path,
    filename: Option<&str>,
) -> Option<String> {
    let safe_name = sanitize_avatar_filename(filename?)?;
    let path = data_dir.join("avatars").join(&safe_name);
    let bytes = fs::read(&path).ok()?;
    let (_, mime) = sniff_safe_raster_image(&bytes)?;
    Some(format!(
        "data:{mime};base64,{}",
        encode_base64_standard(&bytes)
    ))
}

pub fn clear_custom_pill_avatar_in(data_dir: &Path) {
    let avatars_dir = data_dir.join("avatars");
    for candidate in ["custom.png", "custom.jpg", "custom.gif", "custom.webp"] {
        let _ = fs::remove_file(avatars_dir.join(candidate));
    }
}
