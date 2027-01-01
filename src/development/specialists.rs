//! Factory-owned skill instructions and permissions. Model output selects IDs only.
use super::*;

const TOOLS: &[&str] = &["read_file", "grep_search", "glob", "edit", "write_file"];
const SKILLS: &[(&str, &str)] = &[
    (
        "planning",
        "When context.planner.findings is present, review the proposal against the owner decisions and resolve only specific gaps. Otherwise trace the entry point, callers and tests. Group coupled changes into one assignment. Specify measurable outcomes and invite help only for an independent risk.",
    ),
    (
        "implementation",
        "Read the existing implementation and tests. Make the smallest complete change, covering callers and regression tests. Re-read changed code and check each criterion before finishing.",
    ),
    (
        "debugging",
        "Trace a failing input from its origin. Compare expected and actual behavior, identify the first divergence, and check a counterexample after the fix.",
    ),
    (
        "testing",
        "Map each criterion to observable behavior. Exercise boundary and failure cases against the evidence. Distinguish missing coverage from a demonstrated defect. Never claim a test ran without output.",
    ),
    (
        "review",
        "Check the actual change against its contract and callers. Look for regressions and unrelated changes. Cite concrete evidence for each blocking issue.",
    ),
    (
        "security",
        "Track trust boundaries, permissions and sensitive data flows. Check failure paths and ensure evidence does not expose private values.",
    ),
    (
        "ui",
        "Check loading, empty, error and success states, keyboard navigation, responsive layouts and accessible labels. Distinguish static inspection from browser verification.",
    ),
    (
        "performance",
        "Inspect repeated work, I/O and allocations in hot paths. Separate measured results from estimates and identify a reproducible check.",
    ),
];
pub(super) fn catalog() -> V {
    json!({"skills":SKILLS.iter().map(|(id,_)|id).collect::<Vec<_>>(),"tools":TOOLS,
        "rules":"Select 1-4 skills. Include read_file. Only developer must have edit or write_file. Other roles are read-only. max_turns 2-42 (default developer 42). No other settings.",
        "example":{"skills":["review","testing"],"tools":["read_file","grep_search"],"max_turns":10}})
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Setup {
    pub skills: Vec<String>,
    pub tools: Vec<String>,
    pub max_turns: u8,
    // Older teams, checkpoints and invited specialists include this field.
    // Discard it on input so reloaded assignments compare equal to new ones.
    #[serde(default, rename = "max_tools", skip_serializing, deserialize_with = "discard_tool_limit")]
    legacy_tool_limit: (),
}
fn discard_tool_limit<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<(), D::Error> {
    u8::deserialize(d).map(drop)
}
impl Setup {
    pub(super) const MAX_TURNS: u8 = 42;
    pub(crate) fn standard(role: &str) -> Self {
        let skills = match role {
            "lead" => vec!["planning"],
            "developer" => vec!["implementation", "debugging"],
            "tester" => vec!["testing"],
            "security" => vec!["security", "review"],
            "performance" => vec!["performance", "review"],
            "ui" => vec!["ui", "review"],
            _ => vec!["review"],
        };
        let writer = role == "developer";
        Self {
            skills: skills.into_iter().map(String::from).collect(),
            tools: TOOLS
                .iter()
                .filter(|&&t| writer || !matches!(t, "edit" | "write_file"))
                .map(|&s| s.to_string())
                .collect(),
            max_turns: if writer { Self::MAX_TURNS } else { 12 },
            legacy_tool_limit: (),
        }
    }
    pub(crate) fn writes(&self) -> bool {
        self.tools
            .iter()
            .any(|t| matches!(t.as_str(), "edit" | "write_file"))
    }
    pub(crate) fn excluded(&self) -> impl Iterator<Item = &'static str> + '_ {
        TOOLS
            .iter()
            .copied()
            .filter(|name| !self.tools.iter().any(|t| t == name))
    }
    pub(super) fn validate(&self, role: &str) -> Result<()> {
        ensure!(
            (1..=4).contains(&self.skills.len())
                && self
                    .skills
                    .iter()
                    .enumerate()
                    .all(|(i, id)| !self.skills[..i].contains(id)
                        && SKILLS.iter().any(|(s, _)| s == id)),
            "Недопустимый набор навыков"
        );
        ensure!(
            self.tools.iter().any(|t| t == "read_file")
                && self
                    .tools
                    .iter()
                    .enumerate()
                    .all(|(i, t)| !self.tools[..i].contains(t) && TOOLS.contains(&t.as_str()))
                && self.writes() == (role == "developer"),
            "Инструменты не соответствуют роли"
        );
        ensure!(
            (2..=Self::MAX_TURNS).contains(&self.max_turns),
            "Проверьте лимиты сеанса"
        );
        Ok(())
    }
    pub(super) fn instructions(&self) -> V {
        json!(
            self.skills
                .iter()
                .filter_map(|s| SKILLS.iter().find(|(id, _)| s == id))
                .collect::<Vec<_>>()
        )
    }
}
pub(super) type Setups = BTreeMap<String, Setup>;
pub(super) fn provision(roles: &BTreeMap<String, String>, mut setups: Setups) -> Result<Setups> {
    ensure!(
        setups.keys().all(|k| roles.contains_key(k)),
        "Настройки для неизвестной роли"
    );
    for role in roles.keys() {
        setups
            .entry(role.clone())
            .or_insert_with(|| Setup::standard(role))
            .validate(role)?;
    }
    Ok(setups)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Guest {
    pub title: String,
    pub instructions: String,
    pub setup: Setup,
}
pub(super) fn guests(plan: &V) -> Result<Vec<Guest>> {
    let guests: Vec<Guest> = plan
        .get("specialists")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    ensure!(guests.len() <= 2, "Слишком много дополнительных ревьюеров");
    for g in &guests {
        ensure!(
            !g.title.trim().is_empty()
                && g.title.len() <= 96
                && temporary_workers::valid_text(&g.instructions),
            "Укажите специализацию и поручение"
        );
        g.setup.validate("reviewer")?;
    }
    Ok(guests)
}

impl Team {
    pub(super) fn setup(&self, role: &str) -> Setup {
        self.setups
            .get(role)
            .cloned()
            .unwrap_or_else(|| Setup::standard(role))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provision_and_invite_only_grant_catalog_capabilities() -> Result<()> {
        let roles = BTreeMap::from([
            ("tester".to_owned(), "QA".to_owned()),
            ("developer".to_owned(), "Code".to_owned()),
        ]);
        let mut tester = Setup::standard("tester");
        tester.skills.push("ui".into());
        tester.max_turns = 5;
        tester.tools = vec!["read_file".into()];
        let profiles = provision(&roles, BTreeMap::from([("tester".into(), tester.clone())]))?;
        assert_eq!(profiles["tester"], tester);
        assert!(profiles["developer"].writes());
        assert_eq!(profiles["developer"].max_turns, 42);
        assert_eq!(tester.instructions().as_array().unwrap().len(), 2);
        let mut plan = json!({"specialists":[{"title":"UX","instructions":"Review accessibility","setup":tester}]});
        assert_eq!(guests(&plan)?[0].setup, tester);
        plan["specialists"][0]["setup"]["max_tools"] = json!(1);
        let legacy = guests(&plan)?;
        assert_eq!(legacy[0].setup, tester);
        assert!(json!(legacy[0].setup).get("max_tools").is_none());
        for (field, bad) in [
            ("tools", json!(["read_file", "write_file"])),
            ("tools", json!(["read_file", "run_shell_command"])),
            ("skills", json!(["../local"])),
            ("max_turns", json!(43)),
            ("max_tools", json!("bad")),
            ("bin", json!("untrusted")),
        ] {
            let mut denied = plan.clone();
            denied["specialists"][0]["setup"][field] = bad;
            assert!(guests(&denied).is_err());
        }
        plan["specialists"][0]["setup"] = json!(profiles["developer"]);
        assert!(guests(&plan).is_err());
        assert!(provision(&roles, BTreeMap::from([("unknown".into(), tester)])).is_err());
        Ok(())
    }
}
