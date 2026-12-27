//! The header represents the default route, since rule mode can route individual
//! connections through different groups. Resolve groups to their selected leaf.
use crate::{api::Proxies, rule_manager::parts};
use anyhow::Result;
use std::collections::BTreeMap;
use yaml_serde::Value;

pub const MAX_DEPTH: usize = 16;
pub fn root(raw: &str) -> Result<String> {
    // This is the validated runtime configuration, whose size limit is higher
    // than the original subscription's after serialization and rule additions.
    let map: yaml_serde::Mapping = yaml_serde::from_str(raw)?;
    if let Some(Value::Sequence(rules)) = map.get(Value::from("rules")) {
        for rule in rules.iter().filter_map(Value::as_str) {
            if let Ok(rule) = parts(rule)
                && rule.kind == "MATCH"
            {
                return Ok(rule.policy.to_owned());
            }
        }
    }
    if let Some(Value::Sequence(groups)) = map.get(Value::from("proxy-groups")) {
        for group in groups {
            if let Some(name) = group.get("name").and_then(Value::as_str) {
                return Ok(name.to_owned());
            }
        }
    }
    Ok("DIRECT".into())
}
pub fn start<'a>(mode: &str, default: &'a str) -> &'a str {
    match mode {
        "direct" => "DIRECT",
        "global" => "GLOBAL",
        _ => default,
    }
}
pub fn terminal(name: &str) -> bool {
    matches!(name, "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS")
}
pub fn group<'a>(mode: &str, default: &'a str, proxies: &Proxies) -> Option<&'a str> {
    let name = start(mode, default);
    proxies
        .proxies
        .get(name)
        .filter(|group| !group.all.is_empty())
        .map(|_| name)
}
/// Returns the active group and the nested proxy groups along its current chain
/// in chain order.
pub fn active_chain_groups<'a>(active: Option<&str>, proxies: &'a Proxies) -> Vec<&'a str> {
    let Some(active) = active else {
        return Vec::new();
    };
    let Some((root, _)) = proxies.proxies.get_key_value(active) else {
        return Vec::new();
    };
    snapshot_path(root.as_str(), proxies)
        .unwrap_or_else(|| vec![root.as_str()])
        .into_iter()
        .filter(|name| {
            proxies
                .proxies
                .get(*name)
                .is_some_and(|proxy| !proxy.all.is_empty())
        })
        .collect()
}
/// Determines whether a proxy group should be displayed expanded.
/// Groups start collapsed so the list stays quick to scan; explicit user
/// overrides win, and leading search matches expand automatically. The
/// active routing chain no longer expands its groups (the group header
/// already names the selected node). `active_chain` is retained for
/// call-site compatibility.
pub fn group_expanded(
    name: &str,
    _active_chain: &[&str],
    query: &str,
    index: usize,
    search_expansion_limit: usize,
    overrides: &BTreeMap<String, bool>,
) -> bool {
    overrides
        .get(name)
        .copied()
        .unwrap_or_else(|| !query.is_empty() && index < search_expansion_limit)
}
/// Clears manual collapse overrides along a newly selected group's chain so the
/// chosen branch expands automatically while preserving manual expand choices.
pub fn clear_collapsed_for_selected_group(
    overrides: &mut BTreeMap<String, bool>,
    selected_node: &str,
    proxies: &Proxies,
) -> Vec<String> {
    let mut cleared = Vec::new();
    for group in active_chain_groups(Some(selected_node), proxies) {
        if matches!(overrides.get(group), Some(false)) {
            overrides.remove(group);
        }
        cleared.push(group.to_owned());
    }
    cleared
}
/// Proxy group names in the order the runtime configuration defines them
/// under `proxy-groups`. The controller API returns groups keyed by name, so
/// this list is the only record of the definition order. Duplicate names keep
/// their first position; entries without a name are skipped.
pub fn group_order(raw: &str) -> Result<Vec<String>> {
    let map: yaml_serde::Mapping = yaml_serde::from_str(raw)?;
    let mut order: Vec<String> = Vec::new();
    if let Some(Value::Sequence(groups)) = map.get(Value::from("proxy-groups")) {
        for group in groups {
            if let Some(name) = group.get("name").and_then(Value::as_str)
                && !order.iter().any(|seen| seen.as_str() == name)
            {
                order.push(name.to_owned());
            }
        }
    }
    Ok(order)
}
/// Orders proxy groups for display in configuration definition order, so the
/// list never reshuffles when the selected node or active chain changes.
/// Groups missing from `order` (for example provider-defined groups, or every
/// group when the order is unknown) keep their existing order after the
/// listed ones. GLOBAL is the entry group of global mode, so it leads there
/// and sinks last in every other mode.
pub fn arrange_groups<T>(
    groups: &mut [T],
    name: impl Fn(&T) -> &str,
    mode: &str,
    order: &[String],
) {
    groups.sort_by_key(|item| {
        let name = name(item);
        if name == "GLOBAL" {
            return if mode == "global" { (0, 0) } else { (3, 0) };
        }
        match order.iter().position(|listed| listed.as_str() == name) {
            Some(index) => (1, index),
            None => (2, 0),
        }
    });
}
/// Use the already loaded proxy page without fetching it a second time.
pub fn from_snapshot(root: &str, proxies: &Proxies) -> Option<String> {
    snapshot_path(root, proxies).and_then(|path| path.last().map(|name| (*name).to_owned()))
}

pub fn path_from_snapshot(root: &str, proxies: &Proxies) -> Option<Vec<String>> {
    snapshot_path(root, proxies).map(|path| path.into_iter().map(str::to_owned).collect())
}

fn snapshot_path<'a>(root: &'a str, proxies: &'a Proxies) -> Option<Vec<&'a str>> {
    let mut name = root;
    let mut visited = Vec::new();
    for _ in 0..MAX_DEPTH {
        if terminal(name) {
            visited.push(name);
            return Some(visited);
        }
        if visited.contains(&name) {
            return None;
        }
        visited.push(name);
        let Some(proxy) = proxies.proxies.get(name) else {
            // A valid group's selected provider member is absent from this map.
            return (visited.len() > 1).then_some(visited);
        };
        if proxy.now.as_str().is_empty() {
            return Some(visited);
        }
        name = proxy.now.as_str();
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_follow_the_configuration_order_and_sink_global_outside_global_mode() {
        // Definition order deliberately differs from alphabetical order, as
        // with Chinese group names sorted by code point in the API map.
        let defined: Vec<String> = ["Streaming", "Proxy", "Auto"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let arrange = |mode: &str, order: &[String]| {
            // Input arrives in the controller map's alphabetical order.
            let mut groups = ["Auto", "Extra", "GLOBAL", "Proxy", "Streaming"];
            arrange_groups(&mut groups, |name| name, mode, order);
            groups
        };
        // Listed groups follow the definition order; unlisted groups keep
        // their existing order after them; GLOBAL sinks outside global mode.
        assert_eq!(
            arrange("rule", &defined),
            ["Streaming", "Proxy", "Auto", "Extra", "GLOBAL"]
        );
        assert_eq!(
            arrange("direct", &defined),
            ["Streaming", "Proxy", "Auto", "Extra", "GLOBAL"]
        );
        // GLOBAL leads in global mode; the rest stays in definition order
        // regardless of which group GLOBAL currently routes through.
        assert_eq!(
            arrange("global", &defined),
            ["GLOBAL", "Streaming", "Proxy", "Auto", "Extra"]
        );
        // Without a known definition order the existing order is preserved,
        // apart from GLOBAL sinking outside global mode.
        assert_eq!(
            arrange("rule", &[]),
            ["Auto", "Extra", "Proxy", "Streaming", "GLOBAL"]
        );
        assert_eq!(
            arrange("global", &[]),
            ["GLOBAL", "Auto", "Extra", "Proxy", "Streaming"]
        );
    }
    #[test]
    fn group_order_reads_proxy_group_names_in_definition_order() {
        let raw = "proxy-groups:\n  - {name: Streaming, type: select}\n  - name: Proxy\n    type: select\n  - {name: Streaming, type: select}\n  - {type: select}\n  - plain\nproxies: []\n";
        assert_eq!(group_order(raw).unwrap(), ["Streaming", "Proxy"]);
        assert!(group_order("proxies: []").unwrap().is_empty());
        assert!(group_order("proxy-groups: not-a-list").unwrap().is_empty());
    }
    #[test]
    fn active_chain_groups_returns_nested_groups_in_chain_order_without_leaves() {
        let proxies: Proxies = serde_json::from_value(serde_json::json!({"proxies": {
            "GLOBAL": {"type":"Selector", "now":"Proxy", "all":["Proxy", "Streaming"]},
            "Proxy": {"type":"Selector", "now":"Canada", "all":["Canada", "Streaming"]},
            "Canada": {"type":"Selector", "now":"Canada01", "all":["Canada01", "ca-leaf"]},
            "Canada01": {"type":"URLTest", "now":"ca-leaf", "all":["ca-leaf"]},
            "Streaming": {"type":"Selector", "now":"DIRECT", "all":["DIRECT"]},
            "CycleA": {"type":"Selector", "now":"CycleB", "all":["CycleB"]},
            "CycleB": {"type":"Selector", "now":"CycleA", "all":["CycleA"]},
            "Provider": {"type":"Selector", "now":"missing-leaf", "all":["missing-leaf"]},
            "ca-leaf": {"type":"Trojan"}
        }}))
        .unwrap();
        assert_eq!(
            active_chain_groups(Some("Proxy"), &proxies),
            ["Proxy", "Canada", "Canada01"]
        );
        assert_eq!(
            active_chain_groups(Some("GLOBAL"), &proxies),
            ["GLOBAL", "Proxy", "Canada", "Canada01"]
        );
        assert_eq!(
            active_chain_groups(Some("Streaming"), &proxies),
            ["Streaming"]
        );
        assert_eq!(active_chain_groups(Some("CycleA"), &proxies), ["CycleA"]);
        assert_eq!(
            active_chain_groups(Some("Provider"), &proxies),
            ["Provider"]
        );
        assert!(active_chain_groups(Some("ca-leaf"), &proxies).is_empty());
        assert!(active_chain_groups(Some("Missing"), &proxies).is_empty());
        assert!(active_chain_groups(None, &proxies).is_empty());
    }
    #[test]
    fn group_expansion_defaults_collapsed_and_manual_overrides_win() {
        let proxies: Proxies = serde_json::from_value(serde_json::json!({"proxies": {
            "Proxy": {"type":"Selector", "now":"Germany", "all":["Germany", "Canada"]},
            "Germany": {"type":"Selector", "now":"Germany01", "all":["Germany01", "de-leaf"]},
            "Germany01": {"type":"URLTest", "now":"de-leaf", "all":["de-leaf"]},
            "Canada": {"type":"Selector", "now":"Canada01", "all":["Canada01", "ca-leaf"]},
            "Canada01": {"type":"URLTest", "now":"ca-leaf", "all":["ca-leaf"]},
            "Streaming": {"type":"Selector", "now":"de-leaf", "all":["de-leaf"]},
            "de-leaf": {"type":"Trojan"},
            "ca-leaf": {"type":"Trojan"}
        }}))
        .unwrap();
        let mut overrides = BTreeMap::new();
        let germany_chain = active_chain_groups(Some("Proxy"), &proxies);
        // Active-chain groups stay collapsed by default.
        assert!(!group_expanded(
            "Germany",
            &germany_chain,
            "",
            1,
            4,
            &overrides
        ));
        assert!(!group_expanded(
            "Germany01",
            &germany_chain,
            "",
            2,
            4,
            &overrides
        ));
        assert!(!group_expanded(
            "Canada",
            &germany_chain,
            "",
            3,
            4,
            &overrides
        ));
        // Manual expand survives chain changes; manual collapse blocks automatic expansion.
        overrides.insert("Streaming".into(), true);
        overrides.insert("Canada".into(), false);
        overrides.insert("Canada01".into(), true);
        let mut canada_proxies = proxies.clone();
        canada_proxies.proxies.get_mut("Proxy").unwrap().now = "Canada".into();
        let canada_chain = active_chain_groups(Some("Proxy"), &canada_proxies);
        assert!(!group_expanded(
            "Germany",
            &canada_chain,
            "",
            3,
            4,
            &overrides
        ));
        assert!(!group_expanded(
            "Germany01",
            &canada_chain,
            "",
            4,
            4,
            &overrides
        ));
        assert!(group_expanded(
            "Streaming",
            &canada_chain,
            "",
            5,
            4,
            &overrides
        ));
        assert!(!group_expanded(
            "Canada",
            &canada_chain,
            "",
            1,
            4,
            &overrides
        ));
        // Clearing a manual collapse returns to the collapsed default.
        assert_eq!(
            clear_collapsed_for_selected_group(&mut overrides, "Canada", &canada_proxies),
            ["Canada", "Canada01"]
        );
        assert!(!overrides.contains_key("Canada"));
        assert_eq!(overrides.get("Canada01"), Some(&true));
        assert!(!group_expanded(
            "Canada",
            &canada_chain,
            "",
            1,
            4,
            &overrides
        ));
        assert!(group_expanded(
            "Canada01",
            &canada_chain,
            "",
            2,
            4,
            &overrides
        ));
        // Selecting a leaf node leaves manual overrides untouched.
        assert!(
            clear_collapsed_for_selected_group(&mut overrides, "ca-leaf", &canada_proxies)
                .is_empty()
        );
        assert_eq!(overrides.get("Streaming"), Some(&true));
    }
    #[test]
    fn mode_and_first_fallback_determine_the_default_route() {
        let raw = "proxies: []\nproxy-groups: [{name: Secondary}]\nrules: [\"DOMAIN,a.test,DIRECT\", \"MATCH,Primary\", \"MATCH,DIRECT\"]";
        assert_eq!(root(raw).unwrap(), "Primary");
        assert_eq!(start("direct", "Primary"), "DIRECT");
        assert_eq!(start("global", "Primary"), "GLOBAL");
        assert_eq!(
            root("proxies: []\nproxy-groups: [{name: First}, {name: Second}]").unwrap(),
            "First"
        );
        assert_eq!(root("proxies: []").unwrap(), "DIRECT");
    }
    #[test]
    fn nested_groups_resolve_to_leaf_and_cycles_do_not_hang() {
        let proxies: Proxies = serde_json::from_value(serde_json::json!({"proxies": {
            "GLOBAL": {"type":"Selector", "now":"Main"},
            "Main": {"type":"Selector", "now":"Auto"},
            "Auto": {"type":"URLTest", "now":"日本节点"},
            "日本节点": {"type":"Trojan"},
            "Cycle": {"type":"Selector", "now":"Cycle"},
            "Provider": {"type":"Selector", "now":"provider leaf", "all":["provider leaf"]}
        }}))
        .unwrap();
        assert_eq!(
            from_snapshot("GLOBAL", &proxies).as_deref(),
            Some("日本节点")
        );
        assert_eq!(
            path_from_snapshot("GLOBAL", &proxies).unwrap(),
            ["GLOBAL", "Main", "Auto", "日本节点"]
        );
        assert_eq!(
            path_from_snapshot("Provider", &proxies).unwrap(),
            ["Provider", "provider leaf"]
        );
        assert_eq!(path_from_snapshot("DIRECT", &proxies).unwrap(), ["DIRECT"]);
        assert!(path_from_snapshot("Cycle", &proxies).is_none());
        assert!(path_from_snapshot("Missing", &proxies).is_none());
        assert!(from_snapshot("Cycle", &proxies).is_none());
        assert!(from_snapshot("Missing", &proxies).is_none());
        assert_eq!(
            from_snapshot("Provider", &proxies).as_deref(),
            Some("provider leaf")
        );
    }

    #[test]
    fn runtime_route_accepts_configs_larger_than_the_subscription_limit() {
        let mut raw = String::from("proxies: []\nrules: [\"MATCH,Primary\"]\n# ");
        raw.extend(std::iter::repeat_n('x', 10 * 1024 * 1024));
        assert_eq!(root(&raw).unwrap(), "Primary");
    }
}
