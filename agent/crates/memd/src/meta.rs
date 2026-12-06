//! Pod の名前・名前空間・注釈を調べる。
//!
//! cgroup のフォルダには Pod の UID しか書かれていないので、「どの名前空間の何という Pod か」は
//! Kubernetes に聞く必要がある。
//!
//! 既定では kube-rs で API サーバーに直接聞く（DaemonSet の中ならサービスアカウント、
//! ノードの上なら KUBECONFIG を使う）。環境変数 NODE_NAME があれば、そのノードの Pod だけを聞く。
//! 環境変数 KUBECTL を設定したときだけ、昔の方法（`kubectl get pods -A -o json`）を使う。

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

/// Pod の情報を取る。KUBECTL が設定されていれば kubectl、なければ kube-rs。
pub fn fetch() -> Result<MetaMap, String> {
    match std::env::var("KUBECTL") {
        Ok(cmd) => fetch_kubectl(&cmd),
        Err(_) => fetch_api(),
    }
}

/// kube-rs で API サーバーに聞く。
fn fetch_api() -> Result<MetaMap, String> {
    use k8s_openapi::api::core::v1::Pod;
    use kube::api::{Api, ListParams};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio を起動できません: {e}"))?;
    rt.block_on(async {
        let client = kube::Client::try_default()
            .await
            .map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
        let mut lp = ListParams::default();
        if let Ok(node) = std::env::var("NODE_NAME") {
            lp = lp.fields(&format!("spec.nodeName={node}"));
        }
        let list = Api::<Pod>::all(client)
            .list(&lp)
            .await
            .map_err(|e| format!("Pod の一覧を取れません: {e}"))?;
        Ok(from_pods(&list.items))
    })
}

/// kube-rs の Pod から表を作る。
pub fn from_pods(pods: &[k8s_openapi::api::core::v1::Pod]) -> MetaMap {
    let mut map = MetaMap::new();
    for p in pods {
        let m = &p.metadata;
        let (Some(uid), Some(ns), Some(name)) = (&m.uid, &m.namespace, &m.name) else {
            continue;
        };
        let opted_out = m
            .annotations
            .as_ref()
            .and_then(|a| a.get(OPT_OUT_ANNOTATION))
            .is_some_and(|v| v.eq_ignore_ascii_case("off"));
        map.insert(uid.clone(), PodMeta { namespace: ns.clone(), name: name.clone(), opted_out });
    }
    map
}

/// kubectl を呼んで表を作る（KUBECTL="k3s kubectl" のようにコマンドを指定）。
fn fetch_kubectl(cmd: &str) -> Result<MetaMap, String> {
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

    /// 2026-12-06 の不具合の再発防止：rustls の暗号方式（ring）が選ばれていないと、
    /// HTTPS のクライアントを作る時点で panic した。接続はせず、作れることだけ確かめる。
    #[test]
    fn https_client_builds() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let cfg = kube::Config::new("https://127.0.0.1:6443".parse().unwrap());
            kube::Client::try_from(cfg).expect("HTTPS クライアントを作れること");
        });
    }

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
    fn kube_rs_pods_give_the_same_table() {
        let v: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
        let pods: Vec<k8s_openapi::api::core::v1::Pod> = serde_json::from_value(v["items"].clone()).unwrap();
        assert_eq!(from_pods(&pods), parse_pod_list(SAMPLE).unwrap());
    }

    #[test]
    fn broken_json_is_an_error() {
        assert!(parse_pod_list("not json").is_err());
    }
}
