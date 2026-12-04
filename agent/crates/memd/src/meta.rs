//! Pod の名前・名前空間・注釈を調べる。
//!
//! cgroup のフォルダには Pod の UID しか書かれていないので、「どの名前空間の何という Pod か」は
//! Kubernetes に聞く必要がある。段階1では `kubectl get pods -A -o json` を呼ぶだけにして、
//! 段階1の S8 で kube-rs（API を直接読む）に置き換える。

use std::collections::HashMap;
use std::process::Command;

/// 「触らないで」を指定する注釈。値が "off" なら memd はその Pod に何もしない。
pub const OPT_OUT_ANNOTATION: &str = "mem-density.io/reclaim";

/// 既定で除外する名前空間（クラスタを動かすための Pod が入っている）
pub const DEFAULT_EXCLUDED_NS: &[&str] = &["kube-system", "kube-public", "kube-node-lease"];

#[derive(Debug, Clone, PartialEq)]
pub struct PodMeta {
    pub namespace: String,
    pub name: String,
    pub opted_out: bool,
}

/// UID → PodMeta の表。
pub type MetaMap = HashMap<String, PodMeta>;

/// `kubectl get pods -A -o json` の出力（JSON 文字列）から表を作る。
pub fn parse_pod_list(json: &str) -> Result<MetaMap, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("JSON を読めません: {e}"))?;
    let items = v["items"].as_array().ok_or("items がありません")?;
    let mut map = MetaMap::new();
    for it in items {
        let m = &it["metadata"];
        let (Some(uid), Some(ns), Some(name)) = (m["uid"].as_str(), m["namespace"].as_str(), m["name"].as_str()) else {
            continue;
        };
        let opted_out = m["annotations"][OPT_OUT_ANNOTATION].as_str().is_some_and(|v| v.eq_ignore_ascii_case("off"));
        map.insert(uid.to_string(), PodMeta { namespace: ns.to_string(), name: name.to_string(), opted_out });
    }
    Ok(map)
}

/// kubectl を呼んで表を作る。KUBECTL 環境変数でコマンドを変えられる（k3s なら "k3s kubectl" も可）。
pub fn fetch() -> Result<MetaMap, String> {
    let cmd = std::env::var("KUBECTL").unwrap_or_else(|_| "kubectl".into());
    let mut parts = cmd.split_whitespace();
    let prog = parts.next().ok_or("KUBECTL が空です")?;
    let out = Command::new(prog)
        .args(parts)
        .args(["get", "pods", "-A", "-o", "json"])
        .output()
        .map_err(|e| format!("{cmd} を実行できません: {e}"))?;
    if !out.status.success() {
        return Err(format!("{cmd} が失敗しました: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse_pod_list(&String::from_utf8_lossy(&out.stdout))
}

/// この Pod を除外するか。情報が無い Pod も除外する（分からないものには触らない）。
pub fn is_excluded(meta: Option<&PodMeta>, excluded_ns: &[String]) -> bool {
    match meta {
        None => true,
        Some(m) => excluded_ns.iter().any(|ns| ns == &m.namespace),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"items":[
      {"metadata":{"uid":"aa-1","namespace":"bench","name":"sandbox-1"}},
      {"metadata":{"uid":"bb-2","namespace":"bench","name":"sandbox-2","annotations":{"mem-density.io/reclaim":"off"}}},
      {"metadata":{"uid":"cc-3","namespace":"kube-system","name":"coredns-x"}}
    ]}"#;

    fn ns() -> Vec<String> {
        DEFAULT_EXCLUDED_NS.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_names_and_annotation() {
        let m = parse_pod_list(SAMPLE).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m["aa-1"].name, "sandbox-1");
        assert!(!m["aa-1"].opted_out);
        assert!(m["bb-2"].opted_out);
    }

    #[test]
    fn kube_system_and_unknown_are_excluded() {
        let m = parse_pod_list(SAMPLE).unwrap();
        assert!(!is_excluded(m.get("aa-1"), &ns()));
        assert!(is_excluded(m.get("cc-3"), &ns()));
        assert!(is_excluded(m.get("zz-unknown"), &ns()));
    }

    #[test]
    fn broken_json_is_an_error() {
        assert!(parse_pod_list("not json").is_err());
    }
}
