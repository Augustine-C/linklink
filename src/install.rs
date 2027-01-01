use crate::config::Config;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const EMBEDDED_PLUGIN: &str = include_str!("../plugin/linklink.ts");

fn opencode_config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OPENCODE_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("opencode")
}

fn find_opencode_config_file(dir: &Path) -> PathBuf {
    let jsonc = dir.join("opencode.jsonc");
    if jsonc.exists() {
        return jsonc;
    }
    dir.join("opencode.json")
}

/// Strips JSONC // comments, /* */ block comments, and trailing commas safely outside strings.
pub fn strip_jsonc(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;

    while i < chars.len() {
        let c = chars[i];
        if in_str {
            no_comments.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            no_comments.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        no_comments.push(c);
        i += 1;
    }

    // Remove trailing commas before } or ]
    let chars: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j], '}' | ']') {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn backup_file(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let bak = PathBuf::from(format!("{}.bak.{}", path.display(), ts));
    std::fs::copy(path, &bak).map_err(|e| format!("备份配置失败: {e}"))?;
    Ok(Some(bak))
}

fn load_config_json(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let raw = std::fs::read_to_string(path).map_err(|e| format!("读取配置失败: {e}"))?;
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    let clean = strip_jsonc(&raw);
    serde_json::from_str::<Value>(&clean)
        .map_err(|e| format!("解析 {} 失败（已跳过修改）: {e}", path.display()))
}

pub fn run_install() -> Result<(), String> {
    let data_dir = Config::data_dir();
    Config::ensure_default_config_file(&data_dir)
        .map_err(|e| format!("初始化默认配置失败: {e}"))?;

    let exe_path = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let exe_str = exe_path.to_string_lossy().to_string();

    let oc_dir = opencode_config_dir();
    let plugins_dir = oc_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).map_err(|e| format!("创建插件目录失败: {e}"))?;

    let plugin_path = plugins_dir.join("linklink.ts");
    let exe_literal = serde_json::to_string(&exe_str).map_err(|e| e.to_string())?;
    let rendered_plugin = EMBEDDED_PLUGIN.replace("__LINKLINK_EXE_PATH__", &exe_literal);
    std::fs::write(&plugin_path, rendered_plugin)
        .map_err(|e| format!("写入 OpenCode 插件失败: {e}"))?;

    let cfg_path = find_opencode_config_file(&oc_dir);
    let mut root = load_config_json(&cfg_path)?;
    let bak = backup_file(&cfg_path)?;

    let obj = root
        .as_object_mut()
        .ok_or_else(|| "OpenCode 配置文件根节点不是 JSON 对象".to_string())?;
    let mcp = obj
        .entry("mcp".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "opencode 配置中的 mcp 字段不是对象".to_string())?;
    let servers = mcp
        .entry("servers".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "opencode 配置中的 mcp.servers 字段不是对象".to_string())?;

    servers.insert(
        "linklink".to_string(),
        json!({
            "type": "local",
            "command": [exe_str, "mcp"]
        }),
    );

    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    std::fs::write(&cfg_path, format!("{}\n", pretty))
        .map_err(|e| format!("写入 OpenCode 配置失败: {e}"))?;

    println!("✅ 连连看 (linklink) 安装完成！");
    println!("   - 数据与配置目录: {}", data_dir.display());
    println!("   - OpenCode 插件: {}", plugin_path.display());
    println!("   - OpenCode 配置: {}", cfg_path.display());
    if let Some(b) = bak {
        println!("   - 原配置已备份至: {}", b.display());
    }
    println!("\n重启 OpenCode 即可自动采集会话并提供 MCP 记忆查询。");
    println!("直接运行 linklink 可打开本地服务与网页界面（默认 http://127.0.0.1:13320）。");
    Ok(())
}

pub fn run_uninstall() -> Result<(), String> {
    let oc_dir = opencode_config_dir();
    let plugin_path = oc_dir.join("plugins").join("linklink.ts");
    if plugin_path.exists() {
        std::fs::remove_file(&plugin_path).map_err(|e| format!("删除插件文件失败: {e}"))?;
        println!("已移除插件: {}", plugin_path.display());
    }

    let cfg_path = find_opencode_config_file(&oc_dir);
    if cfg_path.exists() {
        let mut root = load_config_json(&cfg_path)?;
        let bak = backup_file(&cfg_path)?;
        if let Some(servers) = root
            .get_mut("mcp")
            .and_then(|m| m.get_mut("servers"))
            .and_then(|s| s.as_object_mut())
        {
            if servers.remove("linklink").is_some() {
                let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
                std::fs::write(&cfg_path, format!("{}\n", pretty))
                    .map_err(|e| format!("更新 OpenCode 配置失败: {e}"))?;
                println!("已从 {} 移除 mcp.servers.linklink", cfg_path.display());
                if let Some(b) = bak {
                    println!("原配置已备份至: {}", b.display());
                }
            }
        }
    }

    println!(
        "卸载完成。你的记忆数据仍保留在 {}，如需彻底删除可手动移除该目录。",
        Config::data_dir().display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_jsonc_comments_and_trailing_commas() {
        let raw = r#"{
            // comment with url http://127.0.0.1:13320
            "theme": "dark",
            /* multi-line
               comment */
            "mcp": {
                "servers": {
                    "existing": { "type": "local", "command": ["echo", "http://keep"], },
                },
            },
        }"#;
        let clean = strip_jsonc(raw);
        let parsed: Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcp"]["servers"]["existing"]["command"][1], "http://keep");
    }
}
