//! YAML 解析与 YAML → JSON 转换共享边界：
//! - 统一调用 `apply_merge()`，避免 `<<: *anchor` 合并键在脚本覆写、规则注入或
//!   JSON 转换前丢失；
//! - 将 YAML 中的非字符串标量键（数字/布尔/null）稳定转为 JSON 字符串键，避免
//!   `serde_yaml::from_str::<serde_json::Value>` 直接报错。

use serde_yaml::Value as YamlValue;

/// 解析 YAML 并展开全部 `<<` merge 键。
pub(crate) fn parse_yaml(input: &str) -> Result<YamlValue, serde_yaml::Error> {
    let mut value: YamlValue = serde_yaml::from_str(input)?;
    value.apply_merge()?;
    Ok(value)
}

/// 将已展开 merge 键的 `serde_yaml::Value` 转为 `serde_json::Value`。
pub(crate) fn yaml_to_json(value: &YamlValue) -> Result<serde_json::Value, String> {
    match value {
        YamlValue::Null => Ok(serde_json::Value::Null),
        YamlValue::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        YamlValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(serde_json::Value::Number(i.into()))
            } else if let Some(u) = n.as_u64() {
                Ok(serde_json::Value::Number(u.into()))
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map(serde_json::Value::Number)
                    .ok_or_else(|| "YAML number is not finite JSON".to_string())
            } else {
                Err("Unsupported YAML number".to_string())
            }
        }
        YamlValue::String(s) => Ok(serde_json::Value::String(s.clone())),
        YamlValue::Sequence(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(yaml_to_json(item)?);
            }
            Ok(serde_json::Value::Array(out))
        }
        YamlValue::Mapping(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, val) in map {
                let key_str = yaml_key_to_string(key)?;
                out.insert(key_str, yaml_to_json(val)?);
            }
            Ok(serde_json::Value::Object(out))
        }
        YamlValue::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

pub(crate) fn yaml_key_to_string(key: &YamlValue) -> Result<String, String> {
    match key {
        YamlValue::String(s) => Ok(s.clone()),
        YamlValue::Number(n) => Ok(n.to_string()),
        YamlValue::Bool(b) => Ok(b.to_string()),
        YamlValue::Null => Ok("null".to_string()),
        YamlValue::Tagged(tagged) => yaml_key_to_string(&tagged.value),
        _ => Err("Unsupported non-scalar YAML mapping key".to_string()),
    }
}

/// 解析 YAML、展开 merge 键并转换为 `serde_json::Value`。
pub(crate) fn parse_yaml_as_json(input: &str) -> Result<serde_json::Value, String> {
    let value = parse_yaml(input).map_err(|e| e.to_string())?;
    yaml_to_json(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_yaml_merge_keys_into_json() {
        let yaml = r#"
base: &base
  type: ss
  cipher: aes-128-gcm
proxies:
  - <<: *base
    name: node-1
    server: 1.2.3.4
    port: 443
    password: secret
"#;
        let json = parse_yaml_as_json(yaml).unwrap();
        assert_eq!(json["proxies"][0]["type"], "ss");
        assert_eq!(json["proxies"][0]["cipher"], "aes-128-gcm");
        assert_eq!(json["proxies"][0]["name"], "node-1");
        assert!(json["proxies"][0].get("<<").is_none());
    }

    #[test]
    fn converts_non_string_scalar_mapping_keys() {
        let yaml = "ports:\n  80: http\n  true: enabled\n";
        let json = parse_yaml_as_json(yaml).unwrap();
        assert_eq!(json["ports"]["80"], "http");
        assert_eq!(json["ports"]["true"], "enabled");
    }
}
