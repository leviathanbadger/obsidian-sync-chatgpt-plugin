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
    "remove_section",
    "remove_empty_section",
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
    pub fn valid(&self) -> bool {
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
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_allow_unnamed_actions_but_reject_obsolete_moderation_filters() {
        let rule = serde_json::json!({"action":"manual","operations":["remove_block"]});
        assert!(serde_json::from_value::<Rule>(rule).is_ok());
        assert!(
            serde_json::from_value::<Rule>(serde_json::json!({
                "action":"automatic","moderation":{"flagged":false}
            }))
            .is_err()
        );
    }
}
