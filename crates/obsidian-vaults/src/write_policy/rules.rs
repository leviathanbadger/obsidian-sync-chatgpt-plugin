use super::*;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Automatic,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conditional {
    pub default: Action,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Rule {
    pub action: Action,
    pub name: Option<String>,
    pub operations: Option<BTreeSet<String>>,
    pub destinations: Option<BTreeSet<String>>,
    pub properties: Option<BTreeSet<String>>,
    pub heading_path: Option<Vec<String>>,
    pub moderation: Option<ModerationFilter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModerationFilter {
    pub flagged: Option<bool>,
    pub unavailable: Option<bool>,
    pub categories: Option<BTreeSet<String>>,
}

pub const OPERATIONS: &[&str] = &[
    "create_task",
    "copy_task",
    "update_task",
    "complete_task",
    "move_task",
    "remove_task",
    "ensure_section",
    "move_section",
    "update_section",
    "insert_block",
    "move_block",
    "update_block",
    "remove_block",
    "merge_lists",
    "split_list",
    "patch",
    "undo",
    "set_property",
    "remove_property",
    "rename_property",
    "add_property_value",
    "remove_property_value",
    "add_tag",
    "remove_tag",
    "rename_tag",
    "add_alias",
    "remove_alias",
    "rename_alias",
];

impl Conditional {
    pub fn valid(&self, config: &Moderation) -> bool {
        self.rules.len() <= 128
            && self.rules.iter().all(|r| {
                r.name.as_ref().is_none_or(|n| {
                    !n.trim().is_empty() && n.len() <= 80 && !n.chars().any(char::is_control)
                }) && r.operations.as_ref().is_none_or(|ops| {
                    !ops.is_empty() && ops.iter().all(|v| OPERATIONS.contains(&v.as_str()))
                }) && r.destinations.as_ref().is_none_or(|paths| {
                    !paths.is_empty()
                        && paths.len() <= 128
                        && paths.iter().all(|p| valid_pattern(p, false))
                }) && r
                    .properties
                    .as_ref()
                    .is_none_or(|keys| !keys.is_empty() && valid_properties(keys))
                    && r.heading_path.as_ref().is_none_or(|parts| {
                        !parts.is_empty()
                            && parts.len() <= 6
                            && parts.iter().all(|s| !s.trim().is_empty() && s.len() <= 512)
                    })
                    && r.moderation.as_ref().is_none_or(|m| {
                        config.enabled
                            && (m.flagged.is_some()
                                || m.unavailable.is_some()
                                || m.categories.is_some())
                            && m.categories.as_ref().is_none_or(|c| {
                                !c.is_empty()
                                    && m.flagged != Some(false)
                                    && c.iter().all(|k| {
                                        if k == "custom" {
                                            return config.classifier.is_some();
                                        }
                                        CATEGORIES.contains(&k.as_str())
                                            && (config.categories.is_empty()
                                                || config.categories.contains(k))
                                    })
                            })
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rule_filters_require_active_categories() {
        let mut screening = Moderation::default();
        let rule = |key: &str| {
            serde_json::from_value::<Approval>(serde_json::json!({
                "mode":"conditional", "conditional":{"default":"automatic","rules":[
                    {"moderation":{"categories":[key]}, "action":"manual"}
                ]}
            }))
            .unwrap()
        };
        assert!(!rule("violence").valid(&screening));
        screening.enabled = true;
        screening.images = true;
        screening.categories.insert("violence".into());
        assert!(rule("violence").valid(&screening));
        for unknown in ["violance/graphic", "typo", "custom"] {
            assert!(!rule(unknown).valid(&screening));
        }
    }
}
