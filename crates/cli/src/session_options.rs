//! The startup-frozen session options both entry points build their session
//! from.
//!
//! ADR-0022 D5 requires a session to run on the values the startup path
//! resolved, not to re-read `config.toml`: otherwise `/new` silently swaps the
//! model the footer displays for a different one. [`frozen_session_options`]
//! is that rule's only home, and it assembles values only — no environment, no
//! filesystem, no config parsing.

use std::path::Path;

use slimcode_sdk::AgentSessionOptions;
use slimcode_sdk::ProviderConfig;
use slimcode_sdk::skills::Skill;

/// The startup-frozen options for any session this process creates: the cwd,
/// the resolved home pinned (so the SDK uses the startup path's root instead
/// of re-reading the environment), and the resolved config re-applied as
/// overrides that beat env and `config.toml` — so the SDK reproduces the
/// resolved values exactly — plus the CLI's skills snapshot, frozen at session
/// creation for the same reason as the config (ADR-0022 D5). `max_tokens` has
/// no options field and the CLI's config always resolves it to `None` anyway
/// (no loss).
///
/// What genuinely differs between the entry points is appended by each call
/// site, so "which path is this" never becomes a parameter here: the one-shot
/// opts out of persistence with `with_persist(false)` (ADR-0009 D5), the
/// interactive path adds a resumed session id and an injected provider/tools.
///
/// Takes the skills as a slice and clones: the interactive path keeps its own
/// `Vec` for the display adapter, so neither side copies the whole list twice.
pub(crate) fn frozen_session_options(
    cwd: &Path,
    home: &Path,
    config: &ProviderConfig,
    skills: &[Skill],
) -> AgentSessionOptions {
    AgentSessionOptions::new(Some(cwd.to_path_buf()))
        .with_home(home.to_path_buf())
        .with_base_url(config.base_url.clone())
        .with_model(config.model.clone())
        .with_api_key(config.api_key.clone())
        .with_cache(config.cache)
        .with_skills(skills.to_vec())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use slimcode_sdk::ProviderConfig;
    use slimcode_sdk::skills::Skill;

    use super::frozen_session_options;

    /// A resolved config whose cache flag is off: opposite to both
    /// `ProviderConfig`'s and `AgentSessionOptions`' defaults, so the assertion
    /// below can only pass if the base actually carried the resolved value.
    fn config() -> ProviderConfig {
        ProviderConfig::new("sk-frozen", "https://frozen.invalid/v1", "frozen-model")
            .with_cache(false)
    }

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: "stress-test a plan".to_string(),
            disable_model_invocation: false,
            body: "# Grill\n\nPush back on the plan.".to_string(),
            scope: slimcode_sdk::skills::SkillScope::Project,
            dir: Path::new("/proj/.slimcode/skills/grill").to_path_buf(),
            file: Path::new("/proj/.slimcode/skills/grill/SKILL.md").to_path_buf(),
        }
    }

    /// ADR-0022 D5: a session carries the values startup resolved — cwd, the
    /// pinned home, base URL, model, API key, cache flag and skills snapshot —
    /// so it never re-reads `config.toml`.
    #[test]
    fn the_base_freezes_the_startup_values_and_leaves_the_path_extras_unset() {
        let mut skills = vec![skill("grill")];
        let opts = frozen_session_options(
            Path::new("/proj"),
            Path::new("/home/user"),
            &config(),
            &skills,
        );
        // An owned snapshot, not a borrow of the caller's list: the interactive
        // path keeps its `Vec` for the display adapter.
        skills.clear();
        assert_eq!(
            opts.skills.as_deref(),
            Some([skill("grill")].as_slice()),
            "the options must own a snapshot of the startup skills"
        );
        assert_eq!(opts.cwd.as_deref(), Some(Path::new("/proj")));
        assert_eq!(opts.home.as_deref(), Some(Path::new("/home/user")));
        assert_eq!(opts.base_url.as_deref(), Some("https://frozen.invalid/v1"));
        assert_eq!(opts.model.as_deref(), Some("frozen-model"));
        assert_eq!(opts.api_key.as_deref(), Some("sk-frozen"));
        assert_eq!(
            opts.cache,
            Some(false),
            "the resolved cache flag must survive into the options"
        );
        // What differs between the two entry points is appended at the call
        // site, never decided here.
        assert!(
            opts.persist,
            "persistence stays the SDK default; the one-shot opts out"
        );
        assert_eq!(
            opts.session_id, None,
            "only the interactive path resumes a session"
        );
        assert!(opts.provider.is_none(), "the base injects no provider");
        assert!(opts.tools.is_none(), "the base injects no tools");
    }
}
