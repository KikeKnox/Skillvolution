use super::Target;
use crate::{
    setup::ClientKind,
    vault::{self, ClientModel, TIERS},
};

/// Tier model compiled in for `target`; stored `client_models` rows override it.
fn default_model(target: Target, tier: &str) -> Option<(&'static str, &'static str)> {
    target
        .spec()
        .default_models
        .iter()
        .find(|(t, ..)| *t == tier)
        .and_then(|(_, model, effort)| Some((*model, (*effort)?)))
}

/// The `(model, effort)` generated files get for `tier` on `target`.
pub fn model_for(
    stored: &[ClientModel],
    target: Target,
    tier: &str,
) -> Option<(String, Option<String>)> {
    tier_models(stored, target, tier)
        .into_iter()
        .next()
        .map(|m| (m.model, m.effort))
}

/// One model a tier can use on a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierModel {
    pub model: String,
    /// `None` when unknown (a bare OpenCode model).
    pub provider: Option<String>,
    pub effort: Option<String>,
    /// The stored row's priority; `None` for the compiled default.
    pub priority: Option<i64>,
}

/// The models `tier` can use on `target`, best first: its enabled stored rows, or the
/// compiled default when none is enabled. `model_for` takes the first; an explicit model
/// (`install_agent`) must be one of them.
pub fn tier_models(stored: &[ClientModel], target: Target, tier: &str) -> Vec<TierModel> {
    let rows: Vec<TierModel> = stored
        .iter()
        .filter(|m| m.enabled && m.client == target.token() && m.tier == tier)
        .map(|m| TierModel {
            model: m.model.clone(),
            provider: m.provider().map(str::to_owned),
            effort: m.effort.clone(),
            priority: Some(m.priority),
        })
        .collect();
    if !rows.is_empty() {
        return rows;
    }
    default_model(target, tier)
        .map(|(model, effort)| TierModel {
            model: model.to_owned(),
            provider: vault::implied_provider(target.token(), model),
            effort: Some(effort.to_owned()),
            priority: None,
        })
        .into_iter()
        .collect()
}

/// The models a delegation of an agent of `tier` may use on `target`: the tier's own, then
/// those of each higher tier, nearest first (a tier is the agent's minimum, not a fixed
/// model). An explicit model (`install_agent`) and a model pinned in a file must be one of
/// them; each keeps the effort of its own tier's entry.
pub fn allowed_models(stored: &[ClientModel], target: Target, tier: &str) -> Vec<TierModel> {
    let Some(at) = TIERS.iter().position(|t| *t == tier) else {
        return tier_models(stored, target, tier);
    };
    let mut all: Vec<TierModel> = Vec::new();
    for t in std::iter::once(&TIERS[at]).chain(TIERS[..at].iter().rev()) {
        for m in tier_models(stored, target, t) {
            if !all.iter().any(|a| a.model == m.model) {
                all.push(m);
            }
        }
    }
    all
}

/// The effort `models set` keeps when `--effort` is not given: the stored row's, else the
/// compiled tier default.
pub fn current_effort(stored: &[ClientModel], client: &str, tier: &str) -> Option<String> {
    Target::from_token(client)
        .and_then(|t| model_for(stored, t, tier))
        .and_then(|(_, effort)| effort)
}

/// A warning when `model` looks like it belongs to the other client's naming scheme.
pub fn model_warning(client: &str, model: &str) -> Option<String> {
    match client {
        "claude-code" if model.contains('/') => Some(format!(
            "Claude Code models are names or aliases such as `opus` or `claude-sonnet-4-5`, not `provider/model`: `{model}` may not load"
        )),
        "opencode" if !model.contains('/') => Some(format!(
            "OpenCode models are `provider/model` (e.g. `anthropic/claude-sonnet-4-5`): `{model}` may not load"
        )),
        _ => None,
    }
}

/// The `agents models` table: a header, then one aligned line per stored model of each
/// client and tier (best first), plus the compiled default when no enabled row applies.
pub fn models_table(stored: &[ClientModel]) -> Vec<String> {
    let mut rows = vec![["client", "tier", "model", "effort", "origin"].map(str::to_owned)];
    for kind in ClientKind::with_agents() {
        let (client, target) = (kind.token(), Target::from_kind(kind));
        for tier in TIERS {
            let mut any_enabled = false;
            for m in stored
                .iter()
                .filter(|m| m.client == client && m.tier == tier)
            {
                any_enabled |= m.enabled;
                let mut origin = vec!["set".to_owned()];
                if m.provider().is_none() {
                    origin.push("unknown provider".into());
                }
                if m.priority != 0 {
                    origin.push(format!("priority {}", m.priority));
                }
                if !m.enabled {
                    origin.push("disabled".into());
                }
                rows.push([
                    client.to_owned(),
                    tier.to_owned(),
                    m.model.clone(),
                    m.effort.clone().unwrap_or_else(|| "-".into()),
                    format!("({})", origin.join(", ")),
                ]);
            }
            if any_enabled {
                continue;
            }
            let mapped = target.and_then(|t| model_for(&[], t, tier));
            let (model, effort) = mapped.clone().unwrap_or(("-".into(), None));
            rows.push([
                client.to_owned(),
                tier.to_owned(),
                model,
                effort.unwrap_or_else(|| "-".into()),
                if mapped.is_some() {
                    "(default)"
                } else {
                    "(none)"
                }
                .to_owned(),
            ]);
        }
    }
    let widths: Vec<usize> = (0..5)
        .map(|col| rows.iter().map(|r| r[col].len()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect()
}
